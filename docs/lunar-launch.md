# How Lunar Client's Minecraft is launched

Findings of the F1 spike (2026-12-14, Lunar launcher 3.8.7, game 1.21.11). Everything here was observed on a real install by launching the game with our own command line. Paths use `%LC%` for `%USERPROFILE%\.lunarclient`.

## Summary

| Question | Answer |
|---|---|
| Does the game start from our own command line? | **Yes.** It reaches the main menu and connects online. |
| Is the launcher IPC (`--ipcPort`) required? | **No** to start and play. **Yes** to refresh an expired Microsoft token and to add accounts in game (see below). |
| Which account does the game use? | The **active account stored in `accounts.json` of its data dir**, not `--username` / `--accessToken`. |
| Can two clients run at once? | **Yes.** The only clash is the shared `latest.log`; a per-instance log4j config fixes it. |
| Per-instance isolation? | **Yes**, with a per-instance `-Dlunar.dataDir` that has its own `settings/` and `profiles/` and junctions to the heavy shared folders. |
| Do other versions work through the launch API? | **Yes** for 1.21.11 (`fabric`), 1.8.9 (`lunar`) and 26.2 (`fabric`). |
| Minimal feature flags? | `{"enabled":[],"disabled":[]}` works: no Overwolf, no ads. |
| Joining a server on start? | Lunar's own launcher passes `--server <address>` for every version (its game ignores `--quickPlayMultiplayer` and `--port`); SnLauncher does the same. |

## Command line

```
<jre>\bin\javaw.exe
  <jre.extraArguments from the launch API>
  -Xmx<ram>m
  -Dlunar.dataDir=<data dir>
  -Dichor.fabric.localModPath=<instance mods dir>
  -Djava.library.path=<natives dir>
  -Dichor.fabricLoaderVersion=<loader version>
  -Dlog4j.configurationFile=<instance log4j config>
  -Dichor.logsFile=<instance ichor-boot.log>
  -Dichor.usingIsolatedProfiles=true
  -XX:-CreateCoredumpOnCrash
  -cp <CLASS_PATH artifacts joined with ;>
  com.moonsworth.lunar.genesis.Genesis
  --version <id> --launcherVersion <x> --launcherFeatureFlags {"enabled":[],"disabled":[]}
  --installationId <id> --launchId <uuid>
  --username <name> --uuid <uuid> --xuid <xuid> --accessToken <token> --userProperties {}
  --assetIndex <n> --gameDir <dir> --assetsDir %LC%\shared\assets --texturesDir %LC%\textures
  --uiDir %LC%\ui\<sha> --webosrDir <natives dir> --workingDirectory . --classpathDir %LC%\offline\multiver
  --width <w> --height <h>
  --ichorClassPath <CLASS_PATH names joined with ,> --ichorExternalFiles <EXTERNAL_FILE names joined with ,>
```

- The process working directory is `%LC%\offline\multiver` (`-XX:FlightRecorderOptions=repository=jfr` is relative to it).
- Omit `--ipcPort` so the game falls back to the official launcher's IPC (port 28190) when it is open. See "Accounts".
- Leave out `--overwolfMuid`, `--canaryToken` and `--sentryTraceId`. The game starts fine without them.
- Never log `--accessToken`: show it as `<redacted>`.

## Launch API

`POST https://api.lunarclientprod.com/launcher/launch` with a JSON body:

```json
{ "hwid": "0", "installation_id": "<uuid>", "os": "win32", "arch": "x64", "os_release": "10.0.x",
  "launcher_version": "3.8.7-ow", "branch": "master", "launch_type": "OFFLINE",
  "version": "1.21.11", "module": "fabric" }
```

The response holds:
- **`launchTypeData`:** `mainClass` and `artifacts`. Each artifact has `name`, `sha1`, `url`, `differentialUrl`, `type`, `size` and `mtime`. `type` is `CLASS_PATH`, `NATIVES` or `EXTERNAL_FILE`.
- **`jre`:** `download.url` (a zip), `folderChecksum` (the `%LC%\jre\<folderChecksum>` folder), `executablePathInArchive` and `extraArguments` (the JVM flags).
- **Assets:** `textures`, `ui` and `licenses`.
- **`baseModpack`:** only on fabric versions.

Versions need different Java versions:

| Version | Module | JRE | Notes |
|---|---|---|---|
| 1.8.9 | `lunar` | Zulu 17 | OptiFine artifact on the class path |
| 1.21.11 | `fabric` | Zulu 21 | |
| 26.2 | `fabric` | Zulu 25 | Its flags add `-XX:+UseZGC -XX:+AlwaysPreTouch`. AlwaysPreTouch touches the heap that is committed at start (`-Xms`, or the JVM default when no `-Xms` is given), not the whole `-Xmx`. The guardian must not assume either amount: it reads what is really committed. |

**Same names, different files.** 26.x ships its own `lunar.jar`, `genesis`, `common`, `modern` and mixin jars under the same names as 1.x. One shared folder therefore breaks two versions running at once. SnLauncher keeps every file once in a content-addressed store (`store/<sha1>`) and gives each build its own folder of hard links named the way the game expects (`builds/<key>`, `src-tauri/src/store.rs`). That folder is the class path and `--classpathDir`. A file Lunar already has with the right SHA-1 is linked from `offline/multiver` instead of downloaded, and SnLauncher never writes into `offline/multiver`.

The **working directory stays `offline/multiver`**: Fabric mods keep their configs in `offline/multiver/config` (for example `disablefog`), and the class cache and `jfr` live there too.

**Base modpack names differ too.** 1.21.x uses `profiles/1.21/lunar-modpack-fabric-<version>.mrpack`, while 26.x uses `profiles/26/lunar-modpack.mrpack`. SnLauncher reads any `.mrpack` of the profile whose `dependencies.minecraft` matches. Otherwise it downloads the API's `baseModpack.mrpackUrl`, checked against its SHA-256 `hash`.

**Builds change often.** Between the spike and the first real launch (the same day) Lunar shipped a new build: different jars and a new UI. The API always answers the newest build, and the official launcher only downloads it when it is opened. SnLauncher therefore downloads what changed itself, into the same folders (`src-tauri/src/download.rs`):
- **Artifacts:** into the store described above.
- **JRE zip:** into `jre/<folderChecksum>`.
- **UI:** `ui.sourceUrl` into `ui/<sourceSha1>`, plus the UI assets.
- **Textures.**

Every file is checked by **SHA-1**. The API's `size` field is not reliable (`ul-resources.zip` matched its SHA-1 with a different size). The UI and texture indexes are text, one `name sha1 size mtime` per line, and each file is served at `baseUrl + sha1`.

**Open (F6):** the version list. `GET /launcher/metadata` now returns `versions: []`, and the official launcher logs a separate "Lunar versions metadata" fetch. Until that endpoint is found, offer the versions installed in `%LC%\profiles` and let the user type a version id.

## Accounts

- `%LC%\settings\game\accounts.json` holds every account: Minecraft access token, expiry, Microsoft refresh token and profile. `activeAccountLocalId` names the active one.
- At start the game loads that file and sets **its active account** as the session, whatever `--username` / `--accessToken` say. The command-line token only feeds vanilla's first requests; an expired one there gives a harmless 401.
- **Refreshing an expired token** goes through the launcher IPC (`[LC Microsoft Auth] No launcher open` when there is none). With the official launcher open, the game refreshed the token by itself.
- **Side effect:** when the official launcher refreshes an account over IPC, it writes the new token to the real `accounts.json` **and makes that account active there**.
- **SnLauncher's policy:** it never writes Lunar's `accounts.json`.
  - A client that uses Lunar's active account keeps the official launcher's IPC (no `--ipcPort`). Refreshing the account that is already active changes nothing else.
  - An isolated instance that starts with another account gets `--ipcPort` pointing at a port nobody listens on, so the official launcher can never switch Lunar's active account behind the user's back. If that account's token expired, the user refreshes it once in Lunar Client.
  - An isolated instance keeps its own active account between launches (the one picked for it, or switched to inside its game). It does not follow later changes of Lunar's active account; only an account removed from Lunar falls back to Lunar's active one.

## Several clients and isolation

- **Same data dir:** two clients ran at once with no problem from `settings/game.lock`. The second could not rotate the shared `latest.log`.
- **Per-instance data dir:** a folder with its own `settings/` (a copy that includes `accounts.json`), its own `profiles/<major>/` (`options.txt`, `servers.dat`, `logs/config.xml` rewritten to point at it) and **junctions** to `offline`, `jre`, `textures`, `ui`, `shared`, `sounds`, `licenses`, `cache`, `game-cache`, `jit` and `mx-cache`. The client used the copy's active account and wrote only into the copy.
- **Removing such a folder:** delete each junction as a link (`Directory.Delete(path, false)`), never recursively. A recursive delete through a junction removes the real files.
- **Mods:** `-Dichor.fabric.localModPath` per instance works. Lunar creates `fabric-<version>\` inside it and downloads `fabric-api` there on first start.

## Closing a client

`WM_CLOSE` (what the window's X sends) closes 1.21.11 in about a second. **1.8.9 closes its window but the process keeps running** with its memory (2.5 GB, no visible window, still there after 100 s). The RAM guardian must treat "client without a visible window" as hung and offer to force it closed.

## Memory at the main menu

About 3.5 GB private bytes per 1.21.11 client with `-Xmx2048m` at the main menu. This number alone does not split heap from off-heap memory, because the heap is not necessarily fully committed. Subtracting `-Xmx` would understate the off-heap part. To measure off-heap growth, the guardian needs the committed heap size, for example from a diagnostic instance without `-XX:+DisableAttachMechanism` (`jcmd <pid> GC.heap_info`). The guardian's thresholds (Xmx + 3 / + 6 / + 8 GB) compare total private bytes with `-Xmx`, which is the safe upper bound for the heap.

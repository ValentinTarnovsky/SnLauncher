# snl - SnLauncher from a terminal (guide for agents)

SnLauncher starts Lunar Client's Minecraft. Each **instance** is a saved way to start one
version (RAM, own folder or Lunar's, account). `snl` talks to the SnLauncher app over a
local pipe and opens the app if it is closed. Instances are created and edited in the app
window; `snl` starts, watches and stops them.

## Commands

Add `--json` to any command for one JSON value on stdout.

| Command | Does |
|---|---|
| `snl status` | Lunar state and every instance with its running client |
| `snl instances` | The instances (with `--json`: only the list) |
| `snl versions` | Versions SnLauncher can start (with `--json`: only the list) |
| `snl launch <instance> [--server host:port]` | Starts an instance, by id or by name. Downloads what is missing first (one progress line per stage on stderr). Returns when the game **process** has started, not when it reaches the menu (that takes 20 to 60 s more). `--server` joins that server on start, this time only (an instance can also have a saved server). |
| `snl wait <instance> [--timeout S]` | Waits until the instance's client shows its window, the game is up (default 180 s; `0` only looks once). Exit 1 on timeout. |
| `snl presets` | The multi-open presets: name, clients by version, server, how many are open. |
| `snl preset run <preset>` | Starts every client of the preset that is not open, all at once, and puts their windows in a grid on the main screen as they show up. Returns when every client's process started (or failed: exit 1). |
| `snl preset stop <preset> [--force]` | Asks every open client of the preset to close (exit 3 when some could not be asked: add `--force`; exit 1 when one failed, the others still ran). |
| `snl arrange <preset>` | Puts the preset's open windows back in their grid. |
| `snl mods <instance>` | The instance's Fabric mods (1.21 and later): on or off, name, version, file, and warnings (for another Minecraft version, repeated, missing a dependency, not a Fabric mod). An instance on Lunar's folders shows Lunar's own mods, shared with the official launcher. |
| `snl mods <instance> on\|off <mod>` | Switches a mod by file name, mod id or name (renames `x.jar` to `x.jar.disabled`). Applies on the next start; fails while the client has the jar open. |
| `snl mods <instance> add <file.jar>...` | Copies jars into the instance's mods; a jar with the same name is replaced. Each jar goes on its own: exit 1 when some could not be added, the others are in. |
| `snl ram <instance> <size>` | Sets its RAM (`4096`, `4G`, `4,5G`); applies on the next start. |
| `snl stop <instance>` | Asks the client to close like its window's X button: Minecraft saves and exits on its own within seconds. |
| `snl stop <instance> --force` | Ends the process at once. Use it when `stop` reports no window (a client stuck while closing, common in 1.8.9) or when the client did not close after about 20 s. |
| `snl restart <instance>` | Closes the client like its X button, waits up to 30 s for Minecraft to save and close, then starts it again (progress on stderr). Exit code 3 when it did not close on its own: add `--force`. |
| `snl logs <instance> [--tail N] [--follow]` | The last N lines (default 50) of the game's output; `--follow` keeps printing new lines until Ctrl+C, also of the clients the instance starts later. Tokens are hidden. |
| `snl help --agent` | This guide (`--json`: `{"help": "..."}`). |

## Exit codes

- `0` done.
- `1` error: the message is on stderr, or `{"ok":false,"error":"..."}` on stdout with `--json`.
- `2` wrong usage (with `--json`: `{"ok":false,"error":"..."}` on stdout).
- `3` `stop` or `restart` could not close the client on its own (no window, refused, or still open after 30 s): retry with `--force` if it must go.

## JSON shapes

- `status`: `{lunar:{found, official_launcher_open, accounts:[{local_id, name, active, expires_at, expired}]}, versions:[{id, loader}], instances:[...], presets:[...], official:[...], launches:[{instance_id, attempt, stage, done, total}], total_ram_mb, memory:{commit_bytes, commit_limit_bytes, level}}`. `launches`: the starts on their way now, whoever asked for them. `memory` is the PC's committed memory against its limit (RAM + page file); `level` is `ok`, `warn` or `critical` by the RAM guardian's settings. `official`: Lunar clients the official launcher started, as clients with an empty `instance_id` (shown for their RAM; `snl` does not stop them).
- instance: `{uid, rev, id, name, version, ram_mb, isolated, account, width, height, server, preset, clients:[{pid, instance_id, instance_name, version, started_at, private_bytes, window, level, xmx_mb, account, isolated, loader, ram_history}]}`. A client's `version`, `xmx_mb`, `account`, `isolated` and `loader` (`fabric`, `lunar` for OptiFine, or null) are what it started with; the instance's are what its next start uses (`rev` goes up with every edit). `server`: joined on start; `preset`: the preset whose client it is. A client's `level` (`ok`, `warn`, `critical`) is its memory above its own `-Xmx`. `clients` is empty while it is closed; `started_at` is Unix seconds; `private_bytes` is the commit charge, the memory SnLauncher's RAM guardian watches; `window` false means starting or stuck; `ram_history` is its commit in MB every 5 s, oldest first, up to 5 minutes.
- `launch`: `{instance, outcome: "started", pid, account}`; `restart`: the same with `outcome` `restarted`, or `needs_force` (no pid).
- `logs`: `{path, lines, end, file_id}` (`path` is the current client's output; the one before it stays next to it as `stdout.prev.log`, raw, so read it only through a filter that hides tokens); with `--follow --json`, then one `{"line": ...}` per new line.
- `stop`: `{instance, outcome}` with `closing`, `no_window`, `refused` (Windows refused the close request), `killed` or `not_running`.
- `presets`: `[{uid, id, name, server, slots:[{version, account, ram_mb}], instance_ids}]`; `instance_ids[k]` is the instance that runs slot k (id `<preset>__<key>`, the slot's stable `key`), listed in `status` with `preset` set.
- `preset run`: `{preset, name, slots:[{instance_id, outcome: started|running|error, pid, account, error:{code, message}}]}`.
- `preset stop`: `{clients:[{instance, pid, outcome, error}]}` with the `stop` outcomes (`outcome` null and `error` set when that client failed; the others still ran). `arrange`: `{preset, placed}`.
- `wait`: `{instance, state: "ready", pid}`.
- `mods`: `{dir, version, shared, mods:[{file, enabled, id, name, version, description, size, warnings}]}`; `mods on|off`: `{instance, file, enabled}`; `mods add`: `{instance, added:[file], failed:[{file, error}]}`; `ram`: `{instance, ram_mb}`.

## RAM guardian

SnLauncher watches every client it started: past `-Xmx` + 3 GB (or the PC at 75% of its commit
limit) it notifies, past `-Xmx` + 6 GB (or 88%) it shows a popup offering a restart, and each
client runs under a hard cap of `-Xmx` + 8 GB, past which only that client ends (the user's
settings can change these). When a client is `critical`, `snl restart <instance>` is usually
the right move; ask the user first if they are playing on it.

## Good to know

- An instance runs one client at a time; launching an open one fails with a message. To run
  several clients, use a preset (created in the app's Multi-apertura section) or several
  instances. A preset's clients are instances SnLauncher manages: start and stop them one by
  one with `launch`/`stop` and their ids, but change them only by editing the preset in the app.
- Each window's title says which client it is: `SN · <name> · <version>`.
- Prefer ids over names: a name that several instances share is rejected with their ids.
- `isolated: true` means the instance has its own folder (options, servers, mods, account);
  `false` uses Lunar's own folders, mods and active account.
- A launch can fail because a Minecraft session expired. The message says what to do (usually:
  open Lunar Client once so it refreshes the session). Do not retry in a loop.
- Messages are in Spanish, the app's language.
- Never read or print tokens: `snl` and the app never show them.

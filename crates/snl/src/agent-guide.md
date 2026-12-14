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
| `snl launch <instance>` | Starts an instance, by id or by name. Downloads what is missing first (one progress line per stage on stderr). Returns when the game **process** has started, not when it reaches the menu (that takes 20 to 60 s more). |
| `snl stop <instance>` | Asks the client to close like its window's X button: Minecraft saves and exits on its own within seconds. |
| `snl stop <instance> --force` | Ends the process at once. Use it when `stop` reports no window (a client stuck while closing, common in 1.8.9) or when the client did not close after about 20 s. |
| `snl help --agent` | This guide (`--json`: `{"help": "..."}`). |

## Exit codes

- `0` done.
- `1` error: the message is on stderr, or `{"ok":false,"error":"..."}` on stdout with `--json`.
- `2` wrong usage (with `--json`: `{"ok":false,"error":"..."}` on stdout).
- `3` `stop` found no window to close, or Windows refused: retry with `--force` if the client must go.

## JSON shapes

- `status`: `{lunar:{found, official_launcher_open, accounts:[{local_id, name, active, expires_at, expired}]}, versions:[{id, loader}], instances:[...], total_ram_mb}`
- instance: `{id, name, version, ram_mb, isolated, account, width, height, clients:[{pid, instance_id, instance_name, version, started_at, private_bytes, window}]}`. `clients` is empty while it is closed; `started_at` is Unix seconds; `private_bytes` is the commit charge, the memory SnLauncher's RAM guardian watches; `window` false means starting or stuck.
- `launch`: `{instance, pid, account}`.
- `stop`: `{instance, outcome}` with `closing`, `no_window`, `refused` (Windows refused the close request), `killed` or `not_running`.

## Good to know

- An instance runs one client at a time; launching an open one fails with a message. To run
  several clients, use several instances.
- Prefer ids over names: a name that several instances share is rejected with their ids.
- `isolated: true` means the instance has its own folder (options, servers, mods, account);
  `false` uses Lunar's own folders, mods and active account.
- A launch can fail because a Minecraft session expired. The message says what to do (usually:
  open Lunar Client once so it refreshes the session). Do not retry in a loop.
- Messages are in Spanish, the app's language.
- Never read or print tokens: `snl` and the app never show them.

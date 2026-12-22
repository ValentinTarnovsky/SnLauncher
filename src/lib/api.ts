// Typed bridge to the Rust core (src-tauri/src/commands.rs). Field names match the Rust
// structs in crates/snl-protocol, which the `snl` CLI shares.
import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";

export interface VersionView {
  id: string;
  loader: "fabric" | "lunar" | string;
}

export interface ClientView {
  pid: number;
  instance_id: string;
  instance_name: string;
  version: string;
  started_at: number;
  private_bytes: number;
  window: boolean;
  /** The RAM guardian's level for this client. */
  level: Level;
  xmx_mb: number | null;
  /** What it started with; edits of its instance made since apply on the next start. */
  account: string | null;
  isolated: boolean | null;
  /** The loader it runs, when known: offline it may differ from the version list's. */
  loader: string | null;
  /** Commit in MB every 5 s, oldest first, up to 5 minutes. */
  ram_history: number[];
}

/** Which client is meant: a process id alone can come back in another process. */
export interface ClientRef {
  pid: number;
  started_at: number;
}

export type Level = "ok" | "warn" | "critical";

export interface MemoryView {
  commit_bytes: number;
  commit_limit_bytes: number;
  level: Level;
}

export interface GuardSettings {
  enabled: boolean;
  warn_over_mb: number;
  critical_over_mb: number;
  cap_enabled: boolean;
  cap_over_mb: number;
  system_warn_pct: number;
  system_critical_pct: number;
  reminder_hours: number;
}

export interface Settings {
  guard: GuardSettings;
  close_to_tray: boolean;
  start_with_windows: boolean;
  tray_hint_shown: boolean;
}

/** What the guardian's popup asks about. */
export interface GuardAlert {
  id: number;
  kind: "critical" | "capped" | "needs_force";
  instance_id: string;
  instance_name: string;
  private_bytes: number;
  xmx_mb: number | null;
  system_pct: number;
  because_system: boolean;
}

export type GuardAnswer = "restart" | "force" | "reopen" | "snooze" | "ignore" | "dismiss";

export interface InstanceView {
  /** Never reused: an instance created later with the same id has another uid. */
  uid: string;
  /** Goes up with every change, wherever it was made. */
  rev: number;
  id: string;
  name: string;
  version: string;
  ram_mb: number;
  isolated: boolean;
  account: string | null;
  width: number;
  height: number;
  /** Server it joins on start. */
  server: string | null;
  /** The preset whose client this is (shown under that preset, not on its own). */
  preset: string | null;
  clients: ClientView[];
}

/** One client of a preset. */
export interface PresetSlot {
  /** Stable identity across edits (its client's folder); 0 for a new slot. */
  key: number;
  version: string;
  account: string | null;
  ram_mb: number;
}

export interface PresetDraft {
  name: string;
  server: string | null;
  slots: PresetSlot[];
}

export interface PresetView extends PresetDraft {
  uid: string;
  id: string;
  /** The instance that runs each slot, in slot order. */
  instance_ids: string[];
}

export interface SlotRun {
  instance_id: string;
  outcome: "started" | "running" | "error";
  pid: number | null;
  account: string | null;
  error: UiError | null;
}

/** What closing one client of a preset did (`pid` and `started_at` when one was open). */
export interface SlotStop {
  instance: string;
  pid: number | null;
  started_at: number | null;
  outcome: StopOutcome | null;
  error: string | null;
}

export interface AccountView {
  local_id: string;
  name: string;
  active: boolean;
  expires_at: string;
  expired: boolean;
}

export interface LunarView {
  found: boolean;
  official_launcher_open: boolean;
  accounts: AccountView[];
}

export interface AppView {
  lunar: LunarView;
  versions: VersionView[];
  instances: InstanceView[];
  total_ram_mb: number;
  memory: MemoryView;
  presets: PresetView[];
  /** Lunar clients the official launcher started (`instance_id` empty): shown and closable. */
  official: ClientView[];
  /** Launches on their way now, whoever asked for them (`stage` empty until the first step). */
  launches: LaunchProgress[];
}

export interface ModView {
  file: string;
  enabled: boolean;
  id: string | null;
  name: string | null;
  version: string | null;
  description: string | null;
  size: number;
  warnings: string[];
}

export interface ModsView {
  dir: string;
  version: string;
  /** Lunar's own folder, shared with the official launcher. */
  shared: boolean;
  mods: ModView[];
}

export type SkillTarget = "claude" | "codex";

export interface SkillStatus {
  target: SkillTarget;
  state: "missing" | "installed" | "outdated" | "foreign";
  agent_found: boolean;
}

export interface InstanceDraft {
  name: string;
  version: string;
  ram_mb: number;
  isolated: boolean;
  account: string | null;
  width: number;
  height: number;
  server: string | null;
}

export type ErrorCode =
  | "session_expired"
  | "lunar_not_found"
  | "no_account"
  | "missing_files"
  | "error";

export interface UiError {
  code: ErrorCode;
  message: string;
}

export interface UpdateStatus {
  version: string;
  done: number;
  total: number | null;
}

export type StopOutcome = "closing" | "no_window" | "refused" | "killed" | "not_running";

export interface LaunchProgress {
  instance_id: string;
  attempt: string;
  stage: string;
  done: number;
  total: number;
}

export interface LaunchFinished {
  instance_id: string;
  attempt: string;
  error: UiError | null;
}

/** Any thrown value as a UiError (Rust errors already are; anything else is wrapped). */
export function asUiError(e: unknown): UiError {
  if (e && typeof e === "object" && "message" in e && "code" in e) return e as UiError;
  return { code: "error", message: String(e) };
}

export const api = {
  appView: () => invoke<AppView>("app_view"),
  createInstance: (draft: InstanceDraft) => invoke<InstanceView>("create_instance", { draft }),
  /** `rev`: the revision edited; refused when the instance changed since. */
  updateInstance: (id: string, uid: string, rev: number, draft: InstanceDraft) =>
    invoke<InstanceView>("update_instance", { id, uid, rev, draft }),
  deleteInstance: (id: string, uid: string) => invoke<void>("delete_instance", { id, uid }),
  /** `uid`: the instance shown; another one that took its id since is never started. */
  launchInstance: (id: string, uid: string) =>
    invoke<{ pid: number; account: string }>("launch_instance", { id, uid }),
  /** `client`: the one meant; a different one running now is left alone. */
  stopInstance: (id: string, force: boolean, client: ClientRef) =>
    invoke<StopOutcome>("stop_instance", { id, force, client }),
  openOfficialLauncher: () => invoke<void>("open_official_launcher"),
  openInstanceFolder: (id: string) => invoke<void>("open_instance_folder", { id }),
  /** `client`: the one meant; another one started since is left alone ("replaced"). */
  restartInstance: (id: string, uid: string, force: boolean, client: ClientRef) =>
    invoke<{ outcome: "restarted" | "needs_force" | "replaced"; pid: number | null; account: string | null }>(
      "restart_instance",
      { id, uid, force, client },
    ),
  createPreset: (draft: PresetDraft) => invoke<PresetView>("create_preset", { draft }),
  updatePreset: (id: string, uid: string, draft: PresetDraft) =>
    invoke<PresetView>("update_preset", { id, uid, draft }),
  deletePreset: (id: string, uid: string) => invoke<void>("delete_preset", { id, uid }),
  /** Starts every client of the preset not open yet; resolves once each has its process. */
  runPreset: (id: string) =>
    invoke<{ preset: string; name: string; slots: SlotRun[] }>("run_preset", { id }),
  stopPreset: (id: string, force: boolean) =>
    invoke<SlotStop[]>("stop_preset", { id, force }),
  arrangePreset: (id: string) => invoke<number>("arrange_preset", { id }),
  openLog: (id: string) => invoke<void>("open_log", { id }),
  listMods: (id: string) => invoke<ModsView>("list_mods", { id }),
  setMod: (id: string, file: string, on: boolean) => invoke<string>("set_mod", { id, file, on }),
  /** Each jar goes on its own: one that fails never hides that the others are in. */
  addMods: (id: string, paths: string[]) =>
    invoke<{ added: string[]; failed: { file: string; error: string }[] }>("add_mods", { id, paths }),
  openModsFolder: (id: string) => invoke<void>("open_mods_folder", { id }),
  /** `pid` and `startedAt` as shown: another process is never touched. */
  stopOfficial: (pid: number, startedAt: number, force: boolean) =>
    invoke<StopOutcome>("stop_official", { pid, startedAt, force }),
  skillStatus: () => invoke<SkillStatus[]>("skill_status"),
  setSkill: (target: SkillTarget, on: boolean) => invoke<SkillStatus["state"]>("set_skill", { target, on }),
  /** A newer signed version on GitHub, or null (always null in a development build). */
  checkUpdate: () => invoke<{ version: string; notes: string | null } | null>("check_update"),
  /** The update being installed now, also one a window closed since asked for; or null. */
  updateStatus: () => invoke<UpdateStatus | null>("update_status"),
  /** Downloads, installs and restarts SnLauncher. `false`: nothing to install any more (the
   * release was withdrawn since the check). `version`: the one offered. */
  installUpdate: (version: string) => invoke<boolean>("install_update", { version }),
  onUpdateProgress: (cb: (p: UpdateStatus) => void): Promise<UnlistenFn> =>
    listen<UpdateStatus>("update-progress", (e) => cb(e.payload)),
  /** An update ended without a restart: why, or null when there was nothing to install. */
  onUpdateEnded: (cb: (error: UiError | null) => void): Promise<UnlistenFn> =>
    listen<UiError | null>("update-ended", (e) => cb(e.payload)),
  /** Whether the installer put this copy here: a portable one never touches Windows' startup. */
  installedCopy: () => invoke<boolean>("installed_copy"),
  getSettings: () => invoke<Settings>("get_settings"),
  saveSettings: (settings: Settings) => invoke<Settings>("save_settings", { settings }),
  guardAlert: () => invoke<GuardAlert | null>("guard_alert"),
  guardAction: (id: number, action: GuardAnswer) => invoke<void>("guard_action", { id, action }),
  onLaunchProgress: (cb: (p: LaunchProgress) => void): Promise<UnlistenFn> =>
    listen<LaunchProgress>("launch-progress", (e) => cb(e.payload)),
  /** Every launch ends with this, also the ones started from the `snl` CLI. */
  onLaunchFinished: (cb: (f: LaunchFinished) => void): Promise<UnlistenFn> =>
    listen<LaunchFinished>("launch-finished", (e) => cb(e.payload)),
};

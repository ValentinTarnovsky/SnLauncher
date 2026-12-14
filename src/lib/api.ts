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
}

export interface InstanceView {
  /** Never reused: an instance created later with the same id has another uid. */
  uid: string;
  id: string;
  name: string;
  version: string;
  ram_mb: number;
  isolated: boolean;
  account: string | null;
  width: number;
  height: number;
  clients: ClientView[];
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
}

export interface InstanceDraft {
  name: string;
  version: string;
  ram_mb: number;
  isolated: boolean;
  account: string | null;
  width: number;
  height: number;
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
  updateInstance: (id: string, uid: string, draft: InstanceDraft) =>
    invoke<InstanceView>("update_instance", { id, uid, draft }),
  deleteInstance: (id: string, uid: string) => invoke<void>("delete_instance", { id, uid }),
  launchInstance: (id: string) =>
    invoke<{ pid: number; account: string }>("launch_instance", { id }),
  /** `pid`: the client meant; a different one running now is left alone. */
  stopInstance: (id: string, force: boolean, pid: number | null) =>
    invoke<StopOutcome>("stop_instance", { id, force, pid }),
  openOfficialLauncher: () => invoke<void>("open_official_launcher"),
  openInstanceFolder: (id: string) => invoke<void>("open_instance_folder", { id }),
  onLaunchProgress: (cb: (p: LaunchProgress) => void): Promise<UnlistenFn> =>
    listen<LaunchProgress>("launch-progress", (e) => cb(e.payload)),
  /** Every launch ends with this, also the ones started from the `snl` CLI. */
  onLaunchFinished: (cb: (f: LaunchFinished) => void): Promise<UnlistenFn> =>
    listen<LaunchFinished>("launch-finished", (e) => cb(e.payload)),
};

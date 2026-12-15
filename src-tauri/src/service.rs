//! What the app can do, in one place: the UI's Tauri commands and (later) the `snl` control
//! pipe both call these, so they always agree.

use crate::download::{OnProgress, Progress};
use crate::error::{Error, Result};
use crate::guard::{self, Level};
use crate::instances::{self, Instance};
use crate::lunar::accounts::{self, Accounts};
use crate::lunar::install::{self, LunarInstall};
use crate::lunar::versions;
use crate::procs;
use crate::runner::{self, Ctx, Request, Started};
use crate::settings::{self, Settings};
use serde::Serialize;
use snl_protocol::{AppView, ClientView, InstanceDraft, InstanceView, LunarView, MemoryView};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

pub struct Service {
    app_dir: PathBuf,
    /// Built once Lunar is found; looked for again while it is missing.
    ctx: Mutex<Option<Arc<Ctx>>>,
    total_ram_mb: u64,
    settings: Mutex<Settings>,
    /// The RAM guardian's memory between ticks (see `guard`).
    pub guard: Mutex<guard::State>,
}

/// What closing a client before a restart came to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CloseWait {
    /// It closed (or was not running): free to start again.
    Closed,
    /// It did not close on its own (no window, refused, or still open after the wait): only a
    /// forced close ends it.
    NeedsForce,
}

/// How long a restart waits for Minecraft to save and close before asking to force it.
const CLOSE_WAIT: std::time::Duration = std::time::Duration::from_secs(30);

/// What a stop request did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StopOutcome {
    /// The window was asked to close; Minecraft saves and exits on its own.
    Closing,
    /// The client has no window to ask (stuck closing, or still starting): only a forced
    /// close ends it.
    NoWindow,
    /// Windows refused the close request (a client running elevated, say): only a forced
    /// close ends it.
    Refused,
    /// Ended by force.
    Killed,
    NotRunning,
}

impl Service {
    pub fn new(app_dir: PathBuf) -> Self {
        let total_ram_mb = total_ram_mb();
        // A failure here only means no "Principal" instance; the app still opens.
        let _ = instances::ensure_default(&app_dir, total_ram_mb);
        let settings = settings::load(&app_dir);
        Self {
            app_dir,
            ctx: Mutex::new(None),
            total_ram_mb,
            settings: Mutex::new(settings),
            guard: Mutex::new(guard::State::default()),
        }
    }

    pub fn app_dir(&self) -> &Path {
        &self.app_dir
    }

    pub fn settings(&self) -> Settings {
        self.settings
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn save_settings(&self, s: Settings) -> Result<Settings> {
        settings::save(&self.app_dir, &s)?;
        *self.settings.lock().unwrap_or_else(|e| e.into_inner()) = s.clone();
        Ok(s)
    }

    fn ctx(&self) -> Result<Arc<Ctx>> {
        let mut slot = self.ctx.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(ctx) = slot.as_ref() {
            return Ok(ctx.clone());
        }
        let li = LunarInstall::detect().ok_or(Error::LunarNotFound)?;
        let ctx = Arc::new(Ctx::new(li, self.app_dir.clone())?);
        *slot = Some(ctx.clone());
        Ok(ctx)
    }

    pub fn snapshot(&self) -> AppView {
        let running = procs::running_instances(&self.app_dir);
        let windows = if running.is_empty() {
            HashSet::new()
        } else {
            procs::pids_with_windows()
        };
        let g = self.settings().guard;
        let instances = instances::list(&self.app_dir)
            .into_iter()
            .map(|i| {
                let mut v = view(i, &running, &windows);
                for c in &mut v.clients {
                    if g.enabled {
                        c.level = guard::client_level(&g, c.private_bytes, c.xmx_mb)
                            .as_str()
                            .into();
                    }
                }
                v
            })
            .collect();
        AppView {
            lunar: self.lunar_view(),
            versions: versions::views(),
            instances,
            total_ram_mb: self.total_ram_mb,
            memory: memory_view(&g),
        }
    }

    fn lunar_view(&self) -> LunarView {
        let Ok(ctx) = self.ctx() else {
            return LunarView {
                found: false,
                official_launcher_open: false,
                accounts: Vec::new(),
            };
        };
        let accounts = Accounts::read(&ctx.install.accounts_path())
            .map(|a| a.views(&accounts::now_iso()))
            .unwrap_or_default();
        LunarView {
            found: true,
            official_launcher_open: install::official_launcher_open(),
            accounts,
        }
    }

    pub fn create(&self, draft: &InstanceDraft) -> Result<InstanceView> {
        let inst = instances::create(&self.app_dir, draft, self.total_ram_mb)?;
        Ok(view(inst, &HashMap::new(), &HashSet::new()))
    }

    /// `uid`: the instance the editor opened; a newer one with the same id is never changed.
    pub fn update(&self, id: &str, uid: &str, draft: &InstanceDraft) -> Result<InstanceView> {
        let inst = instances::update(&self.app_dir, id, uid, draft, self.total_ram_mb)?;
        Ok(view(inst, &HashMap::new(), &HashSet::new()))
    }

    pub fn delete(&self, id: &str, uid: &str) -> Result<()> {
        instances::delete(&self.app_dir, id, uid, || {
            runner::remove_instance(&self.app_dir, id)
        })
    }

    pub async fn launch(&self, id: &str, on_progress: OnProgress) -> Result<Started> {
        let inst = instances::get(&self.app_dir, id)?;
        let ctx = self.ctx()?;
        let g = self.settings().guard;
        let memory_cap_mb =
            (g.enabled && g.cap_enabled).then(|| u64::from(inst.ram_mb) + u64::from(g.cap_over_mb));
        runner::launch(
            &ctx,
            &Request {
                instance_id: &inst.id,
                version: &inst.version,
                ram_mb: inst.ram_mb,
                isolated: inst.isolated,
                account: inst.account.as_deref(),
                width: inst.width,
                height: inst.height,
                on_progress,
                config: Some(&instances::config_file(&self.app_dir, &inst.id)?),
                memory_cap_mb,
            },
        )
        .await
    }

    /// Closes the instance's client like its X button does, or by force.
    /// `expected_pid`: the client the caller saw; when another one runs now it is left alone.
    pub fn stop(&self, id: &str, force: bool, expected_pid: Option<u32>) -> Result<StopOutcome> {
        crate::paths::check_id(id)?;
        let Some((pid, created)) = runner::running_client(&self.app_dir, id) else {
            return Ok(StopOutcome::NotRunning);
        };
        if expected_pid.is_some_and(|p| p != pid) {
            return Ok(StopOutcome::NotRunning);
        }
        if force {
            return match procs::terminate(pid, created) {
                Ok(true) => Ok(StopOutcome::Killed),
                Ok(false) => Ok(StopOutcome::NotRunning),
                Err(e) => Err(Error::Invalid(format!(
                    "Windows no dejó cerrar el cliente ({e})."
                ))),
            };
        }
        match procs::close_windows(pid) {
            procs::Close::Sent => Ok(StopOutcome::Closing),
            procs::Close::NoWindow => Ok(StopOutcome::NoWindow),
            procs::Close::Refused => Ok(StopOutcome::Refused),
        }
    }

    /// Closes the instance's client for a restart and waits until it is gone: asks it to close
    /// and gives Minecraft up to 30 s to save; with `force`, ends whatever is still running.
    /// Blocking.
    pub fn close_and_wait(&self, id: &str, force: bool) -> Result<CloseWait> {
        crate::paths::check_id(id)?;
        let Some((pid, created)) = runner::running_client(&self.app_dir, id) else {
            return Ok(CloseWait::Closed);
        };
        let gone = |limit: std::time::Duration| {
            let end = std::time::Instant::now() + limit;
            while std::time::Instant::now() < end {
                if procs::state(pid, created) == procs::State::Gone {
                    return true;
                }
                std::thread::sleep(std::time::Duration::from_millis(500));
            }
            false
        };
        let asked = procs::close_windows(pid) == procs::Close::Sent;
        if asked && gone(CLOSE_WAIT) {
            return Ok(CloseWait::Closed);
        }
        if !force {
            return Ok(CloseWait::NeedsForce);
        }
        match procs::terminate(pid, created) {
            Ok(_) if gone(std::time::Duration::from_secs(10)) => Ok(CloseWait::Closed),
            Ok(_) => Ok(CloseWait::NeedsForce),
            Err(e) => Err(Error::Invalid(format!(
                "Windows no dejó cerrar el cliente ({e})."
            ))),
        }
    }

    /// The last `tail` lines of the instance's game output, and the file they come from.
    pub fn logs(&self, id: &str, tail: usize) -> Result<(PathBuf, Vec<String>)> {
        let inst = instances::get(&self.app_dir, id)?;
        let file = self
            .app_dir
            .join("instances")
            .join(&inst.id)
            .join("logs")
            .join("stdout.log");
        let text = match std::fs::read(&file) {
            Ok(b) => String::from_utf8_lossy(&b).into_owned(),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(e) => return Err(e.into()),
        };
        let lines: Vec<&str> = text.lines().collect();
        let from = lines.len().saturating_sub(tail);
        Ok((file, lines[from..].iter().map(|l| redact(l)).collect()))
    }

    /// One guardian tick: measures and returns what to tell the user.
    pub fn guard_tick(&self) -> Vec<guard::Action> {
        let g = self.settings().guard;
        if !g.enabled {
            return Vec::new();
        }
        let running = procs::running_instances(&self.app_dir);
        let names: HashMap<String, String> = instances::list(&self.app_dir)
            .into_iter()
            .map(|i| (i.id, i.name))
            .collect();
        let private = |pid: u32| procs::query(pid).map(|p| p.private_bytes).unwrap_or(0);
        let logs = self.app_dir.join("instances");
        let report = |t: &guard::Tracked| {
            let dir = logs.join(&t.instance_id).join("logs");
            let head = |p: PathBuf, n: usize| {
                std::fs::read(p)
                    .map(|b| String::from_utf8_lossy(&b[..b.len().min(n)]).into_owned())
                    .unwrap_or_default()
            };
            head(dir.join(format!("hs_err_pid{}.log", t.pid)), 4096)
        };
        let now_unix = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        self.guard.lock().unwrap_or_else(|e| e.into_inner()).tick(
            &g,
            &running,
            &names,
            &private,
            &report,
            procs::system_commit(),
            std::time::Instant::now(),
            now_unix,
        )
    }

    pub fn guard_alert(&self) -> Option<guard::Alert> {
        self.guard
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .alert
            .clone()
    }

    /// Opens the official Lunar launcher, which the game needs to refresh an expired session.
    pub fn open_official_launcher(&self) -> Result<()> {
        let exe = install::official_launcher_exe().ok_or_else(|| {
            Error::Invalid("No encontré el launcher oficial de Lunar Client.".into())
        })?;
        std::process::Command::new(exe).spawn()?;
        Ok(())
    }
}

fn view(
    inst: Instance,
    running: &HashMap<String, procs::Running>,
    windows: &HashSet<u32>,
) -> InstanceView {
    let clients = running
        .get(&inst.id)
        .map(|r| ClientView {
            pid: r.pid,
            instance_id: inst.id.clone(),
            instance_name: inst.name.clone(),
            // What it is running, which an edit made since does not change.
            version: r.version.clone().unwrap_or_else(|| inst.version.clone()),
            started_at: procs::filetime_to_unix(r.created),
            private_bytes: procs::query(r.pid).map(|p| p.private_bytes).unwrap_or(0),
            window: windows.contains(&r.pid),
            level: Level::Ok.as_str().into(),
            xmx_mb: r.xmx_mb,
        })
        .into_iter()
        .collect();
    InstanceView {
        uid: inst.uid,
        id: inst.id,
        name: inst.name,
        version: inst.version,
        ram_mb: inst.ram_mb,
        isolated: inst.isolated,
        account: inst.account,
        width: inst.width,
        height: inst.height,
        clients,
    }
}

fn memory_view(g: &snl_protocol::GuardSettings) -> MemoryView {
    let Some((used, limit)) = procs::system_commit() else {
        return MemoryView::default();
    };
    MemoryView {
        commit_bytes: used,
        commit_limit_bytes: limit,
        level: guard::system_level(g, guard::percent(used, limit))
            .as_str()
            .into(),
    }
}

/// A log line with anything that looks like a session token hidden.
fn redact(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    for word in line.split_inclusive(|c: char| c.is_whitespace() || c == '"') {
        let core = word.trim_end_matches(|c: char| c.is_whitespace() || c == '"');
        let looks_like_jwt =
            core.len() > 60 && core.starts_with("ey") && core.matches('.').count() >= 2;
        if looks_like_jwt {
            out.push_str("<redacted>");
            out.push_str(&word[core.len()..]);
        } else {
            out.push_str(word);
        }
    }
    out
}

fn total_ram_mb() -> u64 {
    use sysinfo::{MemoryRefreshKind, RefreshKind, System};
    System::new_with_specifics(
        RefreshKind::nothing().with_memory(MemoryRefreshKind::nothing().with_ram()),
    )
    .map(|s| s.total_memory() / (1024 * 1024))
    .unwrap_or(u64::from(instances::MAX_RAM_MB))
}

/// Progress callback that forwards at most ~10 updates a second (plus the first and last of
/// each stage), so thousands of small files do not flood the UI.
pub fn throttled(forward: impl Fn(Progress) + Send + Sync + 'static) -> OnProgress {
    let last = Mutex::new((None::<&'static str>, std::time::Instant::now()));
    Arc::new(move |p: Progress| {
        let mut l = last.lock().unwrap_or_else(|e| e.into_inner());
        let edge = l.0 != Some(p.stage) || p.done == 0 || p.done == p.total;
        if edge || l.1.elapsed() >= std::time::Duration::from_millis(100) {
            *l = (Some(p.stage), std::time::Instant::now());
            drop(l);
            forward(p);
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn throttle_keeps_edges_and_drops_bursts() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let s2 = seen.clone();
        let on = throttled(move |p| s2.lock().unwrap().push(p.done));
        for done in 0..=1000 {
            on(Progress {
                stage: "x",
                done,
                total: 1000,
            });
        }
        let seen = seen.lock().unwrap();
        assert_eq!(seen.first(), Some(&0));
        assert_eq!(seen.last(), Some(&1000));
        assert!(seen.len() < 50, "burst was throttled: {}", seen.len());
    }

    #[test]
    fn tokens_never_leave_through_logs() {
        let jwt = format!(
            "eyJhbGciOi{}.eyJzdWIiOi{}.sig{}",
            "a".repeat(30),
            "b".repeat(30),
            "c".repeat(10)
        );
        let line = format!("[12:00] --accessToken {jwt} --uuid 123");
        let out = redact(&line);
        assert!(!out.contains(&jwt));
        assert_eq!(out, "[12:00] --accessToken <redacted> --uuid 123");
        assert_eq!(redact("plain line"), "plain line");
    }

    #[test]
    fn snapshot_and_crud_without_lunar_data() {
        let d = tempfile::tempdir().unwrap();
        let s = Service::new(d.path().to_path_buf());
        let v = s.snapshot();
        assert_eq!(v.instances.len(), 1);
        assert_eq!(v.instances[0].id, instances::DEFAULT_ID);
        assert!(v.instances[0].clients.is_empty());
        assert!(!v.versions.is_empty());
        assert!(v.total_ram_mb > 0);

        let draft = InstanceDraft {
            name: "Test".into(),
            version: "1.8.9".into(),
            ram_mb: 2048,
            isolated: true,
            account: None,
            width: 854,
            height: 480,
        };
        let created = s.create(&draft).unwrap();
        assert_eq!(created.id, "test");
        assert_eq!(
            s.stop("test", false, None).unwrap(),
            StopOutcome::NotRunning
        );
        assert!(
            s.delete("test", "not-its-uid").is_err(),
            "a stale editor deletes nothing"
        );
        s.delete("test", &created.uid).unwrap();
        assert!(s.delete("test", &created.uid).is_err());
        assert_eq!(s.snapshot().instances.len(), 1);
    }
}

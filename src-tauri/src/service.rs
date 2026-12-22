//! What the app can do, in one place: the UI's Tauri commands and the `snl` control pipe both
//! call these, so they always agree.

use crate::download::{OnProgress, Progress};
use crate::error::{Error, Result};
use crate::guard::{self, Level};
use crate::instances::{self, Instance};
use crate::lunar::accounts::{self, Accounts};
use crate::lunar::install::{self, LunarInstall};
use crate::lunar::versions;
use crate::mods;
use crate::presets::{self, Preset};
use crate::procs;
use crate::runner::{self, Ctx, Request, Started};
use crate::settings::{self, Settings};
use crate::window;
use serde::Serialize;
use snl_protocol::{
    AppView, ClientRef, ClientView, InstanceDraft, InstanceView, LaunchView, LunarView, MemoryView,
    PresetDraft, PresetView,
};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

pub struct Service {
    app_dir: PathBuf,
    /// Built once Lunar is found; looked for again while it is missing.
    ctx: Mutex<Option<Arc<Ctx>>>,
    total_ram_mb: u64,
    settings: Mutex<Settings>,
    guard: Mutex<guard::State>,
    /// Each open client's commit in MB, one sample per tick, for the RAM graphs.
    history: Mutex<HashMap<(u32, u64), VecDeque<u32>>>,
    /// Launches on their way now.
    launches: Mutex<Vec<LaunchView>>,
}

/// Samples kept per client: 5 minutes at one every 5 s.
const HISTORY_LEN: usize = 60;

/// What closing a client before a restart came to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CloseWait {
    /// It closed (or was not running): free to start again.
    Closed,
    /// It did not close on its own (no window, refused, or still open after the wait): only a
    /// forced close ends it.
    NeedsForce,
    /// The client the caller meant is gone and another one of the instance runs now: left
    /// alone.
    Replaced,
}

/// How long a restart waits for Minecraft to save and close before asking to force it.
const CLOSE_WAIT: std::time::Duration = std::time::Duration::from_secs(30);

/// An instance's mods as the window and `snl` show them.
#[derive(Debug, Serialize)]
pub struct ModsView {
    pub dir: PathBuf,
    pub version: String,
    /// The folder is Lunar's own (shared with the official launcher).
    pub shared: bool,
    pub mods: Vec<mods::ModView>,
}

/// What stopping one client of a preset did.
#[derive(Debug, Clone, Serialize)]
pub struct SlotStop {
    pub instance: String,
    /// The client asked, when one was open.
    pub pid: Option<u32>,
    pub started_at: Option<u64>,
    pub outcome: Option<StopOutcome>,
    pub error: Option<String>,
}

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
        // Lunar's version list as saved last time; `lib.rs` refreshes it from the network.
        versions::load_cached(&app_dir);
        // A failure here only means no "Principal" instance; the app still opens.
        let _ = instances::ensure_default(&app_dir, total_ram_mb);
        instances::ensure_uids(&app_dir);
        runner::sweep_trash(&app_dir);
        let settings = settings::load(&app_dir);
        Self {
            app_dir,
            ctx: Mutex::new(None),
            total_ram_mb,
            settings: Mutex::new(settings),
            guard: Mutex::new(guard::State::default()),
            history: Mutex::new(HashMap::new()),
            launches: Mutex::new(Vec::new()),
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
        // Bad values touch nothing: checked before the registry, and a failed write puts the
        // registry back, so the setting and the Run value never disagree.
        settings::validate(&s)?;
        let before = self.settings().start_with_windows;
        let toggled = s.start_with_windows != before;
        if toggled {
            crate::autostart::apply(s.start_with_windows).map_err(|e| {
                Error::Invalid(format!(
                    "Windows no dejó cambiar el arranque automático ({e})."
                ))
            })?;
        }
        if let Err(e) = settings::save(&self.app_dir, &s) {
            if toggled {
                let _ = crate::autostart::apply(before);
            }
            return Err(e);
        }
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
        // Before the processes: a launch that ends in between still shows as one, never as an
        // instance that is neither starting nor open.
        let launches = self.launches().clone();
        let (running, official) = procs::clients(&self.app_dir);
        let windows = if running.is_empty() && official.is_empty() {
            HashSet::new()
        } else {
            procs::pids_with_windows()
        };
        let g = self.settings().guard;
        let history = self
            .history
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let finish = |c: &mut ClientView, created: u64| {
            if g.enabled {
                c.level = guard::client_level(&g, c.private_bytes, c.xmx_mb)
                    .as_str()
                    .into();
            }
            if let Some(h) = history.get(&(c.pid, created)) {
                c.ram_history = h.iter().copied().collect();
            }
        };
        let instances = instances::list(&self.app_dir)
            .into_iter()
            .map(|i| {
                let created = running.get(&i.id).map(|r| r.created).unwrap_or(0);
                let mut v = view(i, &running, &windows, &self.app_dir);
                for c in &mut v.clients {
                    finish(c, created);
                }
                v
            })
            .collect();
        let official = official
            .iter()
            .map(|r| {
                let mut c = client_view(r, "", "Lunar Client", "", None, &windows);
                finish(&mut c, r.created);
                c
            })
            .collect();
        AppView {
            official,
            launches,
            lunar: self.lunar_view(),
            versions: versions::views(),
            instances,
            total_ram_mb: self.total_ram_mb,
            memory: memory_view(&g),
            presets: presets::list(&self.app_dir)
                .iter()
                .map(Preset::view)
                .collect(),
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
        Ok(closed_view(inst))
    }

    /// `uid` and `rev`: the instance as the editor read it; a newer one with the same id, or one
    /// changed since, is never overwritten.
    pub fn update(
        &self,
        id: &str,
        uid: &str,
        rev: u64,
        draft: &InstanceDraft,
    ) -> Result<InstanceView> {
        let inst = instances::update(&self.app_dir, id, uid, rev, draft, self.total_ram_mb)?;
        Ok(closed_view(inst))
    }

    pub fn delete(&self, id: &str, uid: &str) -> Result<()> {
        // Its own mods folder goes too: not in the middle of an import.
        let _held = match self.mods_dir(id) {
            Ok((inst, dir)) if inst.isolated => Some(mods::lock(&self.app_dir, &dir)?),
            _ => None,
        };
        instances::delete(&self.app_dir, id, uid, || {
            runner::remove_instance(&self.app_dir, id)
        })
    }

    /// Creates the preset and its clients' instances (closed, ready to open).
    pub fn create_preset(&self, d: &PresetDraft) -> Result<PresetView> {
        let _l = presets::lock();
        let p = presets::create(&self.app_dir, d, self.total_ram_mb)?;
        if let Err(e) = presets::sync_slots(&self.app_dir, &p, self.total_ram_mb) {
            let _ = presets::discard(&self.app_dir, &p.id);
            return Err(e);
        }
        Ok(p.view())
    }

    /// Saves the preset and brings its clients' instances in line at once, so a client started
    /// on its own (`snl launch`, a restart) already uses the new settings.
    /// A failed save leaves everything as it was.
    pub fn update_preset(&self, id: &str, uid: &str, d: &PresetDraft) -> Result<PresetView> {
        let _l = presets::lock();
        let (old, p) = presets::plan_update(&self.app_dir, id, uid, d, self.total_ram_mb)?;
        presets::sync_slots(&self.app_dir, &p, self.total_ram_mb)?;
        if let Err(e) = presets::save(&self.app_dir, &p) {
            let _ = presets::sync_slots(&self.app_dir, &old, self.total_ram_mb);
            return Err(e);
        }
        presets::remove_extras(&self.app_dir, &p, |inst| self.remove_managed(inst));
        Ok(p.view())
    }

    fn materialize(&self, p: &Preset) -> Result<Vec<String>> {
        presets::materialize(&self.app_dir, p, self.total_ram_mb, |inst| {
            self.remove_managed(inst)
        })
    }

    /// Deletes the preset and all its clients' folders, or nothing while one of them is open.
    pub fn delete_preset(&self, id: &str, uid: &str) -> Result<()> {
        let _l = presets::lock();
        presets::delete(&self.app_dir, id, uid, |list| {
            let ids: Vec<String> = list.iter().map(|i| i.id.clone()).collect();
            instances::delete_managed_all(&self.app_dir, list, || {
                runner::remove_instances(&self.app_dir, &ids)
            })
        })
    }

    fn remove_managed(&self, inst: &Instance) -> Result<()> {
        instances::delete_managed(&self.app_dir, inst, || {
            runner::remove_instance(&self.app_dir, &inst.id)
        })
    }

    /// The preset `wanted` (id or name) with its clients' instances made and up to date, and
    /// the ids to start, in slot order.
    pub fn prepare_preset(&self, wanted: &str) -> Result<(Preset, Vec<String>)> {
        let _l = presets::lock();
        let p = presets::find(&self.app_dir, wanted)?;
        let ids = self.materialize(&p)?;
        Ok((p, ids))
    }

    pub fn find_preset(&self, wanted: &str) -> Result<Preset> {
        presets::find(&self.app_dir, wanted)
    }

    /// Asks every open client of the preset to close (or ends them, with `force`); one that
    /// fails never stops the others.
    pub fn stop_preset(&self, wanted: &str, force: bool) -> Result<Vec<SlotStop>> {
        let p = presets::find(&self.app_dir, wanted)?;
        Ok(presets::managed(&self.app_dir, &p.id)
            .into_iter()
            .map(|i| {
                let client =
                    runner::running_client(&self.app_dir, &i.id).map(|(pid, c)| client_ref(pid, c));
                let (outcome, error) = match self.stop(&i.id, force, client) {
                    Ok(outcome) => (Some(outcome), None),
                    Err(e) => (None, Some(e.to_string())),
                };
                SlotStop {
                    instance: i.id,
                    pid: client.map(|c| c.pid),
                    started_at: client.map(|c| c.started_at),
                    outcome,
                    error,
                }
            })
            .collect())
    }

    /// Puts the preset's client windows in a grid on the main screen, slot by slot, as they
    /// show up, for up to `wait`: a window Minecraft moves again right after showing it is
    /// placed again. `starting`: whether a slot's launch is still on its way, worth waiting
    /// for. Returns how many windows ended in place. Blocking.
    pub fn arrange(
        &self,
        p: &Preset,
        wait: std::time::Duration,
        starting: &dyn Fn(&str) -> bool,
    ) -> usize {
        let cells = window::grid(p.slots.len(), window::work_area());
        let ids = p.instance_ids();
        let end = std::time::Instant::now() + wait;
        // Per slot: the client being placed and the polls in a row its window was already in
        // place. After 3 it is done: moving or minimizing it later is the user's call.
        let mut settled: Vec<(u32, u8)> = vec![(0, 0); ids.len()];
        // A launch counts as pending only until its client shows up once.
        let mut seen = vec![false; ids.len()];
        loop {
            let running = procs::running_instances(&self.app_dir);
            let mut all = true;
            for (k, id) in ids.iter().enumerate() {
                let Some(r) = running.get(id) else {
                    continue;
                };
                seen[k] = true;
                let s = &mut settled[k];
                if s.0 != r.pid {
                    *s = (r.pid, 0);
                }
                if s.1 >= 3 {
                    continue;
                }
                if window::is_at(r.pid, cells[k]) {
                    s.1 += 1;
                } else {
                    s.1 = 0;
                    window::place(r.pid, cells[k]);
                }
                all &= s.1 >= 3;
            }
            let pending = ids
                .iter()
                .enumerate()
                .any(|(k, id)| !seen[k] && !running.contains_key(id) && starting(id));
            if (all && !pending) || std::time::Instant::now() >= end {
                return settled.iter().filter(|s| s.1 > 0).count();
            }
            std::thread::sleep(std::time::Duration::from_millis(1500));
        }
    }

    /// Closes a client of the official launcher (like its X, or by force), only while `pid`
    /// is still that client.
    pub fn stop_official(&self, pid: u32, started_at: u64, force: bool) -> Result<StopOutcome> {
        let (_, official) = procs::clients(&self.app_dir);
        let Some(r) = official
            .iter()
            .find(|r| r.pid == pid && procs::filetime_to_unix(r.created) == started_at)
        else {
            return Ok(StopOutcome::NotRunning);
        };
        if !procs::is_official(&self.app_dir, r.pid, r.created) {
            return Ok(StopOutcome::NotRunning);
        }
        if force {
            return match procs::terminate(r.pid, r.created) {
                Ok(true) => Ok(StopOutcome::Killed),
                Ok(false) => Ok(StopOutcome::NotRunning),
                Err(e) => Err(Error::Invalid(format!(
                    "Windows no dejó cerrar el cliente ({e})."
                ))),
            };
        }
        Ok(match procs::close_windows(r.pid) {
            procs::Close::Sent => StopOutcome::Closing,
            procs::Close::NoWindow => StopOutcome::NoWindow,
            procs::Close::Refused => StopOutcome::Refused,
        })
    }

    /// The folder the instance's Fabric mods load from: its own, or Lunar's for that version
    /// (shared with the official launcher) when it uses Lunar's folders.
    pub fn mods_dir(&self, id: &str) -> Result<(Instance, PathBuf)> {
        let inst = instances::get(&self.app_dir, id)?;
        if versions::loader(&inst.version) != Some(versions::Loader::Fabric) {
            return Err(Error::Invalid(format!(
                "{} no usa mods de Fabric: en esa versión Lunar trae los suyos.",
                inst.version
            )));
        }
        let root = if inst.isolated {
            self.app_dir.join("instances").join(&inst.id).join("mods")
        } else {
            self.ctx()?
                .install
                .profile_dir(&versions::profile_major(&inst.version))
                .join("mods")
        };
        let dir = mods::version_dir(&root, &inst.version);
        Ok((inst, dir))
    }

    pub fn mods(&self, id: &str) -> Result<ModsView> {
        let (inst, dir) = self.mods_dir(id)?;
        Ok(ModsView {
            mods: mods::list(&dir, &inst.version)?,
            shared: !inst.isolated,
            version: inst.version,
            dir,
        })
    }

    /// `mods_dir` held for one change. Getting hold of it can take a while: an instance deleted,
    /// replaced or moved to another version meanwhile is an error, never a change elsewhere.
    fn hold_mods_dir(&self, id: &str) -> Result<(Instance, PathBuf, crate::lock::FileLock)> {
        let (inst, dir) = self.mods_dir(id)?;
        self.hold_same_mods_dir(id, &inst, dir)
    }

    fn hold_same_mods_dir(
        &self,
        id: &str,
        inst: &Instance,
        dir: PathBuf,
    ) -> Result<(Instance, PathBuf, crate::lock::FileLock)> {
        let held = mods::lock(&self.app_dir, &dir)?;
        match self.mods_dir(id) {
            Ok((now, now_dir)) if now.uid == inst.uid && now_dir == dir => Ok((now, dir, held)),
            _ => Err(Error::Invalid(
                "La instancia cambió mientras tanto. Volvé a intentar.".into(),
            )),
        }
    }

    pub fn set_mod(&self, id: &str, file: &str, on: bool) -> Result<String> {
        let (_, dir, _held) = self.hold_mods_dir(id)?;
        mods::set_enabled(&dir, file, on)
    }

    /// `set_mod` for a mod named by file, id or name: found and switched in the same folder,
    /// whatever happens to the instance meanwhile.
    pub fn set_named_mod(&self, id: &str, wanted: &str, on: bool) -> Result<String> {
        let (inst, dir, _held) = self.hold_mods_dir(id)?;
        let file = mods::find(&mods::list(&dir, &inst.version)?, wanted)?;
        mods::set_enabled(&dir, &file, on)
    }

    pub fn add_mods(&self, id: &str, files: &[PathBuf]) -> Result<mods::Added> {
        let (_, dir, _held) = self.hold_mods_dir(id)?;
        mods::add(&dir, files)
    }

    /// Sets the instance's RAM (MB); applies on its next start.
    pub fn set_ram(&self, id: &str, ram_mb: u32) -> Result<InstanceView> {
        let inst = instances::set_ram(&self.app_dir, id, ram_mb, self.total_ram_mb)?;
        Ok(closed_view(inst))
    }

    /// A copy of the instance's game output with tokens hidden (`logs/stdout-view.log`, the
    /// last 4 MB), for opening in an editor.
    pub fn log_view(&self, id: &str) -> Result<PathBuf> {
        let file = self.log_file(id)?;
        let f = std::fs::File::open(&file).map_err(|_| {
            Error::Invalid(
                "Todav\u{ed}a no hay log: se crea la primera vez que la abr\u{ed}s.".into(),
            )
        })?;
        // The same open file for its last line: a launch meanwhile renames it.
        let rest = f.try_clone()?;
        let (lines, end) = last_lines(f, usize::MAX, 4 * 1024 * 1024)?;
        let mut text = String::new();
        for l in lines {
            text.push_str(&snl_protocol::redact(&l));
            text.push_str("\r\n");
        }
        text.push_str(&open_line(rest, end)?);
        let view = file.with_file_name("stdout-view.log");
        crate::download::write_atomic(&view, text.as_bytes())?;
        Ok(view)
    }

    /// The instance's game output file.
    pub fn log_file(&self, id: &str) -> Result<PathBuf> {
        let inst = instances::get(&self.app_dir, id)?;
        Ok(self
            .app_dir
            .join("instances")
            .join(&inst.id)
            .join("logs")
            .join("stdout.log"))
    }

    fn launches(&self) -> std::sync::MutexGuard<'_, Vec<LaunchView>> {
        self.launches.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Lists the launch `attempt` until `launch_ended`, so a window that opens meanwhile shows it.
    pub fn launch_began(&self, instance_id: &str, attempt: &str) {
        self.launches().push(LaunchView {
            instance_id: instance_id.into(),
            attempt: attempt.into(),
            ..LaunchView::default()
        });
    }

    /// Notes how far `attempt` is. `false` once it ended: a late report means nothing any more.
    pub fn launch_progress(&self, attempt: &str, p: Progress) -> bool {
        let mut list = self.launches();
        let Some(l) = list.iter_mut().find(|l| l.attempt == attempt) else {
            return false;
        };
        (l.stage, l.done, l.total) = (p.stage.into(), p.done, p.total);
        true
    }

    pub fn launch_ended(&self, attempt: &str) {
        self.launches().retain(|l| l.attempt != attempt);
    }

    /// Every 5 s: one look at the processes gives the windows their titles back, a sample of
    /// each client's RAM for its graph, and the guardian's tick. Returns what to tell the user.
    pub fn tick(&self) -> Vec<guard::Action> {
        let (running, official) = procs::clients(&self.app_dir);
        let names: HashMap<String, guard::Named> = if running.is_empty() {
            HashMap::new()
        } else {
            instances::list(&self.app_dir)
                .into_iter()
                .map(|i| {
                    let named = guard::Named {
                        uid: i.uid,
                        name: i.name,
                    };
                    (i.id, named)
                })
                .collect()
        };
        for (id, r) in &running {
            if let (Some(n), Some(version)) = (names.get(id), &r.version) {
                window::retitle(r.pid, &window::title(&n.name, version));
            }
        }
        let bytes: HashMap<u32, u64> = running
            .values()
            .chain(official.iter())
            .filter_map(|r| Some((r.pid, procs::query(r.pid)?.private_bytes)))
            .collect();
        self.record(running.values().chain(official.iter()), &bytes);
        let g = self.settings().guard;
        if !g.enabled {
            return self.guard().off();
        }
        let private = |pid: u32| bytes.get(&pid).copied().unwrap_or(0);
        let mut out = self.guard_tick(&g, &running, &names, &private);
        let now_unix = now_unix();
        out.extend(self.guard().tick_official(
            &g,
            &official,
            &private,
            &|pid, created| procs::state(pid, created) == procs::State::Gone,
            std::time::Instant::now(),
            now_unix,
        ));
        out
    }

    /// The RAM guardian's memory between ticks (see `guard`).
    pub fn guard(&self) -> std::sync::MutexGuard<'_, guard::State> {
        self.guard.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn record<'a>(
        &self,
        clients: impl Iterator<Item = &'a procs::Running>,
        bytes: &HashMap<u32, u64>,
    ) {
        let mut h = self.history.lock().unwrap_or_else(|e| e.into_inner());
        let mut live = HashSet::new();
        for r in clients {
            live.insert((r.pid, r.created));
            if let Some(b) = bytes.get(&r.pid) {
                let q = h.entry((r.pid, r.created)).or_default();
                if q.len() == HISTORY_LEN {
                    q.pop_front();
                }
                q.push_back(u32::try_from(b / (1024 * 1024)).unwrap_or(u32::MAX));
            }
        }
        h.retain(|k, _| live.contains(k));
    }

    /// Starts the instance; `server` overrides the server it joins (this time only). `uid`: the
    /// instance the caller saw; another one that took its id since is never started.
    pub async fn launch(
        &self,
        id: &str,
        uid: Option<&str>,
        server: Option<&str>,
        on_progress: OnProgress,
    ) -> Result<Started> {
        let inst = instances::get(&self.app_dir, id)?;
        if uid.is_some_and(|u| u != inst.uid) {
            return Err(Error::Invalid(format!(
                "La instancia {id} que querías abrir ya no existe: ahora hay otra con ese nombre."
            )));
        }
        if let Some(s) = server
            && !instances::valid_server(s)
        {
            return Err(Error::Invalid(format!(
                "{s} no es un server válido: usá host o host:puerto."
            )));
        }
        let ctx = self.ctx()?;
        let g = self.settings().guard;
        let memory_cap_mb =
            (g.enabled && g.cap_enabled).then(|| u64::from(inst.ram_mb) + u64::from(g.cap_over_mb));
        let started = runner::launch(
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
                saved: Some((&instances::config_file(&self.app_dir, &inst.id)?, &inst.uid)),
                memory_cap_mb,
                server: server.or(inst.server.as_deref()),
            },
        )
        .await?;
        // Watched from now on, not from the next tick: a client that hits its cap in its first
        // seconds is told about too.
        if let Some(job) = &started.job {
            let client = procs::Running {
                pid: started.pid,
                created: started.created,
                version: Some(inst.version),
                xmx_mb: Some(inst.ram_mb),
                ..procs::Running::default()
            };
            let named = guard::Named {
                uid: inst.uid,
                name: inst.name,
            };
            self.guard()
                .track(&client, &inst.id, &named, Some(job.clone()));
        }
        Ok(started)
    }

    /// Closes the instance's client like its X button does, or by force.
    /// `expected`: the client the caller saw; when another one runs now it is left alone.
    pub fn stop(&self, id: &str, force: bool, expected: Option<ClientRef>) -> Result<StopOutcome> {
        crate::paths::check_id(id)?;
        let Some((pid, created)) = runner::running_client(&self.app_dir, id) else {
            return Ok(StopOutcome::NotRunning);
        };
        if expected.is_some_and(|e| e != client_ref(pid, created)) {
            return Ok(StopOutcome::NotRunning);
        }
        if force {
            return Ok(if self.end_client(pid, created)? {
                StopOutcome::Killed
            } else {
                StopOutcome::NotRunning
            });
        }
        Ok(match self.ask_to_close(pid, created) {
            procs::Close::Sent => StopOutcome::Closing,
            procs::Close::NoWindow => StopOutcome::NoWindow,
            procs::Close::Refused => StopOutcome::Refused,
        })
    }

    /// Asks the client to close like its X button. The guardian hears of it only when Windows
    /// took the request, and waits meanwhile: it never finds the client gone without knowing.
    fn ask_to_close(&self, pid: u32, created: u64) -> procs::Close {
        let mut guard = self.guard();
        let asked = procs::close_windows(pid);
        if asked == procs::Close::Sent {
            guard.asked_to_close(pid, created, std::time::Instant::now());
        }
        asked
    }

    /// Ends the client by force; `false` when it was gone already. For the guardian, as above.
    fn end_client(&self, pid: u32, created: u64) -> Result<bool> {
        let mut guard = self.guard();
        let ended = procs::terminate(pid, created)
            .map_err(|e| Error::Invalid(format!("Windows no dejó cerrar el cliente ({e}).")))?;
        if ended {
            guard.asked_to_close(pid, created, std::time::Instant::now());
        }
        Ok(ended)
    }

    /// Closes the instance's client for a restart and waits until it is gone: asks it to close
    /// and gives Minecraft up to 30 s to save; with `force`, ends whatever is still running.
    /// `expected`: the client the caller meant; when another one runs now it is left alone.
    /// Blocking.
    pub fn close_and_wait(
        &self,
        id: &str,
        uid: Option<&str>,
        force: bool,
        expected: Option<ClientRef>,
    ) -> Result<CloseWait> {
        crate::paths::check_id(id)?;
        let Some((pid, created)) = runner::running_client(&self.app_dir, id) else {
            return Ok(CloseWait::Closed);
        };
        // Another instance took the id since: that client is not the one meant.
        if let Some(uid) = uid
            && instances::get(&self.app_dir, id)?.uid != uid
        {
            return Err(Error::UnknownInstance(id.into()));
        }
        if expected.is_some_and(|e| e != client_ref(pid, created)) {
            return Ok(CloseWait::Replaced);
        }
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
        let asked = self.ask_to_close(pid, created) == procs::Close::Sent;
        if asked && gone(CLOSE_WAIT) {
            return Ok(CloseWait::Closed);
        }
        if !force {
            return Ok(CloseWait::NeedsForce);
        }
        self.end_client(pid, created)?;
        Ok(if gone(std::time::Duration::from_secs(10)) {
            CloseWait::Closed
        } else {
            CloseWait::NeedsForce
        })
    }

    /// The last `tail` lines of the instance's game output (tokens hidden), the file they come
    /// from and the byte offset they end at, where following it goes on. Reads at most the
    /// last 2 MB, however big the file is.
    pub fn logs(&self, id: &str, tail: usize) -> Result<Logs> {
        let inst = instances::get(&self.app_dir, id)?;
        let file = self
            .app_dir
            .join("instances")
            .join(&inst.id)
            .join("logs")
            .join("stdout.log");
        let mut file_id = None;
        let (lines, end) = match std::fs::File::open(&file) {
            Ok(f) => {
                file_id = snl_protocol::file_id(&f);
                last_lines(f, tail, 2 * 1024 * 1024)?
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (Vec::new(), 0),
            Err(e) => return Err(e.into()),
        };
        Ok(Logs {
            path: file,
            file_id,
            lines: lines.iter().map(|l| snl_protocol::redact(l)).collect(),
            end,
        })
    }

    /// The guardian's tick over SnLauncher's own clients.
    fn guard_tick(
        &self,
        g: &snl_protocol::GuardSettings,
        running: &HashMap<String, procs::Running>,
        names: &HashMap<String, guard::Named>,
        private: &dyn Fn(u32) -> u64,
    ) -> Vec<guard::Action> {
        let logs = self.app_dir.join("instances");
        let report = |t: &guard::Tracked| {
            if procs::state(t.pid, t.created) != procs::State::Gone {
                return None;
            }
            // Its crash report, if it wrote one: a report older than the client is from an
            // earlier process that had the same PID.
            let file = logs
                .join(&t.instance_id)
                .join("logs")
                .join(format!("hs_err_pid{}.log", t.pid));
            let fresh = std::fs::metadata(&file)
                .and_then(|m| m.modified())
                .ok()
                .and_then(|m| m.duration_since(std::time::UNIX_EPOCH).ok())
                .is_some_and(|m| m.as_secs() + 2 >= t.started_unix);
            let exit_code = t.process.as_ref().and_then(|p| p.exit_code());
            if !fresh {
                return Some(guard::Left {
                    report: String::new(),
                    exit_code,
                });
            }
            let head = std::fs::File::open(&file).and_then(|f| {
                use std::io::Read;
                let mut b = Vec::new();
                f.take(4096).read_to_end(&mut b).map(|_| b)
            });
            Some(guard::Left {
                report: head
                    .map(|b| String::from_utf8_lossy(&b).into_owned())
                    .unwrap_or_default(),
                exit_code,
            })
        };
        self.guard().tick(
            g,
            running,
            names,
            private,
            &report,
            procs::system_commit(),
            std::time::Instant::now(),
            now_unix(),
        )
    }

    pub fn guard_alert(&self) -> Option<guard::Alert> {
        self.guard().alert.clone()
    }

    /// Deletes the game builds nothing needs any more (see `cleanup`). Blocking, and launches
    /// wait for it: for a thread of its own.
    pub fn free_disk(&self) -> Result<crate::cleanup::Freed> {
        let _launches_wait = runner::no_preparations();
        // Without a full look at what runs, nothing is known to be free.
        let Some(in_use) = procs::java_arguments() else {
            return Ok(crate::cleanup::Freed::default());
        };
        crate::cleanup::sweep(&self.app_dir, &in_use, std::time::SystemTime::now())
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

fn now_unix() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// How the UI and `snl` name the process `pid` started at `created`.
pub fn client_ref(pid: u32, created: u64) -> ClientRef {
    ClientRef {
        pid,
        started_at: procs::filetime_to_unix(created),
    }
}

/// A running client as the UI and `snl` see it. `version` is what it runs, which an edit of
/// its instance made since does not change (`fallback` when its command line has none).
fn client_view(
    r: &procs::Running,
    instance_id: &str,
    instance_name: &str,
    fallback: &str,
    isolated: Option<bool>,
    windows: &HashSet<u32>,
) -> ClientView {
    ClientView {
        pid: r.pid,
        instance_id: instance_id.into(),
        instance_name: instance_name.into(),
        version: r.version.clone().unwrap_or_else(|| fallback.into()),
        started_at: procs::filetime_to_unix(r.created),
        private_bytes: procs::query(r.pid).map(|p| p.private_bytes).unwrap_or(0),
        window: windows.contains(&r.pid),
        level: Level::Ok.as_str().into(),
        xmx_mb: r.xmx_mb,
        account: r.account.clone(),
        isolated,
        loader: r.loader.map(str::to_string),
        ram_history: Vec::new(),
    }
}

/// An instance just written, without looking for its client.
fn closed_view(inst: Instance) -> InstanceView {
    view(inst, &HashMap::new(), &HashSet::new(), Path::new(""))
}

fn view(
    inst: Instance,
    running: &HashMap<String, procs::Running>,
    windows: &HashSet<u32>,
    app_dir: &Path,
) -> InstanceView {
    // An instance with its own folder runs in `instances/<id>/data`.
    let own = app_dir.join("instances").join(&inst.id);
    let own = own.to_string_lossy().to_lowercase();
    let clients = running
        .get(&inst.id)
        .map(|r| {
            let isolated = r
                .data_dir
                .as_ref()
                .map(|d| Path::new(&d.to_lowercase()).starts_with(&own));
            let name = &inst.name;
            client_view(r, &inst.id, name, &inst.version, isolated, windows)
        })
        .into_iter()
        .collect();
    InstanceView {
        uid: inst.uid,
        rev: inst.rev,
        id: inst.id,
        name: inst.name,
        version: inst.version,
        ram_mb: inst.ram_mb,
        isolated: inst.isolated,
        account: inst.account,
        width: inst.width,
        height: inst.height,
        server: inst.server,
        preset: inst.preset,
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

/// What `Service::logs` read, tokens hidden.
#[derive(Debug, Serialize)]
pub struct Logs {
    pub path: PathBuf,
    /// Which file was read (`snl_protocol::file_id`): a new client writes another one.
    pub file_id: Option<String>,
    pub lines: Vec<String>,
    /// Byte offset the lines end at: the last complete line, so a half-written one is read
    /// again by whoever follows the file from here.
    pub end: u64,
}

/// The last `n` complete lines of `f`, reading at most its last `max` bytes, and the offset
/// right after the last of them.
fn last_lines(mut f: std::fs::File, n: usize, max: u64) -> Result<(Vec<String>, u64)> {
    use std::io::{Read, Seek, SeekFrom};
    let len = f.metadata()?.len();
    let from = len.saturating_sub(max);
    f.seek(SeekFrom::Start(from))?;
    let mut buf = Vec::with_capacity((len - from) as usize);
    f.take(len - from).read_to_end(&mut buf)?;
    // Only complete lines: up to the last newline, and from the first one when the read
    // started in the middle of the file.
    let Some(last_nl) = buf.iter().rposition(|&b| b == b'\n') else {
        return Ok((Vec::new(), from));
    };
    let start = if from == 0 {
        0
    } else {
        buf.iter()
            .position(|&b| b == b'\n')
            .map_or(last_nl + 1, |i| i + 1)
    };
    let end = from + last_nl as u64 + 1;
    let body = if start <= last_nl {
        &buf[start..last_nl]
    } else {
        &[][..]
    };
    let text = String::from_utf8_lossy(body);
    let all: Vec<&str> = if start <= last_nl {
        text.split('\n').collect()
    } else {
        Vec::new()
    };
    let skip = all.len().saturating_sub(n);
    Ok((
        all[skip..]
            .iter()
            .map(|l| l.trim_end_matches('\r').to_string())
            .collect(),
        end,
    ))
}

/// What comes after the last whole line, right after which `end` is: a crash message often has
/// no newline. Empty when `end` is not the start of a line.
fn open_line(mut f: std::fs::File, end: u64) -> Result<String> {
    use std::io::{Read, Seek, SeekFrom};
    f.seek(SeekFrom::Start(end.saturating_sub(1)))?;
    let mut buf = Vec::new();
    f.take(64 * 1024).read_to_end(&mut buf)?;
    let rest = match end {
        0 => &buf[..],
        _ => buf.strip_prefix(b"\n").unwrap_or_default(),
    };
    // Whole lines written since `end` was read may come first.
    let rest: Vec<String> = String::from_utf8_lossy(rest)
        .split('\n')
        .map(|l| snl_protocol::redact(l.trim_end_matches('\r')))
        .collect();
    let mut rest = rest.join("\r\n");
    // A token the game is still writing is not recognizable as one yet.
    if let Some(at) = rest.rfind("eyJ")
        && !rest[at..].contains(char::is_whitespace)
    {
        rest.truncate(at);
        rest.push_str("<redacted>");
    }
    Ok(rest)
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
    fn log_tails_are_bounded_and_end_at_a_whole_line() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("stdout.log");
        std::fs::write(&f, "one\r\ntwo\nthree\nhalf").unwrap();
        let open = || std::fs::File::open(&f).unwrap();
        let (lines, end) = last_lines(open(), 2, 1 << 20).unwrap();
        assert_eq!(lines, ["two", "three"]);
        assert_eq!(end, 15, "right after three's newline");
        assert_eq!(last_lines(open(), 0, 1 << 20).unwrap().0.len(), 0);
        // A read that starts mid-file drops the line it cut.
        assert_eq!(last_lines(open(), 10, 16).unwrap().0, ["two", "three"]);
        assert_eq!(last_lines(open(), 10, 12).unwrap().0, ["three"]);
        assert_eq!(last_lines(open(), 10, 7).unwrap().0, Vec::<String>::new());
        std::fs::write(&f, "").unwrap();
        assert_eq!(last_lines(open(), 5, 100).unwrap(), (Vec::new(), 0));
    }

    #[test]
    fn the_shown_log_has_the_line_the_game_died_writing() {
        let d = tempfile::tempdir().unwrap();
        let s = Service::new(d.path().to_path_buf());
        let file = s.log_file(instances::DEFAULT_ID).unwrap();
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        let shown = |raw: &str| {
            std::fs::write(&file, raw).unwrap();
            std::fs::read_to_string(s.log_view(instances::DEFAULT_ID).unwrap()).unwrap()
        };
        assert_eq!(shown("one\ntwo\n"), "one\r\ntwo\r\n");
        assert_eq!(shown("one\r\nout of memory"), "one\r\nout of memory");
        assert_eq!(shown("only this"), "only this");
        assert_eq!(shown(""), "");
        // Half a token is still a secret.
        assert_eq!(shown("one\nusing eyJhbGciOiJ"), "one\r\nusing <redacted>");
        assert_eq!(shown("--accessToken abc"), "--accessToken <redacted>");
    }

    #[test]
    fn a_launch_is_listed_until_it_ends_and_late_progress_is_ignored() {
        let d = tempfile::tempdir().unwrap();
        let s = Service::new(d.path().to_path_buf());
        s.launch_began("principal", "a1");
        assert_eq!(s.snapshot().launches[0].stage, "");
        let p = Progress {
            stage: "Bajando",
            done: 3,
            total: 9,
        };
        assert!(s.launch_progress("a1", p));
        let l = &s.snapshot().launches[0];
        assert_eq!(
            (l.instance_id.as_str(), l.done, l.total),
            ("principal", 3, 9)
        );
        s.launch_ended("a1");
        assert!(!s.launch_progress("a1", p));
        assert!(s.snapshot().launches.is_empty());
    }

    #[test]
    fn only_a_close_windows_accepted_counts_as_asked() {
        let d = tempfile::tempdir().unwrap();
        let s = Service::new(d.path().to_path_buf());
        let mut child = std::process::Command::new("cmd")
            .args(["/C", "ping", "-n", "10", "127.0.0.1", ">NUL"])
            .spawn()
            .unwrap();
        let pid = child.id();
        let created = procs::query(pid).unwrap().created;
        let r = procs::Running {
            pid,
            created,
            ..procs::Running::default()
        };
        s.guard().track(&r, "i", &guard::Named::default(), None);
        let asked = || s.guard().clients[&(pid, created)].asked_to_close.is_some();
        assert_eq!(s.ask_to_close(pid, created), procs::Close::NoWindow);
        assert!(!asked(), "it has no window: nothing was asked");
        assert!(s.end_client(pid, created).unwrap());
        assert!(asked());
        child.wait().unwrap();
        assert!(!s.end_client(pid, created).unwrap_or(false));
    }

    #[test]
    fn a_client_shows_what_it_started_with() {
        let d = tempfile::tempdir().unwrap();
        let s = Service::new(d.path().to_path_buf());
        let inst = instances::list(s.app_dir()).remove(0);
        let with = |dir: PathBuf| {
            let r = procs::Running {
                pid: 1,
                created: 1,
                account: Some("Alpha_1".into()),
                data_dir: Some(dir.to_string_lossy().to_uppercase()),
                ..procs::Running::default()
            };
            let running = HashMap::from([(inst.id.clone(), r)]);
            view(inst.clone(), &running, &HashSet::new(), s.app_dir())
                .clients
                .remove(0)
        };
        let own = with(s.app_dir().join("instances").join(&inst.id).join("data"));
        assert_eq!(own.isolated, Some(true));
        assert_eq!(own.account.as_deref(), Some("Alpha_1"));
        assert_eq!(own.version, inst.version, "unknown: the saved one");
        let lunar = with(PathBuf::from(r"C:\Users\x\.lunarclient"));
        assert_eq!(lunar.isolated, Some(false));
    }

    #[test]
    fn instances_from_before_uids_get_one_at_start() {
        let d = tempfile::tempdir().unwrap();
        let app = d.path().to_path_buf();
        let made = instances::list(Service::new(app.clone()).app_dir()).remove(0);
        let file = app.join("instances").join(&made.id).join("instance.json");
        let text = std::fs::read_to_string(&file).unwrap();
        std::fs::write(&file, text.replace(&made.uid, "")).unwrap();
        let first = instances::list(Service::new(app.clone()).app_dir()).remove(0);
        assert!(!first.uid.is_empty() && first.uid != made.uid);
        let again = instances::list(Service::new(app).app_dir()).remove(0);
        assert_eq!(again, first, "only once, and nothing else changes");
    }

    #[test]
    fn mods_never_land_in_an_instance_that_took_the_id_meanwhile() {
        let d = tempfile::tempdir().unwrap();
        let s = Service::new(d.path().to_path_buf());
        let draft = InstanceDraft {
            name: "Test".into(),
            version: "1.21.11".into(),
            ram_mb: 2048,
            isolated: true,
            account: None,
            width: 854,
            height: 480,
            server: None,
        };
        let old = s.create(&draft).unwrap();
        let jar = d.path().join("a.jar");
        std::fs::write(&jar, "x").unwrap();
        // Resolved, and then the wait for the folder: the instance changes in between.
        let (inst, dir) = s.mods_dir("test").unwrap();
        s.delete("test", &old.uid).unwrap();
        let hold = || s.hold_same_mods_dir("test", &inst, dir.clone());
        assert!(hold().is_err(), "deleted");
        let new = s.create(&draft).unwrap();
        assert!(hold().is_err(), "another one took its id");
        let (inst, dir) = s.mods_dir("test").unwrap();
        let other = InstanceDraft {
            version: "1.21.4".into(),
            ..draft
        };
        s.update("test", &new.uid, new.rev, &other).unwrap();
        assert!(
            s.hold_same_mods_dir("test", &inst, dir.clone()).is_err(),
            "its version changed"
        );
        assert!(!dir.join("a.jar").exists());
        assert_eq!(s.add_mods("test", &[jar]).unwrap().added, ["a.jar"]);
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
            server: None,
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

//! The RAM guardian. Every few seconds it measures each client SnLauncher started and the PC's
//! committed memory, then:
//! - **warn**: a Windows notification ("Test 2 usa 11 GB, conviene reiniciarlo");
//! - **critical**: a popup on top of everything (Reiniciar ahora / En 10 min / Ignorar 1 h);
//! - **reminder**: once a day for a client open longer than the configured hours;
//! - **cap**: when a client ends at its hard cap (see `job`), a popup offers to reopen it.
//!
//! The decisions are pure functions over `Tracked` state, so they are tested without clocks,
//! processes or windows; `tick` only gathers the numbers and carries the actions out.

use crate::job::{self, Job};
use crate::procs::{self, Running, Watched};
use serde::Serialize;
use snl_protocol::GuardSettings;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

pub const MB: u64 = 1024 * 1024;
pub const TICK: Duration = Duration::from_secs(5);
pub const SNOOZE: Duration = Duration::from_secs(10 * 60);
pub const IGNORE: Duration = Duration::from_secs(60 * 60);
const REMIND_EVERY: Duration = Duration::from_secs(24 * 60 * 60);
/// A client gone within this time of SnLauncher asking it to close closed because of that.
const CLOSING: Duration = Duration::from_secs(120);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Level {
    Ok,
    Warn,
    Critical,
}

impl Level {
    pub fn as_str(self) -> &'static str {
        match self {
            Level::Ok => "ok",
            Level::Warn => "warn",
            Level::Critical => "critical",
        }
    }
}

/// A client's level: its commit against its own `-Xmx` plus the configured margins.
pub fn client_level(g: &GuardSettings, private_bytes: u64, xmx_mb: Option<u32>) -> Level {
    let base = u64::from(xmx_mb.unwrap_or(4096)) * MB;
    if private_bytes >= base + u64::from(g.critical_over_mb) * MB {
        Level::Critical
    } else if private_bytes >= base + u64::from(g.warn_over_mb) * MB {
        Level::Warn
    } else {
        Level::Ok
    }
}

/// Percentage of the commit limit in use.
pub fn percent(used: u64, limit: u64) -> u8 {
    if limit == 0 {
        return 0;
    }
    u8::try_from((used.saturating_mul(100) / limit).min(100)).unwrap_or(100)
}

pub fn system_level(g: &GuardSettings, pct: u8) -> Level {
    if pct >= g.system_critical_pct {
        Level::Critical
    } else if pct >= g.system_warn_pct {
        Level::Warn
    } else {
        Level::Ok
    }
}

/// What the popup shows and answers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Alert {
    /// Changes with every alert, so an answer never applies to a newer one.
    pub id: u64,
    /// `critical` (restart?), `capped` (closed at the cap: reopen?) or `needs_force` (did
    /// not close on its own: force it?).
    pub kind: &'static str,
    pub instance_id: String,
    /// Tells that instance apart from a later one with the same id: Reabrir never starts
    /// another one.
    #[serde(skip)]
    pub instance_uid: String,
    pub instance_name: String,
    pub private_bytes: u64,
    pub xmx_mb: Option<u32>,
    /// The PC's memory in use, in percent.
    pub system_pct: u8,
    /// Raised by the PC's memory rather than this client's own size.
    pub because_system: bool,
    /// The client it is about: a restart never touches another one started since.
    pub pid: u32,
    #[serde(skip)]
    pub created: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    Notify {
        title: String,
        body: String,
    },
    Popup(Alert),
    /// The popup's alert is about a client that closed on its own: take the popup down.
    ClosePopup,
}

/// What the guardian remembers of one running client.
pub struct Tracked {
    pub instance_id: String,
    pub instance_uid: String,
    pub name: String,
    pub pid: u32,
    pub created: u64,
    pub started_unix: u64,
    pub xmx_mb: Option<u32>,
    pub private_bytes: u64,
    pub level: Level,
    /// No popup before this.
    pub quiet_until: Option<Instant>,
    /// A popup for its current critical spell was shown (or is showing).
    pub popped: bool,
    pub last_reminder: Option<Instant>,
    /// Its cap job, kept open to read the peak once it is gone.
    pub job: Option<Arc<Job>>,
    /// Its process, kept open to read how it ended.
    pub process: Option<Watched>,
    /// When SnLauncher last asked it to close.
    pub asked_to_close: Option<Instant>,
}

impl Tracked {
    fn new(
        r: &Running,
        instance_id: String,
        instance_uid: String,
        name: String,
        job: Option<Arc<Job>>,
    ) -> Self {
        Self {
            instance_id,
            instance_uid,
            name,
            pid: r.pid,
            created: r.created,
            started_unix: procs::filetime_to_unix(r.created),
            xmx_mb: r.xmx_mb,
            private_bytes: 0,
            level: Level::Ok,
            quiet_until: None,
            popped: false,
            last_reminder: None,
            job,
            process: Watched::open(r.pid, r.created),
            asked_to_close: None,
        }
    }
}

/// What a client that is gone left behind.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Left {
    /// The head of its crash report, empty when it wrote none.
    pub report: String,
    /// `None` when it could not be read.
    pub exit_code: Option<u32>,
}

/// The instance a running client belongs to, as saved now.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Named {
    pub uid: String,
    pub name: String,
}

fn gb(bytes: u64) -> String {
    let t = format!("{:.1}", bytes as f64 / (1024.0 * MB as f64));
    t.strip_suffix(".0").unwrap_or(&t).replace('.', ",") + " GB"
}

/// One client's step: what changed since the last tick and what to do about it.
pub fn step_client(
    g: &GuardSettings,
    t: &mut Tracked,
    level: Level,
    now: Instant,
    now_unix: u64,
    system_pct: u8,
) -> Vec<Action> {
    let mut out = Vec::new();
    let before = t.level;
    t.level = level;
    if level == Level::Warn && before == Level::Ok {
        out.push(Action::Notify {
            title: format!("{} usa {}", t.name, gb(t.private_bytes)),
            body: "Conviene reiniciarlo cuando puedas: así libera memoria.".into(),
        });
    }
    if level < Level::Critical {
        t.popped = false;
    } else if !t.popped && t.quiet_until.is_none_or(|q| now >= q) {
        out.push(Action::Popup(Alert {
            id: 0,
            kind: "critical",
            instance_id: t.instance_id.clone(),
            instance_uid: t.instance_uid.clone(),
            instance_name: t.name.clone(),
            private_bytes: t.private_bytes,
            xmx_mb: t.xmx_mb,
            system_pct,
            because_system: false,
            pid: t.pid,
            created: t.created,
        }));
    }
    if g.reminder_hours > 0 {
        let open_h = now_unix.saturating_sub(t.started_unix) / 3600;
        let due = t
            .last_reminder
            .is_none_or(|r| now.duration_since(r) >= REMIND_EVERY);
        if open_h >= u64::from(g.reminder_hours) && due {
            t.last_reminder = Some(now);
            out.push(Action::Notify {
                title: format!("{} lleva {} abierto", t.name, days_hours(open_h)),
                body: "Reiniciarlo de vez en cuando evita que la memoria se acumule.".into(),
            });
        }
    }
    out
}

fn days_hours(h: u64) -> String {
    match (h / 24, h % 24) {
        (0, h) => format!("{h} h"),
        (d, 0) => format!("{d} d"),
        (d, h) => format!("{d} d {h} h"),
    }
}

/// The PC-wide step. `biggest` is the client a critical PC would restart first.
pub struct SystemState {
    pub level: Level,
    pub quiet_until: Option<Instant>,
    pub popped: bool,
}

impl Default for SystemState {
    fn default() -> Self {
        Self {
            level: Level::Ok,
            quiet_until: None,
            popped: false,
        }
    }
}

pub fn step_system(
    s: &mut SystemState,
    level: Level,
    pct: u8,
    now: Instant,
    biggest: Option<&Tracked>,
) -> Vec<Action> {
    let mut out = Vec::new();
    let before = s.level;
    s.level = level;
    if level >= Level::Warn && before == Level::Ok {
        out.push(Action::Notify {
            title: format!("La memoria de la PC está al {pct}%"),
            body: match biggest {
                Some(t) => format!(
                    "{} es el cliente que más usa ({}).",
                    t.name,
                    gb(t.private_bytes)
                ),
                None => "Cerrá lo que no uses para que nada se cuelgue.".into(),
            },
        });
    }
    if level < Level::Critical {
        s.popped = false;
    } else if !s.popped
        && s.quiet_until.is_none_or(|q| now >= q)
        && let Some(t) = biggest
    {
        out.push(Action::Popup(Alert {
            id: 0,
            kind: "critical",
            instance_id: t.instance_id.clone(),
            instance_uid: t.instance_uid.clone(),
            instance_name: t.name.clone(),
            private_bytes: t.private_bytes,
            xmx_mb: t.xmx_mb,
            system_pct: pct,
            because_system: true,
            pid: t.pid,
            created: t.created,
        }));
    }
    out
}

/// Whether a client that is gone was closed on purpose: it reported a normal exit, or
/// SnLauncher ended it or had just asked it to close.
fn closed_on_purpose(t: &Tracked, left: &Left, now: Instant) -> bool {
    matches!(left.exit_code, Some(0 | procs::FORCED_EXIT))
        || t.asked_to_close
            .is_some_and(|at| now.duration_since(at) <= CLOSING)
}

/// A client that is gone: did the cap end it?
pub fn ended(t: &Tracked, left: &Left, now: Instant) -> Option<Action> {
    let (peak, limit) = t.job.as_ref()?.peak_and_limit()?;
    job::ended_at_cap(peak, limit, &left.report, closed_on_purpose(t, left, now)).then(|| {
        Action::Popup(Alert {
            id: 0,
            kind: "capped",
            instance_id: t.instance_id.clone(),
            instance_uid: t.instance_uid.clone(),
            instance_name: t.name.clone(),
            private_bytes: peak,
            xmx_mb: t.xmx_mb,
            system_pct: 0,
            because_system: false,
            pid: t.pid,
            created: t.created,
        })
    })
}

/// The guardian's memory between ticks.
pub struct State {
    pub clients: HashMap<(u32, u64), Tracked>,
    /// Clients of the official launcher: watched for notifications only.
    official: HashMap<(u32, u64), Tracked>,
    pub system: SystemState,
    pub alert: Option<Alert>,
    /// Alerts told only once (cap closures, clients that did not close) waiting for the
    /// popup, so none is dropped.
    queue: std::collections::VecDeque<Alert>,
    next_id: u64,
}

impl Default for State {
    fn default() -> Self {
        Self {
            clients: HashMap::new(),
            official: HashMap::new(),
            system: SystemState::default(),
            alert: None,
            queue: std::collections::VecDeque::new(),
            next_id: 1,
        }
    }
}

impl State {
    /// Starts watching a client the moment it was started, with the job that caps it: one that
    /// hits its cap before the next tick is still told about.
    pub fn track(&mut self, r: &Running, id: &str, named: &Named, job: Option<Arc<Job>>) {
        let t = Tracked::new(r, id.into(), named.uid.clone(), named.name.clone(), job);
        self.clients.insert((r.pid, r.created), t);
    }

    /// SnLauncher asks the client (`pid`, `created`) to close: how near the cap it ever came
    /// says nothing about why it ends now.
    pub fn asked_to_close(&mut self, pid: u32, created: u64, now: Instant) {
        if let Some(t) = self.clients.get_mut(&(pid, created)) {
            t.asked_to_close = Some(now);
        }
    }

    /// The guardian is off: it forgets the clients and takes its own warnings down. A restart
    /// that needs an answer still gets its popup.
    pub fn off(&mut self) -> Vec<Action> {
        self.clients.clear();
        self.official.clear();
        self.system = SystemState::default();
        self.queue.retain(|a| a.kind == "needs_force");
        let retired = self.alert.take_if(|a| a.kind != "needs_force").is_some();
        let mut out = self.deliver(Vec::new());
        if retired && self.alert.is_none() {
            out.push(Action::ClosePopup);
        }
        out
    }

    /// One tick over the clients running now (`running`: instance id -> client; `names`:
    /// instance id -> instance). `report` is asked about a tracked client missing from `running`:
    /// `None` while it is not certainly gone (the list is best effort), else what it left
    /// behind. Returns the actions to carry out; a popup is only returned when no other alert
    /// is waiting, and then becomes the current alert.
    #[allow(clippy::too_many_arguments)]
    pub fn tick(
        &mut self,
        g: &GuardSettings,
        running: &HashMap<String, Running>,
        names: &HashMap<String, Named>,
        private: &dyn Fn(u32) -> u64,
        report: &dyn Fn(&Tracked) -> Option<Left>,
        commit: Option<(u64, u64)>,
        now: Instant,
        now_unix: u64,
    ) -> Vec<Action> {
        let mut actions = Vec::new();
        // Gone clients first: a cap closure is worth telling.
        let live: Vec<(u32, u64)> = running.values().map(|r| (r.pid, r.created)).collect();
        let gone: Vec<(u32, u64)> = self
            .clients
            .keys()
            .filter(|k| !live.contains(k))
            .copied()
            .collect();
        let mut retired = false;
        for k in gone {
            let Some(left) = self.clients.get(&k).and_then(report) else {
                continue;
            };
            // A warning about a client that is gone no longer applies (a cap closure of it
            // replaces it below).
            if self
                .alert
                .as_ref()
                .is_some_and(|a| a.kind != "capped" && !a.because_system && (a.pid, a.created) == k)
            {
                self.alert = None;
                retired = true;
            }
            self.queue
                .retain(|a| a.kind == "capped" || (a.pid, a.created) != k);
            if let Some(t) = self.clients.remove(&k)
                && let Some(a) = ended(&t, &left, now)
            {
                actions.push(Action::Notify {
                    title: format!("{} se cerró por el tope de memoria", t.name),
                    body: "La PC y el resto de los programas siguen bien.".into(),
                });
                actions.push(a);
            }
        }
        let pct = commit.map(|(u, l)| percent(u, l)).unwrap_or(0);
        for (id, r) in running {
            let t = self.clients.entry((r.pid, r.created)).or_insert_with(|| {
                let n = names.get(id).cloned().unwrap_or_else(|| Named {
                    uid: String::new(),
                    name: id.clone(),
                });
                Tracked::new(r, id.clone(), n.uid, n.name, None)
            });
            // A client started before this SnLauncher, or seen just before its cap was set.
            if t.job.is_none() {
                t.job = Job::open(r.pid, r.created).map(Arc::new);
            }
            t.private_bytes = private(r.pid);
            let level = client_level(g, t.private_bytes, t.xmx_mb);
            actions.extend(step_client(g, t, level, now, now_unix, pct));
        }
        if commit.is_some() {
            let biggest = self.clients.values().max_by_key(|t| t.private_bytes);
            let level = system_level(g, pct);
            actions.extend(step_system(&mut self.system, level, pct, now, biggest));
        }
        let mut out = self.deliver(actions);
        if retired && self.alert.is_none() {
            out.push(Action::ClosePopup);
        }
        out
    }

    /// Only one popup at a time. A critical one comes back on a later tick; the others are told
    /// once, so they wait in the queue, and replace a critical alert about their own client.
    fn deliver(&mut self, actions: Vec<Action>) -> Vec<Action> {
        let mut out = Vec::new();
        for a in actions {
            match a {
                Action::Popup(alert) if alert.kind != "critical" => {
                    let stale = self.alert.as_ref().is_some_and(|cur| {
                        cur.kind == "critical"
                            && (cur.pid, cur.created) == (alert.pid, alert.created)
                    });
                    if stale {
                        self.alert = None;
                    }
                    self.queue.push_back(alert);
                }
                Action::Popup(alert) => {
                    if self.alert.is_none() {
                        out.push(Action::Popup(self.show(alert)));
                    }
                }
                n => out.push(n),
            }
        }
        if self.alert.is_none()
            && let Some(next) = self.queue.pop_front()
        {
            out.push(Action::Popup(self.show(next)));
        }
        out
    }

    /// The official launcher's clients: SnLauncher cannot cap or restart them, so they only
    /// get the notifications (high RAM, critical RAM, open for days).
    pub fn tick_official(
        &mut self,
        g: &GuardSettings,
        official: &[Running],
        private: &dyn Fn(u32) -> u64,
        gone: &dyn Fn(u32, u64) -> bool,
        now: Instant,
        now_unix: u64,
    ) -> Vec<Action> {
        // A client missing from one list (it is best effort) is kept until surely gone, so
        // its notifications are never repeated.
        self.official
            .retain(|k, _| official.iter().any(|r| (r.pid, r.created) == *k) || !gone(k.0, k.1));
        let mut out = Vec::new();
        for r in official {
            let t = self.official.entry((r.pid, r.created)).or_insert_with(|| {
                let name = match &r.version {
                    Some(v) => format!("Lunar Client {v}"),
                    None => "Lunar Client".into(),
                };
                Tracked::new(r, String::new(), String::new(), name, None)
            });
            t.private_bytes = private(r.pid);
            let before = t.level;
            let level = client_level(g, t.private_bytes, t.xmx_mb);
            out.extend(
                step_client(g, t, level, now, now_unix, 0)
                    .into_iter()
                    .filter(|a| matches!(a, Action::Notify { .. })),
            );
            if level == Level::Critical && before < Level::Critical {
                out.push(Action::Notify {
                    title: format!("{} usa {}", t.name, gb(t.private_bytes)),
                    body: "Está en nivel crítico: cerralo y abrilo de nuevo antes de que la PC se quede sin memoria.".into(),
                });
            }
        }
        out
    }

    fn show(&mut self, mut alert: Alert) -> Alert {
        alert.id = self.next_id;
        self.next_id += 1;
        self.mark_popped(&alert);
        self.alert = Some(alert.clone());
        alert
    }

    /// The popup window closed without an answer (its X, or it could not open): a critical
    /// alert comes back after the snooze, the others are done.
    pub fn closed(&mut self, now: Instant) {
        if let Some(a) = self.alert.take()
            && a.kind == "critical"
        {
            self.quiet(&a, SNOOZE, now);
        }
    }

    fn mark_popped(&mut self, alert: &Alert) {
        if alert.because_system {
            self.system.popped = true;
        } else if let Some(t) = self.clients.get_mut(&(alert.pid, alert.created)) {
            t.popped = true;
        }
    }

    /// A new alert raised outside a tick (a restart that needs force): shown now (`true`), or
    /// after the one that is showing, which is never replaced.
    pub fn raise(&mut self, alert: Alert) -> bool {
        self.deliver(vec![Action::Popup(alert)])
            .iter()
            .any(|a| matches!(a, Action::Popup(_)))
    }

    /// The popup was answered "later": quiet for `d`, then it may pop again.
    pub fn quiet(&mut self, alert: &Alert, d: Duration, now: Instant) {
        if alert.because_system {
            self.system.quiet_until = Some(now + d);
            self.system.popped = false;
        } else if let Some(t) = self.clients.get_mut(&(alert.pid, alert.created)) {
            t.quiet_until = Some(now + d);
            t.popped = false;
        }
    }

    /// Takes the current alert if it is `id`.
    pub fn answer(&mut self, id: u64) -> Option<Alert> {
        if self.alert.as_ref().is_some_and(|a| a.id == id) {
            self.alert.take()
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn g() -> GuardSettings {
        GuardSettings::default()
    }

    fn no_report(_: &Tracked) -> Option<Left> {
        Some(Left::default())
    }

    fn named(id: &str, name: &str) -> HashMap<String, Named> {
        let n = Named {
            uid: format!("uid-{id}"),
            name: name.into(),
        };
        HashMap::from([(id.to_string(), n)])
    }

    fn running(pid: u32, xmx: u32) -> Running {
        Running {
            pid,
            created: 1000 + u64::from(pid),
            version: Some("1.21.11".into()),
            xmx_mb: Some(xmx),
            ..Running::default()
        }
    }

    #[test]
    fn client_levels_follow_xmx_and_margins() {
        let g = g();
        assert_eq!(client_level(&g, 6 * 1024 * MB, Some(4096)), Level::Ok);
        assert_eq!(client_level(&g, 7 * 1024 * MB, Some(4096)), Level::Warn);
        assert_eq!(
            client_level(&g, 10 * 1024 * MB, Some(4096)),
            Level::Critical
        );
        assert_eq!(system_level(&g, 74), Level::Ok);
        assert_eq!(system_level(&g, 75), Level::Warn);
        assert_eq!(system_level(&g, 90), Level::Critical);
        assert_eq!(percent(3, 4), 75);
        assert_eq!(percent(1, 0), 0);
    }

    #[test]
    fn warn_notifies_once_and_critical_pops_once_until_snoozed() {
        let g = g();
        let mut st = State::default();
        let run = HashMap::from([("test".to_string(), running(10, 4096))]);
        let names = named("test", "Test");
        let t0 = Instant::now();
        let size = std::cell::Cell::new(7 * 1024 * MB);
        let private = |_: u32| size.get();

        let a = st.tick(
            &g,
            &run,
            &names,
            &private,
            &no_report,
            Some((10, 100)),
            t0,
            0,
        );
        assert!(
            matches!(&a[..], [Action::Notify { title, .. }] if title.starts_with("Test usa 7 GB"))
        );
        let a = st.tick(
            &g,
            &run,
            &names,
            &private,
            &no_report,
            Some((10, 100)),
            t0,
            0,
        );
        assert!(a.is_empty(), "no repeat while it stays at warn");

        size.set(11 * 1024 * MB);
        let a = st.tick(
            &g,
            &run,
            &names,
            &private,
            &no_report,
            Some((10, 100)),
            t0,
            0,
        );
        let alert = match &a[..] {
            [Action::Popup(al)] => al.clone(),
            other => panic!("{other:?}"),
        };
        assert_eq!(
            (alert.kind, alert.instance_id.as_str()),
            ("critical", "test")
        );
        assert!(
            st.tick(
                &g,
                &run,
                &names,
                &private,
                &no_report,
                Some((10, 100)),
                t0,
                0
            )
            .is_empty()
        );

        // "En 10 min": quiet, then it pops again if still critical.
        let answered = st.answer(alert.id).unwrap();
        st.quiet(&answered, SNOOZE, t0);
        assert!(
            st.tick(
                &g,
                &run,
                &names,
                &private,
                &no_report,
                Some((10, 100)),
                t0 + Duration::from_secs(60),
                0
            )
            .is_empty()
        );
        let a = st.tick(
            &g,
            &run,
            &names,
            &private,
            &no_report,
            Some((10, 100)),
            t0 + SNOOZE,
            0,
        );
        assert!(matches!(&a[..], [Action::Popup(al)] if al.id > alert.id));
    }

    #[test]
    fn a_critical_pc_pops_for_the_biggest_client_and_warns_without_clients() {
        let g = g();
        let mut st = State::default();
        let run = HashMap::from([
            ("a".to_string(), running(1, 4096)),
            ("b".to_string(), running(2, 4096)),
        ]);
        let names = HashMap::new();
        let private = |pid: u32| {
            if pid == 2 {
                5 * 1024 * MB
            } else {
                3 * 1024 * MB
            }
        };
        let a = st.tick(
            &g,
            &run,
            &names,
            &private,
            &no_report,
            Some((90, 100)),
            Instant::now(),
            0,
        );
        let popup = a.iter().find_map(|x| match x {
            Action::Popup(al) => Some(al.clone()),
            _ => None,
        });
        let popup = popup.expect("popup");
        assert!(popup.because_system && popup.instance_id == "b" && popup.system_pct == 90);
        assert!(
            a.iter()
                .any(|x| matches!(x, Action::Notify { title, .. } if title.contains("90%")))
        );

        let mut st = State::default();
        let a = st.tick(
            &g,
            &HashMap::new(),
            &names,
            &private,
            &no_report,
            Some((80, 100)),
            Instant::now(),
            0,
        );
        assert!(matches!(&a[..], [Action::Notify { .. }]));
    }

    #[test]
    fn long_running_clients_are_reminded_once_a_day() {
        let mut g = g();
        g.warn_over_mb = 60_000;
        g.critical_over_mb = 61_000;
        g.cap_over_mb = 62_000;
        let mut st = State::default();
        let r = running(3, 4096);
        let start = crate::procs::filetime_to_unix(r.created);
        let run = HashMap::from([("x".to_string(), r)]);
        let names = named("x", "X");
        let private = |_: u32| MB;
        let t0 = Instant::now();
        let at = |h: u64| start + h * 3600;
        assert!(
            st.tick(&g, &run, &names, &private, &no_report, None, t0, at(47))
                .is_empty()
        );
        let a = st.tick(&g, &run, &names, &private, &no_report, None, t0, at(49));
        assert!(
            matches!(&a[..], [Action::Notify { title, .. }] if title == "X lleva 2 d 1 h abierto")
        );
        assert!(
            st.tick(
                &g,
                &run,
                &names,
                &private,
                &no_report,
                None,
                t0 + Duration::from_secs(3600),
                at(50)
            )
            .is_empty()
        );
        assert_eq!(
            st.tick(
                &g,
                &run,
                &names,
                &private,
                &no_report,
                None,
                t0 + REMIND_EVERY,
                at(73)
            )
            .len(),
            1
        );
    }

    #[test]
    fn answers_apply_only_to_the_current_alert() {
        let mut st = State::default();
        assert!(st.raise(alert("needs_force", 1)));
        let id = st.alert.as_ref().unwrap().id;
        assert!(st.answer(id + 1).is_none());
        assert_eq!(st.answer(id).map(|x| x.kind), Some("needs_force"));
        assert!(st.alert.is_none());
    }

    fn alert(kind: &'static str, pid: u32) -> Alert {
        Alert {
            id: 0,
            kind,
            instance_id: format!("i{pid}"),
            instance_uid: format!("uid-i{pid}"),
            instance_name: format!("I{pid}"),
            private_bytes: 0,
            xmx_mb: None,
            system_pct: 0,
            because_system: false,
            pid,
            created: u64::from(pid) * 10,
        }
    }

    fn kinds(a: &[Action]) -> Vec<(&'static str, u32)> {
        a.iter()
            .filter_map(|a| match a {
                Action::Popup(x) => Some((x.kind, x.pid)),
                Action::Notify { .. } | Action::ClosePopup => None,
            })
            .collect()
    }

    #[test]
    fn cap_closures_wait_their_turn_and_replace_their_own_warning() {
        let mut st = State::default();
        let first = st.deliver(vec![Action::Popup(alert("critical", 1))]);
        assert_eq!(kinds(&first), [("critical", 1)]);
        // Two clients hit their caps in one tick while another client's popup shows.
        let out = st.deliver(vec![
            Action::Popup(alert("capped", 2)),
            Action::Popup(alert("capped", 3)),
            Action::Popup(alert("critical", 4)),
        ]);
        assert!(kinds(&out).is_empty(), "the current popup stays");
        let id = st.alert.as_ref().unwrap().id;
        st.answer(id);
        assert_eq!(kinds(&st.deliver(Vec::new())), [("capped", 2)]);
        let id = st.alert.as_ref().unwrap().id;
        st.answer(id);
        assert_eq!(kinds(&st.deliver(Vec::new())), [("capped", 3)]);

        // The client a critical popup is about ends at its cap: the cap news replaces it.
        let mut st = State::default();
        st.deliver(vec![Action::Popup(alert("critical", 5))]);
        let out = st.deliver(vec![Action::Popup(alert("capped", 5))]);
        assert_eq!(kinds(&out), [("capped", 5)]);
    }

    #[test]
    fn a_client_that_did_not_close_waits_for_the_alert_that_is_showing() {
        let mut st = State::default();
        st.deliver(vec![Action::Popup(alert("capped", 1))]);
        assert!(!st.raise(alert("needs_force", 2)), "the current one stays");
        assert_eq!(st.alert.as_ref().map(|a| a.kind), Some("capped"));
        let id = st.alert.as_ref().unwrap().id;
        st.answer(id);
        assert_eq!(kinds(&st.deliver(Vec::new())), [("needs_force", 2)]);
    }

    #[test]
    fn turning_the_guardian_off_takes_its_warnings_down() {
        let g = g();
        let run = HashMap::from([("i".to_string(), running(7, 2048))]);
        let big = |_: u32| 12 * 1024 * MB;
        let mut st = State::default();
        let now = Instant::now();
        st.tick(&g, &run, &named("i", "I"), &big, &no_report, None, now, 0);
        assert!(st.alert.is_some());
        st.queue.push_back(alert("capped", 8));
        assert_eq!(st.off(), [Action::ClosePopup]);
        assert!(st.alert.is_none() && st.queue.is_empty() && st.clients.is_empty());
        assert!(st.off().is_empty(), "nothing left to take down");

        st.raise(alert("needs_force", 9));
        assert!(st.off().is_empty(), "an answer is still pending");
        assert!(st.alert.is_some());
    }

    /// A real process under a cap it is already near: what decides is how it ended.
    #[test]
    fn a_client_near_its_cap_is_told_about_only_when_the_cap_ended_it() {
        let gone = |code: Option<u32>, ask: bool| {
            let mut child = std::process::Command::new("cmd")
                .args(["/C", "ping", "-n", "5", "127.0.0.1", ">NUL"])
                .spawn()
                .unwrap();
            let pid = child.id();
            let created = procs::query(pid).unwrap().created;
            // Under the heuristic's margin, so any peak counts as "near the cap".
            let job = job::cap(&child, pid, created, 100 * MB).unwrap();
            let r = Running {
                created,
                ..running(pid, 2048)
            };
            let mut st = State::default();
            let n = named("i", "I").remove("i").unwrap();
            st.track(&r, "i", &n, Some(Arc::new(job)));
            let now = Instant::now();
            if ask {
                st.asked_to_close(pid, created, now);
            }
            child.kill().unwrap();
            child.wait().unwrap();
            // Gone before any tick ever saw it running.
            let left = |_: &Tracked| {
                Some(Left {
                    report: String::new(),
                    exit_code: code,
                })
            };
            let a = st.tick(
                &g(),
                &HashMap::new(),
                &named("i", "I"),
                &|_| 0,
                &left,
                None,
                now,
                0,
            );
            assert!(st.clients.is_empty());
            (kinds(&a), st.alert.map(|a| a.instance_uid))
        };
        let (told, uid) = gone(Some(1), false);
        assert_eq!(told.len(), 1, "crashed near the cap");
        assert_eq!((told[0].0, uid.as_deref()), ("capped", Some("uid-i")));
        assert!(gone(Some(0), false).0.is_empty(), "closed normally");
        assert!(gone(Some(procs::FORCED_EXIT), false).0.is_empty());
        assert!(gone(Some(1), true).0.is_empty(), "SnLauncher closed it");
    }

    #[test]
    fn closing_the_popup_snoozes_a_critical_alert_and_ends_the_rest() {
        let g = g();
        let names = named("i", "I");
        let run = HashMap::from([("i".to_string(), running(7, 2048))]);
        let big = |_: u32| 12 * 1024 * MB;
        let t0 = Instant::now();
        let mut st = State::default();
        let a = st.tick(&g, &run, &names, &big, &no_report, None, t0, 0);
        assert_eq!(kinds(&a), [("critical", 7)]);
        st.closed(t0);
        assert!(st.alert.is_none());
        let a = st.tick(
            &g,
            &run,
            &names,
            &big,
            &no_report,
            None,
            t0 + Duration::from_secs(60),
            0,
        );
        assert!(kinds(&a).is_empty(), "snoozed");
        let a = st.tick(&g, &run, &names, &big, &no_report, None, t0 + SNOOZE, 0);
        assert_eq!(kinds(&a), [("critical", 7)]);

        st.alert = None;
        st.raise(alert("needs_force", 7));
        st.closed(t0);
        assert!(st.alert.is_none());
    }

    #[test]
    fn a_warning_about_a_client_that_closed_goes_away() {
        let g = g();
        let names = HashMap::new();
        let run = HashMap::from([("i".to_string(), running(7, 2048))]);
        let big = |_: u32| 12 * 1024 * MB;
        let t0 = Instant::now();
        let mut st = State::default();
        let a = st.tick(&g, &run, &names, &big, &no_report, None, t0, 0);
        assert_eq!(kinds(&a), [("critical", 7)]);
        let a = st.tick(&g, &HashMap::new(), &names, &big, &no_report, None, t0, 0);
        assert!(st.alert.is_none());
        assert!(a.contains(&Action::ClosePopup));
    }

    #[test]
    fn official_clients_only_get_notifications() {
        let g = g();
        let t0 = Instant::now();
        let mut st = State::default();
        let off = [running(9, 4096)];
        let small = |_: u32| MB;
        assert!(
            st.tick_official(&g, &off, &small, &|_, _| true, t0, 0)
                .is_empty()
        );
        // Straight past critical: one notification, never a popup.
        let huge = |_: u32| 16 * 1024 * MB;
        let a = st.tick_official(&g, &off, &huge, &|_, _| true, t0, 0);
        assert_eq!(a.len(), 1);
        assert!(
            matches!(&a[0], Action::Notify { title, .. } if title.contains("Lunar Client 1.21.11"))
        );
        assert!(
            st.tick_official(&g, &off, &huge, &|_, _| true, t0, 0)
                .is_empty(),
            "told once"
        );
        assert!(st.alert.is_none());
        st.tick_official(&g, &[], &huge, &|_, _| false, t0, 0);
        assert_eq!(st.official.len(), 1, "not surely gone: kept");
        st.tick_official(&g, &[], &huge, &|_, _| true, t0, 0);
        assert!(st.official.is_empty());
    }

    #[test]
    fn a_client_missing_from_one_list_is_kept_until_it_is_surely_gone() {
        let g = g();
        let names = HashMap::new();
        let run = HashMap::from([("i".to_string(), running(7, 2048))]);
        let small = |_: u32| MB;
        let t0 = Instant::now();
        let mut st = State::default();
        st.tick(&g, &run, &names, &small, &no_report, None, t0, 0);
        assert_eq!(st.clients.len(), 1);
        let unsure = |_: &Tracked| None;
        st.tick(&g, &HashMap::new(), &names, &small, &unsure, None, t0, 0);
        assert_eq!(st.clients.len(), 1, "the list failed, the client lives on");
        st.tick(&g, &HashMap::new(), &names, &small, &no_report, None, t0, 0);
        assert!(st.clients.is_empty());
    }
}

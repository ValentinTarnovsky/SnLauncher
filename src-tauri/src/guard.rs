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
use crate::procs::Running;
use serde::Serialize;
use snl_protocol::GuardSettings;
use std::collections::HashMap;
use std::time::{Duration, Instant};

pub const MB: u64 = 1024 * 1024;
pub const TICK: Duration = Duration::from_secs(5);
pub const SNOOZE: Duration = Duration::from_secs(10 * 60);
pub const IGNORE: Duration = Duration::from_secs(60 * 60);
const REMIND_EVERY: Duration = Duration::from_secs(24 * 60 * 60);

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
    pub instance_name: String,
    pub private_bytes: u64,
    pub xmx_mb: Option<u32>,
    /// The PC's memory in use, in percent.
    pub system_pct: u8,
    /// Raised by the PC's memory rather than this client's own size.
    pub because_system: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    Notify { title: String, body: String },
    Popup(Alert),
}

/// What the guardian remembers of one running client.
pub struct Tracked {
    pub instance_id: String,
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
    pub job: Option<Job>,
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
            instance_name: t.name.clone(),
            private_bytes: t.private_bytes,
            xmx_mb: t.xmx_mb,
            system_pct,
            because_system: false,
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
            instance_name: t.name.clone(),
            private_bytes: t.private_bytes,
            xmx_mb: t.xmx_mb,
            system_pct: pct,
            because_system: true,
        }));
    }
    out
}

/// A client that is gone: did the cap end it? `report` is what it left behind (its crash report
/// and the end of its output).
pub fn ended(t: &Tracked, report: &str) -> Option<Action> {
    let (peak, limit) = t.job.as_ref()?.peak_and_limit()?;
    job::ended_at_cap(peak, limit, report).then(|| {
        Action::Popup(Alert {
            id: 0,
            kind: "capped",
            instance_id: t.instance_id.clone(),
            instance_name: t.name.clone(),
            private_bytes: peak,
            xmx_mb: t.xmx_mb,
            system_pct: 0,
            because_system: false,
        })
    })
}

/// The guardian's memory between ticks.
pub struct State {
    pub clients: HashMap<(u32, u64), Tracked>,
    pub system: SystemState,
    pub alert: Option<Alert>,
    next_id: u64,
}

impl Default for State {
    fn default() -> Self {
        Self {
            clients: HashMap::new(),
            system: SystemState {
                level: Level::Ok,
                quiet_until: None,
                popped: false,
            },
            alert: None,
            next_id: 1,
        }
    }
}

impl State {
    /// One tick over the clients running now (`running`: instance id -> client; `names`:
    /// instance id -> name). Returns the actions to carry out; a popup is only returned when
    /// no other alert is waiting, and then becomes the current alert.
    #[allow(clippy::too_many_arguments)]
    pub fn tick(
        &mut self,
        g: &GuardSettings,
        running: &HashMap<String, Running>,
        names: &HashMap<String, String>,
        private: &dyn Fn(u32) -> u64,
        report: &dyn Fn(&Tracked) -> String,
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
        for k in gone {
            if let Some(t) = self.clients.remove(&k)
                && let Some(a) = ended(&t, &report(&t))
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
            let t = self
                .clients
                .entry((r.pid, r.created))
                .or_insert_with(|| Tracked {
                    instance_id: id.clone(),
                    name: names.get(id).cloned().unwrap_or_else(|| id.clone()),
                    pid: r.pid,
                    created: r.created,
                    started_unix: crate::procs::filetime_to_unix(r.created),
                    xmx_mb: r.xmx_mb,
                    private_bytes: 0,
                    level: Level::Ok,
                    quiet_until: None,
                    popped: false,
                    last_reminder: None,
                    job: Job::open(r.pid, r.created),
                });
            t.private_bytes = private(r.pid);
            let level = client_level(g, t.private_bytes, t.xmx_mb);
            actions.extend(step_client(g, t, level, now, now_unix, pct));
        }
        if commit.is_some() {
            let biggest = self.clients.values().max_by_key(|t| t.private_bytes);
            let level = system_level(g, pct);
            actions.extend(step_system(&mut self.system, level, pct, now, biggest));
        }
        // Only one popup at a time; the others come back on later ticks.
        let mut out = Vec::new();
        for a in actions {
            match a {
                Action::Popup(mut alert) => {
                    if self.alert.is_some() {
                        continue;
                    }
                    alert.id = self.next_id;
                    self.next_id += 1;
                    self.mark_popped(&alert);
                    self.alert = Some(alert.clone());
                    out.push(Action::Popup(alert));
                }
                n => out.push(n),
            }
        }
        out
    }

    fn mark_popped(&mut self, alert: &Alert) {
        if alert.because_system {
            self.system.popped = true;
        } else if let Some(t) = self
            .clients
            .values_mut()
            .find(|t| t.instance_id == alert.instance_id)
        {
            t.popped = true;
        }
    }

    /// A new alert raised outside a tick (a restart that needs force).
    pub fn raise(&mut self, mut alert: Alert) -> Alert {
        alert.id = self.next_id;
        self.next_id += 1;
        self.alert = Some(alert.clone());
        alert
    }

    /// The popup was answered "later": quiet for `d`, then it may pop again.
    pub fn quiet(&mut self, alert: &Alert, d: Duration, now: Instant) {
        if alert.because_system {
            self.system.quiet_until = Some(now + d);
            self.system.popped = false;
        } else if let Some(t) = self
            .clients
            .values_mut()
            .find(|t| t.instance_id == alert.instance_id)
        {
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

    fn no_report(_: &Tracked) -> String {
        String::new()
    }

    fn running(pid: u32, xmx: u32) -> Running {
        Running {
            pid,
            created: 1000 + u64::from(pid),
            version: Some("1.21.11".into()),
            xmx_mb: Some(xmx),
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
        let names = HashMap::from([("test".to_string(), "Test".to_string())]);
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
        let names = HashMap::from([("x".to_string(), "X".to_string())]);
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
        let a = st.raise(Alert {
            id: 0,
            kind: "needs_force",
            instance_id: "x".into(),
            instance_name: "X".into(),
            private_bytes: 0,
            xmx_mb: None,
            system_pct: 0,
            because_system: false,
        });
        assert!(st.answer(a.id + 1).is_none());
        assert_eq!(st.answer(a.id).map(|x| x.kind), Some("needs_force"));
        assert!(st.alert.is_none());
    }
}

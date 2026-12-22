//! `snl`: drives SnLauncher from a terminal. The app does the work; this talks to it over its
//! control pipe (see `src-tauri/src/ctl.rs`) and starts it when it is closed.

mod client;
mod follow;
mod output;

use serde_json::{Value, json};
use std::process::ExitCode;

const USAGE: &str = "Uso: snl <status|instances|versions|presets|launch <instancia> [--server host:puerto]|wait <instancia> [--timeout S]|stop <instancia> [--force]|restart <instancia> [--force]|logs <instancia> [--tail N] [--follow]|preset run <preset>|preset stop <preset> [--force]|arrange <preset>|mods <instancia> [on|off <mod>|add <jar>...]|ram <instancia> <tamaño>|help [--agent]> [--json]";

/// How long `snl wait` waits by default for a client's window, in seconds.
const WAIT_DEFAULT_S: u64 = 180;
/// Longest `--timeout` taken, a week: anything above means "as long as it takes".
const WAIT_MAX_S: u64 = 7 * 24 * 3600;
/// The least a look at the app gets, so `--timeout 0` still means "is it open now?".
const WAIT_LOOK: std::time::Duration = std::time::Duration::from_secs(2);

const AGENT_GUIDE: &str = include_str!("agent-guide.md");

/// Wrong usage: exit code 2, and with `--json` still one JSON value on stdout.
fn usage_error(json_out: bool, why: &str) -> ExitCode {
    if json_out {
        println!(
            "{}",
            json!({ "ok": false, "error": format!("{why} {USAGE}") })
        );
    } else {
        eprintln!("{why}\n{USAGE}");
    }
    ExitCode::from(2)
}

/// Flags and positional words. `--tail`, `--timeout` and `--server` take the next argument
/// as their value.
struct Args {
    json: bool,
    force: bool,
    agent: bool,
    follow: bool,
    tail: Option<u64>,
    timeout: Option<u64>,
    server: Option<String>,
    words: Vec<String>,
}

fn parse(raw: &[String]) -> Result<Args, String> {
    let mut a = Args {
        json: false,
        force: false,
        agent: false,
        follow: false,
        tail: None,
        timeout: None,
        server: None,
        words: Vec::new(),
    };
    let mut it = raw.iter();
    while let Some(x) = it.next() {
        match x.as_str() {
            "--json" => a.json = true,
            "--force" => a.force = true,
            "--agent" => a.agent = true,
            "--follow" => a.follow = true,
            "--tail" => {
                let n = it.next().and_then(|v| v.parse().ok());
                a.tail = Some(n.ok_or("--tail necesita un número de líneas.")?);
            }
            "--timeout" => {
                let n = it.next().and_then(|v| v.parse().ok());
                a.timeout = Some(n.ok_or("--timeout necesita un número de segundos.")?);
            }
            "--server" => {
                let v = it.next().filter(|v| !v.starts_with("--"));
                a.server = Some(v.ok_or("--server necesita host o host:puerto.")?.clone());
            }
            f if f.starts_with("--") => return Err(format!("Opción desconocida: {f}")),
            w => a.words.push(w.to_string()),
        }
    }
    Ok(a)
}

/// `snl wait`: polls until the instance's client shows its window (the game is up), or
/// `timeout_s` passes (exit 1). Each look at the app gets only the time left: one that hangs,
/// or an app slow to start, never holds the command past its deadline.
fn wait(wanted: &str, timeout_s: u64, json_out: bool) -> ExitCode {
    let timeout_s = timeout_s.min(WAIT_MAX_S);
    let end = std::time::Instant::now() + std::time::Duration::from_secs(timeout_s);
    let wanted = wanted.trim().to_lowercase();
    let mut first = true;
    let mut last_seen = "no está abierta";
    loop {
        let left = end.saturating_duration_since(std::time::Instant::now());
        let look = if first { left.max(WAIT_LOOK) } else { left };
        first = false;
        let timed_out = |why: &str| {
            fail(
                json_out,
                &format!("Pasaron {timeout_s} s y {wanted} {why}."),
            )
        };
        let view = match client::call_within("status", Value::Null, look) {
            Some(Ok(v)) => v,
            Some(Err(e)) => return fail(json_out, &e),
            None => return timed_out(last_seen),
        };
        let empty = Vec::new();
        let list = view["instances"].as_array().unwrap_or(&empty);
        let by_id = list.iter().find(|i| i["id"] == wanted.as_str());
        let named: Vec<&Value> = list
            .iter()
            .filter(|i| {
                i["name"]
                    .as_str()
                    .is_some_and(|n| n.to_lowercase() == wanted)
            })
            .collect();
        let inst = match (by_id, named.as_slice()) {
            (Some(i), _) => i,
            (None, [i]) => *i,
            (None, []) => return fail(json_out, &format!("No existe la instancia {wanted}.")),
            (None, _) => {
                return fail(
                    json_out,
                    &format!("Hay varias instancias llamadas {wanted}: usá su id."),
                );
            }
        };
        let client = inst["clients"].as_array().and_then(|c| c.first());
        if let Some(c) = client.filter(|c| c["window"] == true) {
            let id = inst["id"].as_str().unwrap_or("");
            if json_out {
                println!(
                    "{}",
                    json!({ "instance": id, "state": "ready", "pid": c["pid"] })
                );
            } else {
                println!("{id} está abierta (pid {}).", c["pid"]);
            }
            return ExitCode::SUCCESS;
        }
        last_seen = if client.is_some() {
            "sigue sin ventana"
        } else {
            "no está abierta"
        };
        let left = end.saturating_duration_since(std::time::Instant::now());
        if left.is_zero() {
            return timed_out(last_seen);
        }
        std::thread::sleep(left.min(std::time::Duration::from_secs(1)));
    }
}

/// `4096`, `4096M`, `4G`, `4,5G` -> MB.
fn parse_size(s: &str) -> Option<u64> {
    let t = s.trim().to_lowercase().replace(',', ".");
    let (num, mult) = if let Some(n) = t.strip_suffix("gb").or_else(|| t.strip_suffix('g')) {
        (n, 1024.0)
    } else if let Some(n) = t.strip_suffix("mb").or_else(|| t.strip_suffix('m')) {
        (n, 1.0)
    } else {
        (t.as_str(), 1.0)
    };
    let v: f64 = num.trim().parse().ok()?;
    (v > 0.0).then(|| (v * mult).round() as u64)
}

fn fail(json_out: bool, why: &str) -> ExitCode {
    if json_out {
        println!("{}", json!({ "ok": false, "error": why }));
    } else {
        eprintln!("{why}");
    }
    ExitCode::FAILURE
}

fn main() -> ExitCode {
    let raw: Vec<String> = std::env::args().skip(1).collect();
    let json_wanted = raw.iter().any(|a| a == "--json");
    let args = match parse(&raw) {
        Ok(a) => a,
        Err(e) => return usage_error(json_wanted, &e),
    };
    let (json_out, force, agent) = (args.json, args.force, args.agent);
    let words: Vec<&str> = args.words.iter().map(String::as_str).collect();
    // Only launch takes a server: anywhere else it would be silently ignored.
    if args.server.is_some() && words.first() != Some(&"launch") {
        return usage_error(json_out, "--server solo va con launch.");
    }

    let (method, params) = match words.as_slice() {
        ["help"] | [] => {
            let text = if agent { AGENT_GUIDE } else { USAGE };
            if json_out {
                println!("{}", json!({ "help": text }));
            } else {
                println!("{text}");
            }
            return ExitCode::SUCCESS;
        }
        ["status"] | ["instances"] | ["versions"] | ["presets"] => ("status", Value::Null),
        ["launch", inst] => ("launch", json!({ "instance": inst, "server": args.server })),
        ["wait", inst] => {
            return wait(inst, args.timeout.unwrap_or(WAIT_DEFAULT_S), json_out);
        }
        ["preset", "run", p] => ("preset_run", json!({ "preset": p })),
        ["preset", "stop", p] => ("preset_stop", json!({ "preset": p, "force": force })),
        ["arrange", p] => ("arrange", json!({ "preset": p })),
        ["mods", inst] => ("mods", json!({ "instance": inst })),
        ["mods", inst, "on" | "off", m] => (
            "mod_set",
            json!({ "instance": inst, "mod": m, "on": words[2] == "on" }),
        ),
        ["mods", inst, "add", files @ ..] if !files.is_empty() => {
            let cwd = std::env::current_dir().unwrap_or_default();
            let abs: Vec<String> = files
                .iter()
                .map(|f| cwd.join(f).to_string_lossy().into_owned())
                .collect();
            ("mods_add", json!({ "instance": inst, "files": abs }))
        }
        ["ram", inst, size] => match parse_size(size) {
            Some(mb) => ("ram", json!({ "instance": inst, "ram_mb": mb })),
            None => {
                return usage_error(json_out, "La RAM va en MB o GB: 4096, 4G o 4,5G.");
            }
        },
        ["stop", inst] => ("stop", json!({ "instance": inst, "force": force })),
        ["restart", inst] => ("restart", json!({ "instance": inst, "force": force })),
        ["logs", inst] => (
            "logs",
            json!({ "instance": inst, "tail": args.tail.unwrap_or(50) }),
        ),
        _ => return usage_error(json_out, "Comando incompleto o desconocido."),
    };

    let show_progress = method == "launch" || method == "restart";
    if method == "preset_run" && !json_out {
        eprintln!("Abriendo los clientes del preset...");
    }
    let result = client::call(method, params, |ev| {
        if show_progress {
            output::progress(ev);
        }
    });
    let result = match result {
        Ok(v) => v,
        Err(e) => {
            if json_out {
                println!("{}", json!({ "ok": false, "error": e }));
            } else {
                eprintln!("{e}");
            }
            return ExitCode::FAILURE;
        }
    };
    if json_out {
        let shown = match words[0] {
            "instances" => result["instances"].clone(),
            "versions" => result["versions"].clone(),
            "presets" => result["presets"].clone(),
            _ => result.clone(),
        };
        println!("{shown}");
    } else {
        match words[0] {
            "status" => output::status(&result),
            "instances" => output::instances(&result),
            "versions" => output::versions(&result),
            "launch" | "restart" => output::launched(&result),
            "stop" => output::stopped(&result),
            "logs" => output::log_lines(&result),
            "presets" => output::presets(&result),
            "preset" if method == "preset_run" => output::preset_run(&result),
            "preset" => output::preset_stopped(&result),
            "arrange" => output::arranged(&result),
            "mods" if method == "mods" => output::mods(&result),
            "mods" if method == "mod_set" => println!(
                "{} {}: se aplica la próxima vez que abras la instancia.",
                if result["enabled"] == true {
                    "Prendido"
                } else {
                    "Apagado"
                },
                result["file"].as_str().unwrap_or(""),
            ),
            "mods" => println!(
                "Agregados: {}. Se cargan la próxima vez que abras la instancia.",
                result["added"]
                    .as_array()
                    .map(|a| a
                        .iter()
                        .filter_map(|x| x.as_str())
                        .collect::<Vec<_>>()
                        .join(", "))
                    .unwrap_or_default()
            ),
            "ram" => println!(
                "{} queda con {} (se aplica la próxima vez que la abras).",
                result["instance"].as_str().unwrap_or(""),
                output::gb_from_mb(result["ram_mb"].as_u64().unwrap_or(0))
            ),
            _ => {}
        }
    }
    if method == "preset_run"
        && result["slots"]
            .as_array()
            .is_some_and(|s| s.iter().any(|x| x["outcome"] == "error"))
    {
        return ExitCode::FAILURE;
    }
    if method == "preset_stop"
        && result["clients"]
            .as_array()
            .is_some_and(|c| c.iter().any(|x| !x["error"].is_null()))
    {
        return ExitCode::FAILURE;
    }
    if method == "preset_stop"
        && result["clients"].as_array().is_some_and(|c| {
            c.iter()
                .any(|x| x["outcome"] == "no_window" || x["outcome"] == "refused")
        })
    {
        return ExitCode::from(3);
    }
    if words[0] == "logs" && args.follow {
        let Some(path) = result["path"].as_str() else {
            return ExitCode::FAILURE;
        };
        let log = follow::Follower::new(
            path.into(),
            result["end"].as_u64().unwrap_or(0),
            result["file_id"].as_str().map(str::to_string),
        );
        return output::follow(log, json_out);
    }
    let needs_force = result["outcome"] == "no_window"
        || result["outcome"] == "refused"
        || result["outcome"] == "needs_force";
    if needs_force {
        return ExitCode::from(3);
    }
    ExitCode::SUCCESS
}

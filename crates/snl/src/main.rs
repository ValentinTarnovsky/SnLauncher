//! `snl`: drives SnLauncher from a terminal. The app does the work; this talks to it over its
//! control pipe (see `src-tauri/src/ctl.rs`) and starts it when it is closed.

mod client;
mod output;

use serde_json::{Value, json};
use std::process::ExitCode;

const USAGE: &str = "Uso: snl <status|instances|versions|launch <instancia>|stop <instancia> [--force]|restart <instancia> [--force]|logs <instancia> [--tail N] [--follow]|help [--agent]> [--json]";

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

/// Flags and positional words. `--tail` takes the next argument as its value.
struct Args {
    json: bool,
    force: bool,
    agent: bool,
    follow: bool,
    tail: Option<u64>,
    words: Vec<String>,
}

fn parse(raw: &[String]) -> Result<Args, String> {
    let mut a = Args {
        json: false,
        force: false,
        agent: false,
        follow: false,
        tail: None,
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
            f if f.starts_with("--") => return Err(format!("Opción desconocida: {f}")),
            w => a.words.push(w.to_string()),
        }
    }
    Ok(a)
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
        ["status"] | ["instances"] | ["versions"] => ("status", Value::Null),
        ["launch", inst] => ("launch", json!({ "instance": inst })),
        ["stop", inst] => ("stop", json!({ "instance": inst, "force": force })),
        ["restart", inst] => ("restart", json!({ "instance": inst, "force": force })),
        ["logs", inst] => (
            "logs",
            json!({ "instance": inst, "tail": args.tail.unwrap_or(50) }),
        ),
        _ => return usage_error(json_out, "Comando incompleto o desconocido."),
    };

    let show_progress = method == "launch" || method == "restart";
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
            _ => {}
        }
    }
    if words[0] == "logs" && args.follow {
        let Some(path) = result["path"].as_str() else {
            return ExitCode::FAILURE;
        };
        let from = result["end"].as_u64().unwrap_or(0);
        return output::follow(std::path::Path::new(path), from, json_out);
    }
    let needs_force = result["outcome"] == "no_window"
        || result["outcome"] == "refused"
        || result["outcome"] == "needs_force";
    if needs_force {
        return ExitCode::from(3);
    }
    ExitCode::SUCCESS
}

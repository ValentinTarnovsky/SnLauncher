//! `snl`: drives SnLauncher from a terminal. The app does the work; this talks to it over its
//! control pipe (see `src-tauri/src/ctl.rs`) and starts it when it is closed.

mod client;
mod output;

use serde_json::{Value, json};
use std::process::ExitCode;

const USAGE: &str = "Uso: snl <status|instances|versions|launch <instancia>|stop <instancia> [--force]|help [--agent]> [--json]";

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

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let json_out = args.iter().any(|a| a == "--json");
    let force = args.iter().any(|a| a == "--force");
    let agent = args.iter().any(|a| a == "--agent");
    let words: Vec<&str> = args
        .iter()
        .map(String::as_str)
        .filter(|a| !a.starts_with("--"))
        .collect();
    if let Some(unknown) = args
        .iter()
        .find(|a| a.starts_with("--") && !["--json", "--force", "--agent"].contains(&a.as_str()))
    {
        return usage_error(json_out, &format!("Opción desconocida: {unknown}"));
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
        ["status"] | ["instances"] | ["versions"] => ("status", Value::Null),
        ["launch", inst] => ("launch", json!({ "instance": inst })),
        ["stop", inst] => ("stop", json!({ "instance": inst, "force": force })),
        _ => return usage_error(json_out, "Comando incompleto o desconocido."),
    };

    let show_progress = method == "launch";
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
            "launch" => output::launched(&result),
            "stop" => output::stopped(&result),
            _ => {}
        }
    }
    if words[0] == "stop" && (result["outcome"] == "no_window" || result["outcome"] == "refused") {
        return ExitCode::from(3);
    }
    ExitCode::SUCCESS
}

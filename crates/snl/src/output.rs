//! Human-readable output (Spanish, like the app). `--json` skips all of this.

use serde_json::Value;
use std::cell::RefCell;

fn s(v: &Value) -> &str {
    v.as_str().unwrap_or("")
}

fn n(v: &Value) -> u64 {
    v.as_u64().unwrap_or(0)
}

/// 4096 -> "4 GB", 4608 -> "4,5 GB".
pub fn gb_from_mb(mb: u64) -> String {
    one_decimal(mb as f64 / 1024.0)
}

/// Bytes -> "3,7 GB".
pub fn gb_from_bytes(b: u64) -> String {
    one_decimal(((b as f64 / 1024f64.powi(3)) * 10.0).floor() / 10.0)
}

fn one_decimal(x: f64) -> String {
    let t = format!("{:.1}", (x * 10.0).round() / 10.0);
    let t = t.strip_suffix(".0").unwrap_or(&t).replace('.', ",");
    format!("{t} GB")
}

pub fn uptime(secs: u64) -> String {
    let min = secs / 60;
    match min {
        0 => "menos de 1 min".into(),
        1..=59 => format!("{min} min"),
        _ if min < 24 * 60 => match min % 60 {
            0 => format!("{} h", min / 60),
            m => format!("{} h {m} min", min / 60),
        },
        _ => match (min / 60) % 24 {
            0 => format!("{} d", min / 1440),
            h => format!("{} d {h} h", min / 1440),
        },
    }
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn table(rows: &[Vec<String>]) {
    let cols = rows.iter().map(Vec::len).max().unwrap_or(0);
    let widths: Vec<usize> = (0..cols)
        .map(|c| {
            rows.iter()
                .filter_map(|r| r.get(c))
                .map(|x| x.chars().count())
                .max()
                .unwrap_or(0)
        })
        .collect();
    for r in rows {
        let line: Vec<String> = r
            .iter()
            .enumerate()
            .map(|(i, x)| {
                if i + 1 == r.len() {
                    x.clone()
                } else {
                    format!("{x}{}", " ".repeat(widths[i] - x.chars().count()))
                }
            })
            .collect();
        println!("{}", line.join("   ").trim_end());
    }
}

/// A client without a window is starting during its first minute and a half; later it is
/// stuck (the app's card says the same).
fn client_state(window: bool, up_secs: u64) -> &'static str {
    match (window, up_secs) {
        (true, _) => "abierta",
        (false, 0..90) => "arrancando",
        (false, _) => "abierta sin ventana",
    }
}

fn level_label(level: &str) -> &'static str {
    match level {
        "warn" => "alta",
        "critical" => "crítica",
        _ => "normal",
    }
}

pub fn status(v: &Value) {
    let m = &v["memory"];
    let (used, limit) = (n(&m["commit_bytes"]), n(&m["commit_limit_bytes"]));
    if let Some(pct) = (used * 100).checked_div(limit) {
        println!(
            "Memoria de la PC: {}% ({} de {}), {}",
            pct,
            gb_from_bytes(used),
            gb_from_bytes(limit),
            level_label(s(&m["level"]))
        );
    }
    let lunar = &v["lunar"];
    if lunar["found"] == true {
        let official = if lunar["official_launcher_open"] == true {
            "abierto"
        } else {
            "cerrado"
        };
        println!("Lunar Client: encontrado · launcher oficial {official}");
    } else {
        println!("Lunar Client: no encontrado");
    }
    println!();
    instances(v);
    let empty = Vec::new();
    let official = v["official"].as_array().unwrap_or(&empty);
    if !official.is_empty() {
        println!();
        println!(
            "Abiertos desde el launcher oficial de Lunar (solo se pueden cerrar desde la ventana):"
        );
        for c in official {
            let up = now().saturating_sub(n(&c["started_at"]));
            let level = s(&c["level"]);
            let ram = match level {
                "warn" | "critical" => format!(
                    "{} (RAM {})",
                    gb_from_bytes(n(&c["private_bytes"])),
                    level_label(level)
                ),
                _ => gb_from_bytes(n(&c["private_bytes"])),
            };
            println!(
                "  {} · {} · {} · pid {}",
                s(&c["version"]),
                ram,
                uptime(up),
                n(&c["pid"])
            );
        }
    }
}

pub fn instances(v: &Value) {
    let mut rows = vec![vec![
        "ID".to_string(),
        "NOMBRE".into(),
        "VERSIÓN".into(),
        "RAM".into(),
        "ESTADO".into(),
    ]];
    let empty = Vec::new();
    let list = v["instances"].as_array().unwrap_or(&empty);
    for i in list {
        let state = match i["clients"].as_array().and_then(|c| c.first()) {
            Some(c) => {
                let up = now().saturating_sub(n(&c["started_at"]));
                let level = s(&c["level"]);
                let ram = match level {
                    "warn" | "critical" => format!(
                        "{} (RAM {})",
                        gb_from_bytes(n(&c["private_bytes"])),
                        level_label(level)
                    ),
                    _ => gb_from_bytes(n(&c["private_bytes"])),
                };
                format!(
                    "{} · {} · {} · pid {}",
                    client_state(c["window"] == true, up),
                    ram,
                    uptime(up),
                    n(&c["pid"]),
                )
            }
            None => "cerrada".into(),
        };
        let mut name = s(&i["name"]).to_string();
        if let Some(p) = i["preset"].as_str() {
            name.push_str(&format!(" (preset {p})"));
        } else if i["isolated"] == true {
            name.push_str(" (carpeta propia)");
        }
        rows.push(vec![
            s(&i["id"]).into(),
            name,
            // A running client shows the version it runs (an edit applies on the next launch).
            i["clients"]
                .as_array()
                .and_then(|c| c.first())
                .and_then(|c| c["version"].as_str())
                .unwrap_or_else(|| s(&i["version"]))
                .into(),
            gb_from_mb(n(&i["ram_mb"])),
            state,
        ]);
    }
    if list.is_empty() {
        println!("No hay instancias. Creá una en la ventana de SnLauncher.");
    } else {
        table(&rows);
    }
}

/// `2 × 1.21.11 + 1 × 1.8.9`, in slot order.
pub fn slots_summary(slots: &[Value]) -> String {
    let mut groups: Vec<(String, usize)> = Vec::new();
    for x in slots {
        let v = s(&x["version"]).to_string();
        match groups.iter_mut().find(|(g, _)| *g == v) {
            Some((_, n)) => *n += 1,
            None => groups.push((v, 1)),
        }
    }
    groups
        .iter()
        .map(|(v, n)| format!("{n} \u{d7} {v}"))
        .collect::<Vec<_>>()
        .join(" + ")
}

pub fn presets(v: &Value) {
    let empty = Vec::new();
    let list = v["presets"].as_array().unwrap_or(&empty);
    if list.is_empty() {
        println!("No hay presets. Creá uno en la ventana de SnLauncher (Multi-apertura).");
        return;
    }
    let instances = v["instances"].as_array().unwrap_or(&empty);
    let mut rows = vec![vec![
        "ID".to_string(),
        "NOMBRE".into(),
        "CLIENTES".into(),
        "SERVER".into(),
        "ABIERTOS".into(),
    ]];
    for p in list {
        let ids = p["instance_ids"].as_array().unwrap_or(&empty);
        // Also a client of a slot removed while it was open: stopping the preset reaches it.
        let open = instances
            .iter()
            .filter(|i| {
                i["preset"] == p["id"] && i["clients"].as_array().is_some_and(|c| !c.is_empty())
            })
            .count();
        rows.push(vec![
            s(&p["id"]).into(),
            s(&p["name"]).into(),
            slots_summary(p["slots"].as_array().unwrap_or(&empty)),
            p["server"].as_str().unwrap_or("-").into(),
            format!("{open} de {}", ids.len()),
        ]);
    }
    table(&rows);
}

pub fn preset_run(v: &Value) {
    let empty = Vec::new();
    for x in v["slots"].as_array().unwrap_or(&empty) {
        let id = s(&x["instance_id"]);
        match s(&x["outcome"]) {
            "started" => println!(
                "{id}: abierta (pid {}) con la cuenta {}.",
                n(&x["pid"]),
                s(&x["account"])
            ),
            "running" => println!("{id}: ya estaba abierta (pid {}).", n(&x["pid"])),
            _ => println!("{id}: no se pudo abrir: {}", s(&x["error"]["message"])),
        }
    }
    println!(
        "Las ventanas se acomodan en grilla a medida que aparecen. Para esperar una: snl wait <instancia>"
    );
}

pub fn preset_stopped(v: &Value) {
    let empty = Vec::new();
    let list = v["clients"].as_array().unwrap_or(&empty);
    if list.is_empty() {
        println!("El preset no tiene clientes.");
    }
    for x in list {
        let id = s(&x["instance"]);
        if let Some(e) = x["error"].as_str() {
            println!("{id}: {e}");
            continue;
        }
        match s(&x["outcome"]) {
            "closing" => println!("{id}: le pedí que se cierre."),
            "killed" => println!("{id}: cerrada a la fuerza."),
            "not_running" => println!("{id}: no estaba abierta."),
            _ => println!(
                "{id}: no se pudo pedir que se cierre (sin ventana o Windows no dejó). Para cerrarlas igual: --force"
            ),
        }
    }
}

pub fn arranged(v: &Value) {
    match n(&v["placed"]) {
        0 => println!(
            "No hay ventanas abiertas del preset {} para acomodar.",
            s(&v["preset"])
        ),
        k => println!("Acomodé {k} ventana(s) del preset {}.", s(&v["preset"])),
    }
}

pub fn mods(v: &Value) {
    let empty = Vec::new();
    let list = v["mods"].as_array().unwrap_or(&empty);
    if v["shared"] == true {
        println!(
            "Mods de Lunar para {} (compartidos con el launcher oficial):",
            s(&v["version"])
        );
    }
    if list.is_empty() {
        println!("No hay mods. Agregá con: snl mods <instancia> add <archivo.jar>");
        return;
    }
    let mut rows = vec![vec![
        "".to_string(),
        "MOD".into(),
        "VERSIÓN".into(),
        "ARCHIVO".into(),
    ]];
    let mut notes = Vec::new();
    for m in list {
        let name = m["name"]
            .as_str()
            .unwrap_or_else(|| s(&m["file"]))
            .to_string();
        rows.push(vec![
            if m["enabled"] == true { "on" } else { "off" }.into(),
            name.clone(),
            m["version"].as_str().unwrap_or("-").into(),
            s(&m["file"]).into(),
        ]);
        for w in m["warnings"].as_array().unwrap_or(&empty) {
            notes.push(format!("  {name}: {}", s(w)));
        }
    }
    table(&rows);
    if !notes.is_empty() {
        println!();
        println!("Avisos:");
        for n in notes {
            println!("{n}");
        }
    }
}

pub fn versions(v: &Value) {
    let empty = Vec::new();
    let rows: Vec<Vec<String>> = v["versions"]
        .as_array()
        .unwrap_or(&empty)
        .iter()
        .map(|x| {
            let loader = if x["loader"] == "fabric" {
                "Fabric"
            } else {
                "OptiFine"
            };
            vec![s(&x["id"]).to_string(), loader.into()]
        })
        .collect();
    table(&rows);
}

thread_local! {
    static LAST_STAGE: RefCell<String> = const { RefCell::new(String::new()) };
}

/// One stderr line per stage, so a log or an agent reads it fine.
pub fn progress(ev: &Value) {
    let stage = s(&ev["stage"]).to_string();
    LAST_STAGE.with(|last| {
        if *last.borrow() != stage {
            eprintln!("{stage}...");
            *last.borrow_mut() = stage;
        }
    });
}

pub fn launched(v: &Value) {
    let inst = s(&v["instance"]);
    if v["outcome"] == "needs_force" {
        println!(
            "{inst} no se cerró solo (no respondió a tiempo o no tiene ventana). Para reiniciarla igual: snl restart {inst} --force"
        );
        return;
    }
    println!(
        "Abierta {inst} (pid {}) con la cuenta {}.",
        n(&v["pid"]),
        s(&v["account"])
    );
}

pub fn log_lines(v: &Value) {
    if let Some(lines) = v["lines"].as_array() {
        for l in lines {
            println!("{}", s(l));
        }
    }
}

/// Prints what is appended to `path` from byte `from` on until interrupted (Ctrl+C), like
/// `tail -f`. Tokens are hidden the same way the app hides them.
pub fn follow(path: &std::path::Path, from: u64, json: bool) -> std::process::ExitCode {
    use std::io::{Read, Seek, SeekFrom};
    let mut pos = from;
    let mut pending = String::new();
    loop {
        std::thread::sleep(std::time::Duration::from_millis(500));
        let Ok(mut f) = std::fs::File::open(path) else {
            continue;
        };
        let len = f.metadata().map(|m| m.len()).unwrap_or(0);
        if len < pos {
            pos = 0; // a new client started and rewrote the file
        }
        if len == pos || f.seek(SeekFrom::Start(pos)).is_err() {
            continue;
        }
        let mut buf = Vec::new();
        if f.read_to_end(&mut buf).is_err() {
            continue;
        }
        pos += buf.len() as u64;
        pending.push_str(&String::from_utf8_lossy(&buf));
        while let Some(i) = pending.find('\n') {
            let line: String = pending.drain(..=i).collect();
            let line = snl_protocol::redact(line.trim_end_matches(['\r', '\n']));
            if json {
                println!("{}", serde_json::json!({ "line": line }));
            } else {
                println!("{line}");
            }
        }
    }
}

/// `v.instance` is the resolved id, safe to paste into the suggested command.
pub fn stopped(v: &Value) {
    let inst = s(&v["instance"]);
    match s(&v["outcome"]) {
        "closing" => println!("Le pedí a {inst} que se cierre; Minecraft guarda y se cierra solo."),
        "no_window" => println!(
            "{inst} no tiene ventana (trabada al cerrar o todavía arrancando). Para cerrarla igual: snl stop {inst} --force"
        ),
        "refused" => println!(
            "Windows no dejó pedirle a {inst} que se cierre. Para cerrarla igual: snl stop {inst} --force"
        ),
        "killed" => println!("{inst} se cerró a la fuerza."),
        _ => println!("{inst} no está abierta."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_and_times_read_like_the_app() {
        assert_eq!(gb_from_mb(4096), "4 GB");
        assert_eq!(gb_from_mb(4608), "4,5 GB");
        assert_eq!(
            gb_from_bytes(3 * 1024u64.pow(3) + 800 * 1024u64.pow(2)),
            "3,7 GB"
        );
        assert_eq!(uptime(30), "menos de 1 min");
        assert_eq!(uptime(12 * 60), "12 min");
        assert_eq!(uptime(3 * 3600 + 300), "3 h 5 min");
        assert_eq!(uptime(2 * 86400 + 4 * 3600), "2 d 4 h");
        assert_eq!(client_state(true, 5), "abierta");
        assert_eq!(client_state(false, 5), "arrancando");
        assert_eq!(client_state(false, 300), "abierta sin ventana");
    }
}

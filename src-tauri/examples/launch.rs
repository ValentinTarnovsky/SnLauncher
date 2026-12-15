//! Developer check: starts one client with the real Lunar install, without the UI.
//!
//! cargo run -p snlauncher --example launch -- <version> [--ram MB] [--isolated ID] [--account NAME] [--show-command]
//!
//! cargo run -p snlauncher --example launch -- remove <ID>
//!
//! Uses `%APPDATA%\SnLauncher-dev` so it never touches the app's own data.

use snlauncher_lib::lunar::install::LunarInstall;
use snlauncher_lib::runner::{self, Ctx, Request};

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let version = args.first().cloned().unwrap_or_else(|| "1.21.11".into());
    let opt = |k: &str| {
        args.iter()
            .position(|a| a == k)
            .and_then(|i| args.get(i + 1))
            .cloned()
    };
    let ram: u32 = opt("--ram").and_then(|v| v.parse().ok()).unwrap_or(2048);
    let isolated = opt("--isolated");
    let account = opt("--account");

    let install = LunarInstall::detect().expect("Lunar not found");
    let app_dir =
        std::path::PathBuf::from(std::env::var_os("APPDATA").unwrap()).join("SnLauncher-dev");
    let ctx = Ctx::new(install, app_dir).unwrap();
    if version == "remove" {
        // `launch -- remove <ID>`: deletes an isolated instance folder, junctions as links.
        let id = args.get(1).expect("instance id");
        if let Err(e) = runner::remove_instance(&ctx.app_dir, id) {
            eprintln!("error: {e}");
            std::process::exit(1);
        }
        println!("removed {id}");
        return;
    }
    let id = isolated.clone().unwrap_or_else(|| "dev-main".into());
    // Server to join on start, for trying Quick Play: SNL_SERVER=127.0.0.1:25599.
    let server = std::env::var("SNL_SERVER").ok();
    let req = Request {
        instance_id: &id,
        version: &version,
        ram_mb: ram,
        isolated: isolated.is_some(),
        account: account.as_deref(),
        width: 960,
        height: 540,
        on_progress: std::sync::Arc::new(|p| eprintln!("  {} {}/{}", p.stage, p.done, p.total)),
        config: None,
        memory_cap_mb: None,
        server: server.as_deref(),
    };
    match runner::launch(&ctx, &req).await {
        Ok(s) => {
            println!(
                "pid {} as {} (log {})",
                s.pid,
                s.account,
                s.stdout_log.display()
            );
            if args.iter().any(|a| a == "--show-command") {
                println!("{}", s.command);
            }
        }
        Err(e) => {
            eprintln!("error: {e}");
            std::process::exit(1);
        }
    }
}

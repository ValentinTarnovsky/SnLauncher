//! Builds the command line for one client and starts it.
//!
//! Mirrors what the official launcher runs (docs/lunar-launch.md), minus Overwolf, ads,
//! telemetry ids and the `--ipcPort`: without it the game talks to the official launcher on
//! its default port when that is open, which is how expired Microsoft sessions get refreshed.

use crate::error::Result;
use crate::lunar::accounts::Session;
use crate::lunar::api::{ArtifactKind, LAUNCHER_VERSION, LaunchMeta};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// JVM property that marks a client as started by SnLauncher (and by which instance).
pub const INSTANCE_PROPERTY: &str = "snlauncher.instance";

/// Says which Fabric loader to start with; only Fabric clients carry it.
pub const FABRIC_PROPERTY: &str = "-Dichor.fabricLoaderVersion=";

pub use snl_protocol::PREV_LOG;

/// Everything needed to build the command line, already resolved and checked.
pub struct Inputs<'a> {
    pub java: &'a Path,
    pub meta: &'a LaunchMeta,
    pub version: &'a str,
    pub instance_id: &'a str,
    /// Command-line marker that ties the process to its instance and app folder
    /// (`procs::marker`).
    pub marker: &'a str,
    pub ram_mb: u32,
    pub session: &'a Session,
    pub installation_id: &'a str,
    pub data_dir: &'a Path,
    pub game_dir: &'a Path,
    /// Working directory: Lunar's `offline/multiver`, where the mods keep their configs.
    pub multiver: &'a Path,
    /// This build's folder of game files (`store::build_dir`): class path and `--classpathDir`.
    pub classpath_dir: &'a Path,
    pub natives_dir: &'a Path,
    pub ui_dir: &'a Path,
    pub assets_dir: &'a Path,
    pub textures_dir: &'a Path,
    pub asset_index: &'a str,
    /// `Some` for Fabric versions.
    pub fabric: Option<FabricInputs<'a>>,
    pub log_config: &'a Path,
    pub ichor_log: &'a Path,
    /// Folder for the JVM's crash reports (`hs_err_pid<pid>.log`), which also say when the
    /// memory cap ended a client.
    pub crash_dir: &'a Path,
    pub width: u32,
    pub height: u32,
    /// `Some(port)`: the game talks to that IPC port instead of the official launcher's.
    /// SnLauncher passes a dead port to keep the official launcher out of instances that use
    /// an account other than Lunar's active one (see docs/lunar-launch.md, Accounts).
    pub ipc_port: Option<u16>,
    /// `host` or `host:port` to join as soon as the game is up.
    pub server: Option<&'a str>,
}

pub struct FabricInputs<'a> {
    pub loader_version: &'a str,
    pub mods_dir: &'a Path,
}

/// A ready command: program, arguments and working directory.
pub struct Plan {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub cwd: PathBuf,
}

impl Plan {
    /// The command as one line for logs and the UI, with the access token hidden.
    pub fn display(&self, token: &str) -> String {
        let mut out = self.program.display().to_string();
        for a in &self.args {
            out.push(' ');
            out.push_str(if !token.is_empty() && a == token {
                "<redacted>"
            } else {
                a
            });
        }
        out
    }
}

fn p(path: &Path) -> String {
    path.display().to_string()
}

pub fn build(i: &Inputs) -> Plan {
    let class_path: Vec<&str> = i
        .meta
        .artifacts(ArtifactKind::ClassPath)
        .map(|a| a.name.as_str())
        .collect();
    let external: Vec<&str> = i
        .meta
        .artifacts(ArtifactKind::ExternalFile)
        .map(|a| a.name.as_str())
        .collect();

    let mut args: Vec<String> = i.meta.jre.extra_arguments.clone();
    args.push(format!("-Xmx{}m", i.ram_mb));
    args.push(format!("-D{INSTANCE_PROPERTY}={}", i.marker));
    args.push(format!("-Dlunar.dataDir={}", p(i.data_dir)));
    if let Some(f) = &i.fabric {
        args.push(format!("-Dichor.fabric.localModPath={}", p(f.mods_dir)));
        args.push(format!("{FABRIC_PROPERTY}{}", f.loader_version));
    }
    args.push(format!("-Djava.library.path={}", p(i.natives_dir)));
    args.push(format!("-Dlog4j.configurationFile={}", p(i.log_config)));
    args.push(format!("-Dichor.logsFile={}", p(i.ichor_log)));
    args.push("-Dichor.usingIsolatedProfiles=true".into());
    args.push("-XX:-CreateCoredumpOnCrash".into());
    args.push(format!(
        "-XX:ErrorFile={}",
        i.crash_dir.join("hs_err_pid%p.log").display()
    ));
    args.push("-cp".into());
    args.push(
        class_path
            .iter()
            .map(|n| p(&i.classpath_dir.join(n)))
            .collect::<Vec<_>>()
            .join(";"),
    );
    args.push(i.meta.launch_type_data.main_class.clone());

    let game: [(&str, String); 22] = [
        ("--version", i.version.to_string()),
        ("--launcherVersion", LAUNCHER_VERSION.to_string()),
        (
            "--launcherFeatureFlags",
            r#"{"enabled":[],"disabled":[]}"#.to_string(),
        ),
        ("--installationId", i.installation_id.to_string()),
        ("--launchId", uuid::Uuid::new_v4().to_string()),
        ("--username", i.session.name.clone()),
        ("--uuid", i.session.uuid.clone()),
        ("--xuid", i.session.xuid.clone()),
        ("--accessToken", i.session.access_token.clone()),
        ("--userProperties", "{}".to_string()),
        ("--assetIndex", i.asset_index.to_string()),
        ("--gameDir", p(i.game_dir)),
        ("--assetsDir", p(i.assets_dir)),
        ("--texturesDir", p(i.textures_dir)),
        ("--uiDir", p(i.ui_dir)),
        ("--webosrDir", p(i.natives_dir)),
        ("--workingDirectory", ".".to_string()),
        ("--classpathDir", p(i.classpath_dir)),
        ("--width", i.width.to_string()),
        ("--height", i.height.to_string()),
        ("--ichorClassPath", class_path.join(",")),
        ("--ichorExternalFiles", external.join(",")),
    ];
    for (k, v) in game {
        args.push(k.to_string());
        args.push(v);
    }
    if let Some(port) = i.ipc_port {
        args.push("--ipcPort".into());
        args.push(port.to_string());
    }
    if let Some(server) = i.server {
        args.extend(server_args(server));
    }
    Plan {
        program: i.java.to_path_buf(),
        args,
        cwd: i.multiver.to_path_buf(),
    }
}

/// Joining a server on start, the way Lunar's own launcher does it for every version: one
/// `--server <address>` that Lunar's game reads (it ignores vanilla's `--quickPlayMultiplayer`
/// and `--port`). The default port is left out, as players write the address.
pub fn server_args(server: &str) -> Vec<String> {
    let address = match server.rsplit_once(':') {
        Some((host, "25565")) => host,
        _ => server,
    };
    vec!["--server".into(), address.to_string()]
}

/// log4j2 config that writes `latest.log` into `logs_dir`. Each instance gets its own file so
/// two clients never fight over the same log.
pub fn log4j_config(logs_dir: &Path) -> String {
    let dir = p(logs_dir)
        .replace('&', "&amp;")
        .replace('"', "&quot;")
        .replace('<', "&lt;");
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<Configuration status="WARN">
    <Appenders>
        <Console name="SysOut" target="SYSTEM_OUT">
            <PatternLayout pattern="[%d{{HH:mm:ss}}] [%t/%level]: %msg{{nolookups}}%n"/>
        </Console>
        <RollingRandomAccessFile name="File" fileName="{dir}\latest.log" filePattern="{dir}\%d{{yyyy-MM-dd}}-%i.log.gz">
            <PatternLayout pattern="[%d{{HH:mm:ss}}] [%t/%level]: %msg{{nolookups}}%n"/>
            <Policies>
                <TimeBasedTriggeringPolicy/>
                <OnStartupTriggeringPolicy/>
            </Policies>
        </RollingRandomAccessFile>
    </Appenders>
    <Loggers>
        <Root level="info">
            <filters>
                <MarkerFilter marker="NETWORK_PACKETS" onMatch="DENY" onMismatch="NEUTRAL"/>
            </filters>
            <AppenderRef ref="SysOut"/>
            <AppenderRef ref="File"/>
        </Root>
    </Loggers>
</Configuration>
"#
    )
}

/// Starts the client detached from SnLauncher, so closing SnLauncher never closes Minecraft.
/// Output goes to `stdout_log`. Returns the child, whose handle keeps the PID from being reused
/// until SnLauncher has recorded it.
pub fn spawn(plan: &Plan, stdout_log: &Path) -> Result<std::process::Child> {
    const DETACHED_PROCESS: u32 = 0x0000_0008;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    if let Some(dir) = stdout_log.parent() {
        std::fs::create_dir_all(dir)?;
    }
    // Out of whatever job started SnLauncher (an agent's terminal, an IDE) when allowed, so
    // closing that terminal never takes the game with it.
    const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
    const ACCESS_DENIED: i32 = 5;
    // The previous output stays one more round (it may say why that client crashed), and this
    // one is a new file, which is how `snl logs --follow` notices the new client. When a program
    // holds either one, this client writes after the last one: nothing is lost.
    let log = match std::fs::rename(stdout_log, stdout_log.with_file_name(PREV_LOG)) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            std::fs::File::options().append(true).open(stdout_log)?
        }
        _ => std::fs::File::create(stdout_log)?,
    };
    let start = |flags: u32| -> std::io::Result<std::process::Child> {
        Command::new(&plan.program)
            .args(&plan.args)
            .current_dir(&plan.cwd)
            .stdin(Stdio::null())
            .stdout(log.try_clone()?)
            .stderr(log.try_clone()?)
            .creation_flags(flags)
            .spawn()
    };
    let flags = DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP;
    let child = match start(flags | CREATE_BREAKAWAY_FROM_JOB) {
        Err(e) if e.raw_os_error() == Some(ACCESS_DENIED) => start(flags)?,
        other => other?,
    };
    Ok(child)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lunar::api;

    fn session() -> Session {
        Session {
            local_id: "id1".into(),
            name: "Alpha".into(),
            uuid: "uuid-a".into(),
            xuid: "1111".into(),
            access_token: "SECRET-TOKEN".into(),
            expires_at: "2030-01-01T00:00:00.000Z".into(),
        }
    }

    fn plan(fabric: bool) -> Plan {
        let meta = api::parse(api::tests::SAMPLE).unwrap();
        let s = session();
        let root = Path::new(r"C:\L");
        let mods = root.join("mods");
        build(&Inputs {
            java: &root.join("java.exe"),
            meta: &meta,
            version: "1.21.11",
            instance_id: "test-1",
            marker: "test-1@0123abcd",
            ram_mb: 2048,
            session: &s,
            installation_id: "inst-id",
            data_dir: &root.join("data"),
            game_dir: &root.join("game"),
            multiver: &root.join("mv"),
            classpath_dir: &root.join("build"),
            natives_dir: &root.join("natives"),
            ui_dir: &root.join("ui"),
            assets_dir: &root.join("assets"),
            textures_dir: &root.join("textures"),
            asset_index: "29",
            fabric: fabric.then(|| FabricInputs {
                loader_version: "0.20.1",
                mods_dir: &mods,
            }),
            log_config: &root.join("log4j2.xml"),
            ichor_log: &root.join("ichor.log"),
            crash_dir: &root.join("logs"),
            width: 960,
            height: 540,
            ipc_port: None,
            server: None,
        })
    }

    fn value_after<'a>(args: &'a [String], key: &str) -> &'a str {
        let i = args
            .iter()
            .position(|a| a == key)
            .unwrap_or_else(|| panic!("{key} missing"));
        &args[i + 1]
    }

    #[test]
    fn jvm_part_follows_the_api_and_the_instance() {
        let pl = plan(true);
        let a = &pl.args;
        assert_eq!(&a[..2], ["-Xflag1", "-Dlunar.webosr.url=file:index.html"]);
        assert!(a.contains(&"-Xmx2048m".to_string()));
        assert!(a.contains(&"-Dsnlauncher.instance=test-1@0123abcd".to_string()));
        assert!(a.contains(&r"-Dichor.fabric.localModPath=C:\L\mods".to_string()));
        assert!(a.contains(&"-Dichor.fabricLoaderVersion=0.20.1".to_string()));
        assert_eq!(
            value_after(a, "-cp"),
            r"C:\L\build\common.jar;C:\L\build\lunar.jar"
        );
        assert_eq!(value_after(a, "--classpathDir"), r"C:\L\build");
        let main = a
            .iter()
            .position(|x| x == "com.moonsworth.lunar.genesis.Genesis")
            .unwrap();
        assert_eq!(a[main + 1], "--version");
        assert_eq!(pl.cwd, Path::new(r"C:\L\mv"));
    }

    #[test]
    fn game_part_has_no_ipc_port_and_minimal_flags() {
        let pl = plan(true);
        let a = &pl.args;
        assert!(
            !a.iter()
                .any(|x| x == "--ipcPort" || x == "--overwolfMuid" || x == "--canaryToken")
        );
        assert_eq!(
            value_after(a, "--launcherFeatureFlags"),
            r#"{"enabled":[],"disabled":[]}"#
        );
        assert_eq!(value_after(a, "--ichorClassPath"), "common.jar,lunar.jar");
        assert_eq!(
            value_after(a, "--ichorExternalFiles"),
            "hypixel/quickplay.json"
        );
        assert_eq!(value_after(a, "--uiDir"), r"C:\L\ui");
        assert_eq!(value_after(a, "--webosrDir"), r"C:\L\natives");
        assert_eq!(value_after(a, "--assetIndex"), "29");
        assert_eq!(value_after(a, "--username"), "Alpha");
    }

    #[test]
    fn optifine_versions_get_no_fabric_properties() {
        let pl = plan(false);
        assert!(!pl.args.iter().any(|x| x.starts_with("-Dichor.fabric")));
    }

    #[test]
    fn display_hides_the_token() {
        let pl = plan(true);
        let line = pl.display("SECRET-TOKEN");
        assert!(!line.contains("SECRET-TOKEN"));
        assert!(line.contains("--accessToken <redacted>"));
    }

    #[test]
    fn log_config_points_at_the_instance_logs() {
        let x = log4j_config(Path::new(r"C:\inst\logs"));
        assert!(x.contains(r#"fileName="C:\inst\logs\latest.log""#));
        assert!(x.contains("%d{HH:mm:ss}"));
    }

    #[test]
    fn a_new_client_writes_a_new_log_and_keeps_the_last_one() {
        let d = tempfile::tempdir().unwrap();
        let log = d.path().join("logs").join("stdout.log");
        let say = |word: &str| {
            let plan = Plan {
                program: "cmd".into(),
                args: vec!["/C".into(), "echo".into(), word.into()],
                cwd: d.path().to_path_buf(),
            };
            spawn(&plan, &log).unwrap().wait().unwrap();
        };
        let read = |p: &Path| std::fs::read_to_string(p).unwrap().trim().to_string();
        let prev = log.with_file_name(PREV_LOG);
        say("first");
        say("second");
        assert_eq!((read(&log), read(&prev)), ("second".into(), "first".into()));

        // The one before is held by a program that shares nothing: both logs keep all they had.
        use std::os::windows::fs::OpenOptionsExt;
        let held = std::fs::File::options()
            .read(true)
            .share_mode(0)
            .open(&prev)
            .unwrap();
        say("third");
        drop(held);
        let both: Vec<String> = read(&log).lines().map(|l| l.trim().to_string()).collect();
        assert_eq!(both, ["second", "third"]);
        assert_eq!(read(&prev), "first");
    }

    #[test]
    fn server_join_uses_lunars_server_argument() {
        assert_eq!(
            server_args("play.example.net"),
            ["--server", "play.example.net"]
        );
        assert_eq!(
            server_args("play.example.net:25565"),
            ["--server", "play.example.net"]
        );
        assert_eq!(
            server_args("127.0.0.1:25599"),
            ["--server", "127.0.0.1:25599"]
        );
    }
}

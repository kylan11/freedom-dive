use freedom_dive::{
    config,
    coordinator::Options,
    events::Events,
    hyprland::Hyprland,
    omni::follow_parent,
    runtime::{self, Input, Source},
};
use std::{
    env,
    io::{self, IsTerminal},
    os::unix::process::CommandExt,
    process::Command,
    sync::atomic::Ordering,
};

const HELP: &str = "Freedom Dive | local Wayland copilot for Hyprland
Usage: freedom-dive [--panel | --cli] [--json] [--drive] [--mic | --mic-source NODE]
  --panel            Open the Quickshell controller
  --cli              Read requests from stdin, emit NDJSON
  --json             Include monotonic telemetry in CLI output
  --drive            Execute desktop actions directly (default: preview)
  --mic              Listen on the default PipeWire source
  --mic-source NODE  Listen on a named PipeWire source or serial
  --version          Print the version
  --help             Show this help
Controls: /mic on, /mic off, /stop, /approve ID, /deny ID, /quit
Set FREEDOM_DIVE_LOG=0 to disable local session logs.";

fn launch() -> Result<(), String> {
    let parent = unsafe { libc::getppid() };
    let worker = env::var("FREEDOM_DIVE_PANEL").as_deref() == Ok("1");
    if worker {
        follow_parent(parent).map_err(|e| e.to_string())?
    }
    let mut args = env::args().skip(1);
    let (mut panel, mut cli, mut json) = (false, false, false);
    let mut options = Options::default();
    let mut source = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => {
                println!("{HELP}");
                return Ok(());
            }
            "-V" | "--version" => {
                println!("freedom-dive {}", env!("CARGO_PKG_VERSION"));
                return Ok(());
            }
            "--panel" => panel = true,
            "--cli" => cli = true,
            "--json" => json = true,
            "--drive" => options.drive = true,
            "--mic" => options.mic = true,
            "--mic-source" => {
                source = Some(
                    args.next()
                        .filter(|s| !s.starts_with("--") && !s.is_empty())
                        .ok_or("missing source node")?,
                )
            }
            s if s.starts_with("--mic-source=") && s.len() > 13 => source = Some(s[13..].to_string()),
            _ => return Err(format!("unknown option {arg}")),
        }
    }
    options.mic |= source.is_some();
    if panel && (json || cli || worker) {
        return Err("--panel conflicts with --cli and --json".into());
    }
    if panel
        || (!worker
            && !cli
            && !json
            && io::stdin().is_terminal()
            && env::var_os("WAYLAND_DISPLAY").is_some()
            && config::which("qs").is_some())
    {
        let mut argv = vec![
            env::current_exe()
                .map_err(|e| e.to_string())?
                .to_string_lossy()
                .into_owned(),
            "--cli".into(),
            "--json".into(),
        ];
        if options.drive {
            argv.push("--drive".into())
        }
        if let Some(node) = source {
            argv.extend(["--mic-source".into(), node])
        } else if options.mic {
            argv.push("--mic".into())
        }
        let shell = config::panel()?;
        if !shell.is_file() {
            return Err(format!("missing panel {}", shell.display()));
        }
        return Err(Command::new("qs")
            .args(["--no-duplicate", "--path"])
            .arg(shell)
            .env("FREEDOM_DIVE_WORKER", serde_json::to_string(&argv).unwrap())
            .env("FREEDOM_DIVE_PANEL", "1")
            .exec()
            .to_string());
    }
    let interrupts = runtime::signals()?;
    let desktop = Hyprland::connect(options.drive, &interrupts)?;
    let result = runtime::run(
        desktop,
        options,
        Source::PipeWire(source),
        Events::stdout(json && !worker, interrupts.stop.clone())?.live()?,
        interrupts.clone(),
        |s| Ok(Input::Command(s.to_owned())),
        |_, _| Err("unexpected replay record".into()),
    );
    if interrupts.stop.load(Ordering::Acquire) {
        Ok(())
    } else {
        result
    }
}
fn main() {
    if let Err(e) = launch() {
        eprintln!("freedom-dive: {e}");
        std::process::exit(1)
    }
}

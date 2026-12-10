//! The command line `imetap`, and the entry point of the resident process `imetapd`.

use std::env;
use std::fs;
use std::io::{self, ErrorKind};
use std::process::{self, Command as Process};
use std::thread::sleep;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use clap::{Parser, Subcommand, ValueEnum};

use crate::config::edit;
use crate::config::{self, Config};
use crate::daemon_path::{daemon_exe, replaced_pid};
use crate::debug;
use crate::protocol::mingkuai;
use crate::state::Ime;
use crate::telemetry;

/// Like `std::println!`, but when the reader of the output has gone away (`imetap status | head`),
/// the command ends quietly instead of panicking.
macro_rules! println {
    ($($arg:tt)*) => {{
        use std::io::Write;
        if let Err(e) = writeln!(std::io::stdout(), $($arg)*) {
            stdout_failed(e);
        }
    }};
}

/// Ends the command after a failed write to stdout: quietly when the reader went away, and with
/// the error otherwise, as `std::println!` would.
fn stdout_failed(e: io::Error) -> ! {
    if e.kind() == ErrorKind::BrokenPipe {
        process::exit(0);
    }
    panic!("failed printing to stdout: {e}");
}

/// The text of `--version`: the package version and the commit the binaries are built from.
pub const VERSION: &str = env!("IMETAP_VERSION");

/// Switch input methods, toggle Chinese/English and show a HUD for each change.
#[derive(Parser)]
#[command(
    version = VERSION,
    about,
    arg_required_else_help = true,
    disable_help_subcommand = true
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Manage the resident process (`imetapd`).
    #[command(arg_required_else_help = true, disable_help_subcommand = true)]
    Daemon {
        #[command(subcommand)]
        action: DaemonAction,
    },
    /// Switch the input method or the language.
    #[command(arg_required_else_help = true, disable_help_subcommand = true)]
    Switch {
        #[command(subcommand)]
        action: SwitchAction,
    },
    /// Show whether the resident process runs, and the foreground input method state.
    Status {
        /// Also print the raw keyboard layout and the active text input processor.
        #[arg(short, long)]
        verbose: bool,
    },
    /// Manage starting at login.
    #[command(arg_required_else_help = true, disable_help_subcommand = true)]
    Autostart {
        #[command(subcommand)]
        action: AutostartAction,
    },
    /// Print the paths imetap uses: the configuration file, the logs and the resident process.
    Paths,
    /// Write a commented default configuration file, unless one exists.
    Init,
    /// Change the configuration file.
    #[command(arg_required_else_help = true, disable_help_subcommand = true)]
    Config {
        #[command(subcommand)]
        action: ConfigAction,
    },
}

#[derive(Subcommand)]
enum DaemonAction {
    /// Run in the foreground, in this terminal.
    Run {
        /// Write the debug log, the same as setting `IMETAP_DEBUG`.
        #[arg(long)]
        debug: bool,
    },
    /// Start the resident process in the background.
    Start,
    /// Stop the resident process.
    Stop,
    /// Make the running process read the configuration file again.
    Reload,
}

#[derive(Subcommand)]
enum SwitchAction {
    /// Switch the input method: us, pinyin (Windows), doubao, shuangpin (macOS), or mingkuai (when `mingkuai_integrate` is on).
    Im { ime: String },
    /// Toggle Chinese/English in the current input method.
    Lang,
    /// Turn the mode-error telemetry on or off, or show whether it is on. It is kept across restarts.
    Telemetry {
        #[arg(value_enum)]
        action: TelemetryAction,
    },
}

#[derive(Clone, Copy, ValueEnum)]
enum TelemetryAction {
    On,
    Off,
    Status,
}

#[derive(Subcommand)]
enum AutostartAction {
    /// Start imetap at login.
    Enable {
        /// Have the started process write the debug log (`imetapd --debug`).
        #[arg(long)]
        debug: bool,
    },
    /// Do not start imetap at login.
    Disable,
    /// Show whether it starts at login.
    Status,
}

#[derive(Subcommand)]
enum ConfigAction {
    /// Open the file in `$EDITOR`, or in the default editor of the system with `--gui` (created first if missing).
    Edit {
        /// Use the default editor of the system, not `$EDITOR`.
        #[arg(long)]
        gui: bool,
    },
    /// Set one setting, for example `imetap config set tap.retype true`. The value is TOML. A word that is not TOML is a string, so `imetap config set hud.lang_colors.chinese green` works. A running imetapd is reloaded.
    Set {
        /// The name of the setting, with a dot for a setting in a table.
        key: String,
        value: String,
    },
    /// Remove a setting from the file, so that it has its default. A running imetapd is reloaded.
    Unset { key: String },
}

/// Reads the settings that every command needs: the Mingkuai support and the list of
/// enabled input methods. A broken config leaves them at their defaults here, because `daemon run`
/// and `daemon reload` report the error.
fn read_global_settings() {
    if let Some(Ok(config)) = config::config_path().map(|path| Config::load(&path)) {
        mingkuai::set_enabled(config.mingkuai.enabled);
        Ime::set_enabled(&config.imes.resolve(platform::available_imes));
    }
}

/// The entry point of the resident process `imetapd`: reads the config and runs until quit.
pub fn run_daemon(debug: bool) -> Result<()> {
    // A reload started this process to take the place of the one that holds the single-instance
    // lock until it quits.
    if let Some(pid) = replaced_pid() {
        platform::wait_for_exit(pid, Duration::from_secs(5));
    }
    read_global_settings();
    if debug {
        debug::enable();
    }
    let config = match config::config_path() {
        Some(path) => Config::load(&path)?,
        None => Config::default(),
    };
    platform::run(config)
}

/// Parses the command line of `imetap` and runs the command.
pub fn main() -> Result<()> {
    let cli = Cli::parse();
    read_global_settings();
    match cli.command {
        Command::Daemon { action } => match action {
            DaemonAction::Run { debug } => run_daemon(debug),
            DaemonAction::Start => {
                if platform::is_running() {
                    println!("imetapd is already running");
                } else {
                    check_config()?;
                    platform::start(false)?;
                    println!("imetapd started");
                }
                Ok(())
            }
            DaemonAction::Stop => {
                println!(
                    "{}",
                    if platform::stop()? {
                        "imetapd stopped"
                    } else {
                        "imetapd is not running"
                    }
                );
                Ok(())
            }
            DaemonAction::Reload => reload(),
        },
        Command::Switch { action } => match action {
            SwitchAction::Im { ime } => {
                let ime = Ime::parse(&ime)
                    .filter(|&i| i != Ime::Mingkuai || mingkuai::enabled())
                    .filter(|&i| i.is_enabled())
                    .ok_or_else(|| anyhow!("unknown input method `{ime}`"))?;
                platform::engine().set(ime)
            }
            SwitchAction::Lang => platform::engine().toggle(),
            SwitchAction::Telemetry { action } => switch_telemetry(action),
        },
        Command::Status { verbose } => {
            println!(
                "process: {}",
                if platform::is_running() {
                    "running"
                } else {
                    "not running"
                }
            );
            println!(
                "login:   {}",
                if platform::autostart_enabled() {
                    "starts at login"
                } else {
                    "does not start at login"
                }
            );
            println!("debug:   {}", debug_state());
            println!("telemetry: {}", telemetry_state());
            let engine = platform::engine();
            println!("input:   {}", engine.snapshot());
            if verbose {
                println!("         {}", engine.describe());
            }
            Ok(())
        }
        Command::Autostart { action } => match action {
            AutostartAction::Enable { debug } => {
                platform::set_autostart(true, debug)?;
                if debug {
                    println!("imetapd will start at login and write the debug log");
                } else {
                    println!("imetapd will start at login");
                }
                Ok(())
            }
            AutostartAction::Disable => {
                platform::set_autostart(false, false)?;
                println!("imetapd will not start at login");
                Ok(())
            }
            AutostartAction::Status => {
                println!(
                    "{}",
                    if platform::autostart_enabled() {
                        "enabled"
                    } else {
                        "disabled"
                    }
                );
                Ok(())
            }
        },
        Command::Paths => {
            let path =
                config::config_path().context("no configuration directory on this system")?;
            let state = if path.exists() {
                ""
            } else {
                " (does not exist, `imetap init` writes it)"
            };
            println!("config:  {}{state}", path.display());
            let log = debug::log_path().display().to_string();
            match platform::running_debug_log() {
                Some(true) => println!("log:     {log}"),
                _ => println!("log:     {log} (debug logging is not on: {HOW_TO_LOG})"),
            }
            match telemetry::file::log_path() {
                Some(path) if telemetry_on() => println!("telemetry: {}", path.display()),
                Some(path) => println!(
                    "telemetry: {} (telemetry is off: `imetap switch telemetry on`)",
                    path.display()
                ),
                None => println!("telemetry: (no data directory on this system)"),
            }
            println!("daemon:  {}", daemon_exe()?.display());
            Ok(())
        }
        Command::Init => {
            let path =
                config::config_path().context("no configuration directory on this system")?;
            if path.exists() {
                bail!("{} already exists", path.display());
            }
            config::ensure_file()?;
            println!("wrote {}", path.display());
            Ok(())
        }
        Command::Config { action } => match action {
            ConfigAction::Edit { gui } => edit_config(gui),
            ConfigAction::Set { key, value } => set_config(&key, Some(&value)),
            ConfigAction::Unset { key } => set_config(&key, None),
        },
    }
}

/// How to turn the debug log on.
const HOW_TO_LOG: &str =
    "start with `imetap daemon run --debug`, `imetapd --debug` or IMETAP_DEBUG=1";

/// Whether the running instance writes the debug log, as a line for `status`.
fn debug_state() -> String {
    match platform::running_debug_log() {
        None => "off (not running)".to_string(),
        Some(true) => format!("on, logging to {}", debug::log_path().display()),
        Some(false) => format!("off ({HOW_TO_LOG})"),
    }
}

/// Whether telemetry is on: as the running instance says, or else as the switch file says.
fn telemetry_on() -> bool {
    platform::running_telemetry(None).unwrap_or_else(telemetry::file::enabled)
}

/// The telemetry switch, as a line for `status`.
fn telemetry_state() -> String {
    let log = telemetry::file::log_path().map_or_else(String::new, |p| p.display().to_string());
    match platform::running_telemetry(None) {
        Some(true) => format!("on, logging to {log}"),
        Some(false) => "off".to_string(),
        None if telemetry::file::enabled() => "on when imetapd runs".to_string(),
        None => "off".to_string(),
    }
}

/// `switch telemetry`: writes the switch file, which keeps it across restarts, and tells the
/// running instance.
fn switch_telemetry(action: TelemetryAction) -> Result<()> {
    let on = match action {
        TelemetryAction::On => true,
        TelemetryAction::Off => false,
        TelemetryAction::Status => {
            println!("{}", telemetry_state());
            return Ok(());
        }
    };
    if !platform::TELEMETRY_SUPPORTED {
        bail!("telemetry is not supported on this platform yet");
    }
    telemetry::file::set_enabled(on)?;
    let word = if on { "on" } else { "off" };
    match platform::running_telemetry(Some(on)) {
        Some(now) if now == on => println!("{}", telemetry_state()),
        Some(_) => println!(
            "telemetry {word} from the next start of imetapd: the running one did not take it (an older version?)"
        ),
        None if platform::is_running() => {
            println!("telemetry {word}, but imetapd did not answer: it applies at its next start")
        }
        None => println!("telemetry {word}, from the next start of imetapd"),
    }
    Ok(())
}

/// Opens the config file (written first if missing) in `$EDITOR`, or with `--gui` in the default
/// editor of the system.
fn edit_config(gui: bool) -> Result<()> {
    let path = config::ensure_file()?;
    if gui {
        return platform::open(&path);
    }
    let editor = env::var("EDITOR")
        .ok()
        .filter(|e| !e.trim().is_empty())
        .context("`$EDITOR` is not set (use `--gui` for the default editor of the system)")?;
    // `$EDITOR` may carry arguments, for example `code --wait`.
    let mut words = editor.split_whitespace();
    let status = Process::new(words.next().context("`$EDITOR` is empty")?)
        .args(words)
        .arg(&path)
        .status()
        .with_context(|| format!("cannot run `{editor}`"))?;
    if !status.success() {
        bail!("`{editor}` exited with {status}");
    }
    Ok(())
}

/// `config set` (`Some`) and `config unset` (`None`): changes one setting of the file, written
/// first if missing, then reloads a running imetapd.
fn set_config(key: &str, value: Option<&str>) -> Result<()> {
    let path = config::ensure_file()?;
    let old =
        fs::read_to_string(&path).with_context(|| format!("cannot read {}", path.display()))?;
    let verb = if value.is_some() { "set" } else { "unset" };
    let new = edit::set_key(&old, key, value.map(edit::parse_value))
        .with_context(|| format!("cannot {verb} `{key}` in {}", path.display()))?;
    if new == old {
        match value {
            Some(_) => println!("`{key}` already has that value"),
            None => println!("`{key}` is not set in {}", path.display()),
        }
        return Ok(());
    }
    fs::write(&path, new).with_context(|| format!("cannot write {}", path.display()))?;
    println!("{verb} `{key}` in {}", path.display());
    if platform::is_running() {
        reload()
    } else {
        println!("imetapd is not running: the change applies when it starts");
        Ok(())
    }
}

/// Fails when the config file is invalid. `imetapd` has no console, so it would otherwise quit
/// without a word.
fn check_config() -> Result<()> {
    if let Some(path) = config::config_path() {
        Config::load(&path)?;
    }
    Ok(())
}

/// Checks the config file and makes the running process start again with it. The new process reads
/// the file, so the settings that other code reads at start (hooks, hotkeys, tray) all follow.
fn reload() -> Result<()> {
    check_config()?;
    let Some(old) = platform::running_pid() else {
        println!("imetapd is not running, the configuration file is fine");
        return Ok(());
    };
    let debug = platform::running_debug_log() == Some(true);
    if platform::request_reload()? {
        // It restarts itself, with its own executable, arguments and environment. The copy takes
        // over once the old process has quit.
        for _ in 0..60 {
            sleep(Duration::from_millis(100));
            if platform::running_pid().is_some_and(|pid| pid != old) {
                println!("imetapd reloaded the configuration");
                return Ok(());
            }
        }
        if platform::is_running() {
            bail!(
                "imetapd did not reload: it may read another configuration file than this command, which is invalid (run `imetap daemon run` in its environment to see the error)"
            );
        }
        // An older imetapd quits on the request without starting a copy of itself.
    } else {
        platform::stop()?;
        // Wait for the old instance to release its single-instance lock.
        for _ in 0..50 {
            if !platform::is_running() {
                break;
            }
            sleep(Duration::from_millis(100));
        }
    }
    platform::start(debug)?;
    println!("imetapd reloaded the configuration");
    Ok(())
}

#[cfg(windows)]
mod platform {
    use std::os::windows::process::CommandExt;
    use std::process::Command;

    use anyhow::{Context, Result};

    use crate::daemon_path::daemon_exe;
    use crate::state::Ime;
    use crate::win::{Engine, autostart, ime, init_com};
    pub use crate::win::{
        is_running, open, request_reload, run, running_debug_log, running_pid, running_telemetry,
        stop, wait_for_exit,
    };

    /// Whether `switch telemetry` works here.
    pub const TELEMETRY_SUPPORTED: bool = true;

    const DETACHED_PROCESS: u32 = 0x0000_0008;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    /// The supported input methods that the system offers.
    pub fn available_imes() -> Vec<Ime> {
        ime::available()
    }

    pub fn engine() -> Engine {
        init_com();
        Engine::new()
    }

    /// Starts the resident process in the background, with `--debug` when `debug` is set.
    pub fn start(debug: bool) -> Result<()> {
        Command::new(daemon_exe()?)
            .args(debug.then_some("--debug"))
            .creation_flags(DETACHED_PROCESS | CREATE_NO_WINDOW)
            .spawn()
            .context("cannot start imetapd")?;
        Ok(())
    }

    pub fn autostart_enabled() -> bool {
        autostart::is_enabled()
    }

    pub fn set_autostart(enabled: bool, debug: bool) -> Result<()> {
        if enabled && !autostart::set(true, debug)? {
            if autostart::task_exists() {
                eprintln!(
                    "warning: cannot replace the existing logon task \"imetap\" (an elevated terminal created it), so it may start an old executable. Windows also delays the fallback login entry, sometimes by minutes. From an elevated terminal, run `schtasks /Delete /TN imetap /F` and then `imetap autostart enable`."
                );
            } else {
                eprintln!(
                    "note: cannot create the logon task. Windows delays the fallback login entry, sometimes by minutes. Run `imetap autostart enable` once from an elevated terminal to start at logon without the delay."
                );
            }
        } else if !enabled {
            autostart::set(false, false)?;
        }
        Ok(())
    }
}

#[cfg(target_os = "macos")]
mod platform {
    pub use crate::mac::{
        Engine, autostart_enabled, available_imes, is_running, open, request_reload, run,
        running_debug_log, running_pid, running_telemetry, set_autostart, start, stop,
        wait_for_exit,
    };

    /// Whether `switch telemetry` works here.
    pub const TELEMETRY_SUPPORTED: bool = true;

    pub fn engine() -> Engine {
        Engine::new()
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
mod platform {
    use std::path::Path;

    use anyhow::{Result, bail};

    use crate::config::Config;
    use crate::state::{Ime, Snapshot};

    pub struct Engine;

    impl Engine {
        pub fn set(&self, _: Ime) -> Result<()> {
            bail!("not supported on this platform yet")
        }
        pub fn toggle(&self) -> Result<()> {
            bail!("not supported on this platform yet")
        }
        pub fn snapshot(&self) -> Snapshot {
            Snapshot::new(Ime::Other, None)
        }
        pub fn describe(&self) -> String {
            String::new()
        }
    }

    pub fn running_debug_log() -> Option<bool> {
        None
    }
    pub fn running_pid() -> Option<u32> {
        None
    }
    pub fn request_reload() -> Result<bool> {
        Ok(false)
    }
    pub fn wait_for_exit(_: u32, _: std::time::Duration) {}
    pub const TELEMETRY_SUPPORTED: bool = false;
    pub fn running_telemetry(_: Option<bool>) -> Option<bool> {
        None
    }
    pub fn available_imes() -> Vec<Ime> {
        vec![Ime::Us, Ime::Pinyin, Ime::Doubao, Ime::Shuangpin]
    }

    pub fn engine() -> Engine {
        Engine
    }
    pub fn run(_: Config) -> Result<()> {
        bail!("not supported on this platform yet")
    }
    pub fn is_running() -> bool {
        false
    }
    pub fn stop() -> Result<bool> {
        bail!("not supported on this platform yet")
    }
    pub fn start(_: bool) -> Result<()> {
        bail!("not supported on this platform yet")
    }
    pub fn autostart_enabled() -> bool {
        false
    }
    pub fn set_autostart(_: bool, _: bool) -> Result<()> {
        bail!("not supported on this platform yet")
    }
    pub fn open(_: &Path) -> Result<()> {
        bail!("not supported on this platform yet")
    }
}

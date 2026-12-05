//! KioskGameMenu: a fullscreen, gamepad-controlled game launcher for Linux
//! kiosks. See README.md for the architecture and operating modes.

use std::env;
use std::ffi::OsString;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

fn log_line(level: &str, message: std::fmt::Arguments) {
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs());
    eprintln!("[{timestamp}] {level}: {message}");
}

macro_rules! log_info { ($($arg:tt)*) => { crate::log_line("info", format_args!($($arg)*)) } }
macro_rules! log_warn { ($($arg:tt)*) => { crate::log_line("warning", format_args!($($arg)*)) } }

mod audio;
mod config;
mod evdev;
mod fbdev;
mod game;
mod gamepad;
mod graphics;
mod kms_format;
mod launcher;
mod menu;
mod statistics;

use config::{AttractModeConfig, AttractSelection, Config};
use game::{Discovery, Game};
use graphics::SessionEnd;
use launcher::{ExitReason, LaunchPlan};
use menu::MenuState;
use statistics::StatsStore;

const EXIT_FAILURE: u8 = 1;
const EXIT_USAGE: u8 = 2;
const EXIT_DISPLAY_INIT: u8 = 3;
const EXIT_DISPLAY_RESTORE: u8 = 4;
/// ESC outside kiosk mode. Tells scripts/kiosk-loop.sh to stop, so keep the two
/// in step. Unusual on purpose: in replace mode the loop sees game statuses too.
const EXIT_USER_QUIT: u8 = 120;
/// Same meanings as in a POSIX shell.
const EXIT_CANNOT_EXECUTE: u8 = 126;
const EXIT_NOT_FOUND: u8 = 127;

/// A game may still be shutting down its display when `wait` returns, for
/// instance through a helper process, so recovery gets several attempts.
const RESTORE_ATTEMPTS: u32 = 5;
const RESTORE_DELAY: Duration = Duration::from_secs(1);

const USAGE: &str = "\
Usage: kioskgamemenu [OPTIONS]

Options:
  --config PATH   Use this configuration file
                  (default: ./config.toml, then config.toml next to the binary)
  --check         Validate the configuration and all games, then exit
  --launch ID     Launch one game without opening the menu, as the menu would
  --help          Show this help
  --version       Show the version";

/// An unrecoverable failure: a process exit status and its reason.
struct Fatal {
    code: u8,
    message: String,
}

impl Fatal {
    fn new(code: u8, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

#[derive(Debug, PartialEq)]
enum Task {
    Menu,
    Check,
    Launch(String),
    Help,
    Version,
}

#[derive(Debug, PartialEq)]
struct Cli {
    task: Task,
    config: Option<PathBuf>,
}

fn parse_cli(args: impl IntoIterator<Item = OsString>) -> Result<Cli, String> {
    let mut cli = Cli {
        task: Task::Menu,
        config: None,
    };
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        let mut value = |name: &str| {
            args.next()
                .ok_or_else(|| format!("{name} requires a value"))
        };
        match arg.to_str() {
            Some("--config") => cli.config = Some(value("--config")?.into()),
            Some("--check") => cli.task = Task::Check,
            Some("--launch") => {
                let id = value("--launch")?.to_string_lossy().into_owned();
                cli.task = Task::Launch(id);
            }
            Some("--help" | "-h") => cli.task = Task::Help,
            Some("--version" | "-V") => cli.task = Task::Version,
            _ => return Err(format!("unknown argument {}", arg.to_string_lossy())),
        }
    }
    Ok(cli)
}

/// Finds the configuration file when `--config` is not given.
fn default_config_path() -> PathBuf {
    let local = PathBuf::from("config.toml");
    if local.is_file() {
        return local;
    }
    env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join("config.toml")))
        .filter(|path| path.is_file())
        .unwrap_or(local)
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs() as i64)
}

/// Validates a game and commits its statistics. Once this returns `Ok` the
/// launch has been counted, and a later failure to run the game does not undo
/// that. Statistics are never a reason to refuse a game: if the database is
/// unavailable the launch proceeds and goes uncounted on disk.
fn commit_launch(game: &Game, store: &StatsStore) -> Result<LaunchPlan, String> {
    let plan = launcher::prepare(game, env::var_os("PATH").as_deref())?;
    if let Err(e) = store.record_launch(&game.id, now()) {
        log_warn!("launch of {} not recorded: {e}", game.id);
    }
    Ok(plan)
}

fn select_attract_game(
    config: &AttractModeConfig,
    games: &[Game],
    previous: Option<&str>,
) -> Result<(String, LaunchPlan), String> {
    let path = env::var_os("PATH");
    let prepare =
        |game: &Game| launcher::prepare(game, path.as_deref()).map(|plan| (game.id.clone(), plan));
    if config.selection == AttractSelection::Fixed {
        let game = games
            .iter()
            .find(|game| game.id == config.game_id)
            .ok_or_else(|| format!("unknown game ID {:?}", config.game_id))?;
        return prepare(game);
    }

    let mut candidates = Vec::new();
    let mut fallback = None;
    for game in games.iter().filter(|game| {
        config.selection == AttractSelection::RandomAll || game.platform == config.platform
    }) {
        if let Ok(candidate) = prepare(game) {
            if previous == Some(game.id.as_str()) {
                fallback = Some(candidate);
            } else {
                candidates.push(candidate);
            }
        }
    }
    match candidates.len() {
        0 => fallback.ok_or_else(|| match config.selection {
            AttractSelection::RandomPlatform => {
                format!("no launchable games for platform {:?}", config.platform)
            }
            _ => "no launchable games in the library".into(),
        }),
        1 => Ok(candidates.swap_remove(0)),
        count => {
            let mut random = [0; 8];
            std::fs::File::open("/dev/urandom")
                .and_then(|mut file| file.read_exact(&mut random))
                .map_err(|e| format!("cannot choose a random game: {e}"))?;
            let index = (u64::from_ne_bytes(random) % count as u64) as usize;
            Ok(candidates.swap_remove(index))
        }
    }
}

fn warn_about_held_devices() {
    for device in launcher::held_devices() {
        log_warn!("still open after SDL shutdown, may block the game: {device}");
    }
}

/// Mode B. Reached only with SDL fully shut down; returns only if `exec` failed.
fn replace_with_game(plan: &LaunchPlan) -> Fatal {
    log_info!("replacing launcher with {}", plan.program.display());
    let _ = io::stdout().flush();
    start_failure(plan, &launcher::replace_process(plan))
}

fn start_failure(plan: &LaunchPlan, error: &io::Error) -> Fatal {
    let code = match error.kind() {
        io::ErrorKind::NotFound => EXIT_NOT_FOUND,
        _ => EXIT_CANNOT_EXECUTE,
    };
    let program = plan.program.display();
    Fatal::new(code, format!("cannot execute {program}: {error}"))
}

/// Runs a menu session, retrying when restoring the display after a game.
fn restore_session(
    config: &Config,
    menu: &mut MenuState,
    on_select: &mut dyn FnMut(&mut MenuState, bool) -> Option<LaunchPlan>,
) -> Result<SessionEnd, Fatal> {
    let mut attempt = 1;
    loop {
        match graphics::run_session(config, menu, on_select) {
            Ok(end) => return Ok(end),
            Err(e) if attempt == RESTORE_ATTEMPTS => {
                let message = format!("could not restore the display: {e}");
                return Err(Fatal::new(EXIT_DISPLAY_RESTORE, message));
            }
            Err(e) => {
                log_warn!("display not ready (attempt {attempt}/{RESTORE_ATTEMPTS}): {e}");
                attempt += 1;
                thread::sleep(RESTORE_DELAY);
            }
        }
    }
}

fn run_menu(config: &Config, discovery: Discovery, store: &StatsStore) -> Result<u8, Fatal> {
    let stats = store.load_all().unwrap_or_else(|e| {
        log_warn!("continuing without saved statistics: {e}");
        Default::default()
    });
    let skipped = discovery.errors.len();
    let mut menu = MenuState::new(discovery.games, stats, config.menu.sort, skipped);

    // Mode B loses in-memory state on exec. Keep just the last demo ID next to
    // the database so the supervisor's next menu can exclude it.
    let last_demo_path = (config.attract_mode.enabled
        && !config.launcher.keep_launcher_running
        && config.attract_mode.selection != AttractSelection::Fixed)
        .then(|| {
            let mut path = config.storage.database.as_os_str().to_owned();
            path.push(".last-attract");
            PathBuf::from(path)
        });
    let mut previous =
        last_demo_path
            .as_ref()
            .and_then(|path| match std::fs::read_to_string(path) {
                Ok(id) => Some(id),
                Err(e) if e.kind() == io::ErrorKind::NotFound => None,
                Err(e) => {
                    log_warn!("cannot read the last attract-mode game: {e}");
                    None
                }
            });
    let mut on_select = |menu: &mut MenuState, automatic| {
        if automatic {
            return match select_attract_game(
                &config.attract_mode,
                menu.games(),
                previous.as_deref(),
            ) {
                Ok((id, plan)) => {
                    if let Some(path) = &last_demo_path {
                        if let Err(e) = save_last_demo(path, &id) {
                            log_warn!("cannot remember the last attract-mode game: {e}");
                        }
                    }
                    previous = Some(id);
                    Some(plan)
                }
                Err(e) => {
                    log_warn!("cannot start attract mode: {e}");
                    None
                }
            };
        }
        let game = menu.selected_game()?;
        let id = game.id.clone();
        match commit_launch(game, store) {
            Ok(plan) => {
                menu.note_launch(&id, now());
                Some(plan)
            }
            Err(e) => {
                log_warn!("cannot launch {id}: {e}");
                menu.set_notice(e, true);
                None
            }
        }
    };

    let mut end = graphics::run_session(config, &mut menu, &mut on_select)
        .map_err(|e| Fatal::new(EXIT_DISPLAY_INIT, e))?;
    loop {
        let (plan, automatic) = match end {
            SessionEnd::Quit => return Ok(0),
            SessionEnd::Escape if !config.launcher.kiosk_mode => return Ok(EXIT_USER_QUIT),
            SessionEnd::Escape => {
                log_info!("ESC pressed in kiosk mode, restarting the menu");
                end = restore_session(config, &mut menu, &mut on_select)?;
                continue;
            }
            SessionEnd::Launch { plan, automatic } => (plan, automatic),
        };
        // run_session has returned, so SDL has released the display.
        warn_about_held_devices();

        if automatic {
            log_info!("attract mode selected {}", plan.title);
        }
        if !config.launcher.keep_launcher_running {
            return Err(replace_with_game(&plan));
        }

        log_info!("starting {}", plan.title);
        let idle = Duration::from_secs(config.attract_mode.game_idle_exit_seconds);
        let result = if automatic && !idle.is_zero() {
            launcher::run_attract_child(&plan, idle)
        } else {
            launcher::run_child(&plan).map(|status| (status, ExitReason::Game))
        };
        match result {
            Ok((status, reason)) => {
                log_info!("{} finished: {status}", plan.title);
                if reason == ExitReason::Stop {
                    return Ok(0);
                }
                if reason == ExitReason::Game {
                    if let Some(message) = launcher::describe_exit(status) {
                        menu.set_notice(message, true);
                    }
                }
            }
            Err(e) => {
                let message = format!("Could not start {}: {e}", plan.title);
                log_warn!("{message}");
                menu.set_notice(message, true);
            }
        }
        end = restore_session(config, &mut menu, &mut on_select)?;
    }
}

fn save_last_demo(path: &Path, id: &str) -> io::Result<()> {
    let pending = path.with_extension(format!("last-attract.{}.tmp", std::process::id()));
    let mut file = std::fs::File::create_new(&pending)?;
    let written = file.write_all(id.as_bytes());
    drop(file);
    let result = written.and_then(|()| std::fs::rename(&pending, path));
    if result.is_err() {
        let _ = std::fs::remove_file(pending);
    }
    result
}

/// `--launch`: the launch path of the menu with no graphics involved. This is
/// what lets both modes be exercised without a display or an emulator.
fn run_single(config: &Config, games: &[Game], store: &StatsStore, id: &str) -> Result<u8, Fatal> {
    let game = games
        .iter()
        .find(|game| game.id == id)
        .ok_or_else(|| Fatal::new(EXIT_USAGE, format!("no game with id {id:?}")))?;
    let plan = commit_launch(game, store).map_err(|e| Fatal::new(EXIT_FAILURE, e))?;
    if !config.launcher.keep_launcher_running {
        return Err(replace_with_game(&plan));
    }
    match launcher::run_child(&plan) {
        Ok(status) => {
            log_info!("{} finished: {status}", plan.title);
            Ok(launcher::exit_code(status))
        }
        Err(e) => Err(start_failure(&plan, &e)),
    }
}

/// `--check`: reports every problem an administrator could fix.
fn run_check(discovery: &Discovery) -> u8 {
    let path_var = env::var_os("PATH");
    let mut failures = discovery.errors.len();
    for error in &discovery.errors {
        println!("INVALID  {error}");
    }
    for game in &discovery.games {
        match launcher::prepare(game, path_var.as_deref()) {
            Ok(plan) => println!("OK       {} -> {}", game.id, plan.program.display()),
            Err(e) => {
                failures += 1;
                println!("FAILED   {}: {e}", game.id);
            }
        }
    }
    println!(
        "{} game(s) found, {failures} problem(s)",
        discovery.games.len()
    );
    if failures == 0 { 0 } else { EXIT_FAILURE }
}

fn run(cli: Cli) -> Result<u8, Fatal> {
    match cli.task {
        Task::Help => {
            println!("{USAGE}");
            return Ok(0);
        }
        Task::Version => {
            println!("kioskgamemenu {}", env!("CARGO_PKG_VERSION"));
            return Ok(0);
        }
        _ => {}
    }

    let path = cli.config.unwrap_or_else(default_config_path);
    let config = load_config(&path)?;
    let discovery = game::discover(&config.games.directory);
    let store = StatsStore::new(&config.storage.database);

    match cli.task {
        Task::Check => Ok(run_check(&discovery)),
        Task::Launch(id) => run_single(&config, &discovery.games, &store, &id),
        _ => {
            for error in &discovery.errors {
                log_warn!("skipping game: {error}");
            }
            log_info!(
                "{} game(s) found, launch mode: {}",
                discovery.games.len(),
                if config.launcher.keep_launcher_running {
                    "child process"
                } else {
                    "replace process"
                }
            );
            run_menu(&config, discovery, &store)
        }
    }
}

fn load_config(path: &Path) -> Result<Config, Fatal> {
    let config = Config::load(path).map_err(|e| Fatal::new(EXIT_USAGE, e))?;
    for warning in &config.warnings {
        log_warn!("{warning}");
    }
    Ok(config)
}

fn main() -> ExitCode {
    let cli = match parse_cli(env::args_os().skip(1)) {
        Ok(cli) => cli,
        Err(e) => {
            eprintln!("error: {e}\n\n{USAGE}");
            return ExitCode::from(EXIT_USAGE);
        }
    };
    match run(cli) {
        Ok(code) => ExitCode::from(code),
        Err(fatal) => {
            log_line("error", format_args!("{}", fatal.message));
            ExitCode::from(fatal.code)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<Cli, String> {
        parse_cli(args.iter().map(OsString::from))
    }

    #[test]
    fn no_arguments_opens_the_menu_and_launches_nothing() {
        let cli = parse(&[]).unwrap();
        assert_eq!(cli.task, Task::Menu);
        assert_eq!(cli.config, None);
    }

    #[test]
    fn parses_options() {
        let cli = parse(&["--config", "/etc/k.toml", "--launch", "tekken-2"]).unwrap();
        assert_eq!(cli.task, Task::Launch("tekken-2".into()));
        assert_eq!(cli.config, Some(PathBuf::from("/etc/k.toml")));
        assert_eq!(parse(&["--check"]).unwrap().task, Task::Check);
    }

    #[test]
    fn rejects_bad_arguments() {
        assert!(parse(&["--launch"]).is_err());
        assert!(parse(&["--bogus"]).is_err());
    }

    #[test]
    fn attract_selection_filters_launchable_games_and_avoids_repeats() {
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/fake/games");
        let mut games = game::discover(&fixtures).games;
        for game in &mut games {
            if game.id == "exit-status-1" {
                game.platform = "other".into();
            }
        }
        let mut config = AttractModeConfig::default();
        let select = |config: &AttractModeConfig, previous: Option<&str>| {
            select_attract_game(config, &games, previous).map(|v| v.0)
        };
        assert_eq!(select(&config, Some("sleep-5s")).unwrap(), "exit-status-1");
        assert_eq!(select(&config, Some("exit-status-1")).unwrap(), "sleep-5s");
        config.selection = AttractSelection::RandomPlatform;
        config.platform = "other".into();
        assert_eq!(
            select(&config, Some("exit-status-1")).unwrap(),
            "exit-status-1"
        );
        config.platform = "missing".into();
        assert!(select(&config, None).unwrap_err().contains("platform"));
        config.selection = AttractSelection::Fixed;
        config.game_id = "sleep-5s".into();
        assert_eq!(select(&config, Some("sleep-5s")).unwrap(), "sleep-5s");
        config.game_id = "missing-emulator".into();
        assert!(select(&config, None).is_err());
        config.game_id = "unknown".into();
        assert!(
            select(&config, None)
                .unwrap_err()
                .contains("unknown game ID")
        );
    }
}

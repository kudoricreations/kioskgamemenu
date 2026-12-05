//! Turning a validated game into a running process.
//!
//! Games are started directly through `execve`, never through a shell, so each
//! `args` entry reaches the program as exactly one argument.

use std::ffi::OsStr;
use std::fs;
use std::io;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::PathBuf;
use std::process::{Child, Command, ExitStatus};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use crate::evdev::Monitor;
use crate::game::Game;

/// Everything needed to start a game, fully resolved and validated.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchPlan {
    pub title: String,
    pub program: PathBuf,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    pub working_directory: PathBuf,
}

/// Resolves and validates a game without starting anything.
pub fn prepare(game: &Game, path_var: Option<&OsStr>) -> Result<LaunchPlan, String> {
    let program = game.resolve_executable(path_var)?;
    let working_directory = game.resolved_working_directory();
    if !working_directory.is_dir() {
        return Err(format!(
            "Working directory not found: {}",
            working_directory.display()
        ));
    }
    let args: Vec<String> = game.args.iter().map(|arg| game.expand(arg)).collect();
    if game.check_paths {
        // Emulators given a missing ROM tend to open their own interface,
        // which ordinary users must never see, so this has to fail here.
        if let Some(missing) = args
            .iter()
            .find(|arg| arg.starts_with('/') && !std::path::Path::new(arg).exists())
        {
            return Err(format!("File not found: {missing}"));
        }
    }
    Ok(LaunchPlan {
        title: game.title.clone(),
        program,
        args,
        env: game
            .env
            .iter()
            .map(|(name, value)| (name.clone(), game.expand(value)))
            .collect(),
        working_directory,
    })
}

impl LaunchPlan {
    pub fn command(&self) -> Command {
        let mut command = Command::new(&self.program);
        command
            .args(&self.args)
            .envs(self.env.iter().map(|(name, value)| (name, value)))
            .current_dir(&self.working_directory);
        command
    }
}

/// Mode A: runs the game as a child process and waits for it to exit.
pub fn run_child(plan: &LaunchPlan) -> io::Result<ExitStatus> {
    plan.command().status()
}

const INPUT_INTERVAL: Duration = Duration::from_millis(200);
const TERMINATION_GRACE: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ExitReason {
    Game,
    Idle,
    Stop,
}

pub fn run_attract_child(
    plan: &LaunchPlan,
    idle: Duration,
) -> io::Result<(ExitStatus, ExitReason)> {
    let _stop_signal = StopSignal::install()?;
    let foreground = Foreground::take();
    let mut command = plan.command();
    command
        .env("KIOSK_ATTRACT_SUPERVISED", "1")
        .process_group(0);
    if foreground.is_some() {
        // SAFETY: the child only calls async-signal-safe POSIX functions
        // before exec. Command has already placed it in its own group.
        unsafe { command.pre_exec(|| set_foreground_group(libc::getpgrp())) };
    }
    let mut child = command.spawn()?;
    let mut monitor = Monitor::default();
    let mut last_input = Instant::now();
    let mut monitoring = None;
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok((status, StopSignal::reason(ExitReason::Game)));
        }
        let activity = monitor.activity();
        if monitoring != Some(activity.is_some()) {
            if activity.is_none() {
                log_warn!("gameplay input unavailable or incomplete; deferring attract-mode exit");
            }
            monitoring = Some(activity.is_some());
        }
        if activity != Some(false) {
            last_input = Instant::now();
        }
        let reason = StopSignal::reason(if last_input.elapsed() >= idle {
            ExitReason::Idle
        } else {
            ExitReason::Game
        });
        if reason != ExitReason::Game {
            // Input descriptors are no longer needed during shutdown.
            drop(monitor);
            if let Some(status) = child.try_wait()? {
                return Ok((status, StopSignal::reason(ExitReason::Game)));
            }
            return stop_attract_child(child, &plan.title, reason);
        }
        thread::sleep(INPUT_INTERVAL);
    }
}

static STOP_REQUESTED: AtomicBool = AtomicBool::new(false);

extern "C" fn request_stop(_: libc::c_int) {
    STOP_REQUESTED.store(true, Ordering::Relaxed);
}

// Honor supervisor stops while the isolated game group is still our child.
struct StopSignal(libc::sigaction);

impl StopSignal {
    fn install() -> io::Result<Self> {
        STOP_REQUESTED.store(false, Ordering::Relaxed);
        // SAFETY: the handler only stores to a lock-free atomic, and both
        // sigaction arguments point at initialized storage.
        unsafe {
            let mut action: libc::sigaction = std::mem::zeroed();
            let mut previous = std::mem::zeroed();
            action.sa_sigaction = request_stop as *const () as usize;
            action.sa_flags = libc::SA_RESTART;
            libc::sigemptyset(&mut action.sa_mask);
            if libc::sigaction(libc::SIGTERM, &action, &mut previous) < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(Self(previous))
        }
    }

    fn reason(otherwise: ExitReason) -> ExitReason {
        if STOP_REQUESTED.load(Ordering::Relaxed) {
            ExitReason::Stop
        } else {
            otherwise
        }
    }
}

impl Drop for StopSignal {
    fn drop(&mut self) {
        // SAFETY: self.0 is the previous SIGTERM disposition from sigaction.
        unsafe { libc::sigaction(libc::SIGTERM, &self.0, std::ptr::null_mut()) };
    }
}

// Retain ordinary terminal access for games that use the console directly.
struct Foreground(libc::pid_t);

impl Foreground {
    fn take() -> Option<Self> {
        // SAFETY: both calls only query process and terminal state.
        unsafe {
            let group = libc::getpgrp();
            (libc::tcgetpgrp(libc::STDIN_FILENO) == group).then_some(Self(group))
        }
    }
}

impl Drop for Foreground {
    fn drop(&mut self) {
        if let Err(e) = set_foreground_group(self.0) {
            log_warn!("cannot restore the launcher's foreground terminal group: {e}");
        }
    }
}

fn set_foreground_group(group: libc::pid_t) -> io::Result<()> {
    // SAFETY: the sigsets are initialized and used only by these POSIX calls.
    // Block SIGTTOU while claiming the terminal from a background group.
    unsafe {
        let mut blocked = std::mem::zeroed();
        let mut old = std::mem::zeroed();
        libc::sigemptyset(&mut blocked);
        libc::sigaddset(&mut blocked, libc::SIGTTOU);
        if libc::sigprocmask(libc::SIG_BLOCK, &blocked, &mut old) < 0 {
            return Err(io::Error::last_os_error());
        }
        let result = if libc::tcsetpgrp(libc::STDIN_FILENO, group) < 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        };
        libc::sigprocmask(libc::SIG_SETMASK, &old, std::ptr::null_mut());
        result
    }
}

fn stop_attract_child(
    mut child: Child,
    title: &str,
    reason: ExitReason,
) -> io::Result<(ExitStatus, ExitReason)> {
    let group = child.id() as libc::pid_t;
    let stopped = match signal_group(group, libc::SIGTERM) {
        Ok(stopped) => stopped,
        Err(e) => {
            log_warn!("cannot request attract-mode shutdown of {title}: {e}");
            false
        }
    };
    if stopped {
        match reason {
            ExitReason::Idle => log_info!("attract-mode idle timeout: stopping {title}"),
            _ => log_info!("kiosk stop requested: stopping {title}"),
        }
        let requested = Instant::now();
        // Keep the group leader unreaped until all signalling is done. Its PID
        // anchors the group ID even if only a helper survives SIGTERM.
        while group_has_live_processes(group).unwrap_or(true) {
            if requested.elapsed() >= TERMINATION_GRACE {
                match signal_group(group, libc::SIGKILL) {
                    Ok(true) => {
                        log_warn!("{title} exceeded the attract-mode shutdown grace period")
                    }
                    Ok(false) => {}
                    Err(e) => log_warn!("cannot force attract-mode shutdown of {title}: {e}"),
                }
                break;
            }
            thread::sleep(INPUT_INTERVAL);
        }
    }
    let status = child.wait()?;
    let reason = if stopped { reason } else { ExitReason::Game };
    Ok((status, StopSignal::reason(reason)))
}

fn group_has_live_processes(group: libc::pid_t) -> io::Result<bool> {
    for entry in fs::read_dir("/proc")? {
        let entry = entry?;
        if entry.file_name().to_string_lossy().parse::<u32>().is_err() {
            continue;
        }
        let stat = match fs::read(entry.path().join("stat")) {
            Ok(stat) => stat,
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e),
        };
        // /proc/PID/stat starts with PID and a parenthesized name. The next
        // three fields are process state, parent PID and process group ID.
        let stat = String::from_utf8_lossy(&stat);
        if let Some((_, fields)) = stat.rsplit_once(") ") {
            let mut fields = fields.split_whitespace();
            let state = fields.next();
            if !matches!(state, Some("Z" | "X"))
                && fields.nth(1).and_then(|id| id.parse().ok()) == Some(group)
            {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

fn signal_group(group: libc::pid_t, signal: libc::c_int) -> io::Result<bool> {
    // SAFETY: group is the positive PID of the process group created at spawn.
    if unsafe { libc::kill(-group, signal) } == 0 {
        Ok(true)
    } else {
        let error = io::Error::last_os_error();
        if error.raw_os_error() == Some(libc::ESRCH) {
            Ok(false)
        } else {
            Err(error)
        }
    }
}

/// Mode B: replaces this process with the game. Returns only on failure.
///
/// A successful `exec` runs no destructors, so everything that must be
/// released, SDL above all, has to be gone before this is called.
pub fn replace_process(plan: &LaunchPlan) -> io::Error {
    plan.command().exec()
}

/// Describes an abnormal exit for the menu, or `None` for a clean exit.
pub fn describe_exit(status: ExitStatus) -> Option<String> {
    if status.success() {
        None
    } else if let Some(signal) = status.signal() {
        Some(format!("Game stopped by signal {signal}"))
    } else {
        status
            .code()
            .map(|code| format!("Game exited with status {code}"))
    }
}

/// Shell-style exit code for a finished child process.
pub fn exit_code(status: ExitStatus) -> u8 {
    match (status.code(), status.signal()) {
        (Some(code), _) => code as u8,
        (None, Some(signal)) => 128u8.saturating_add(signal as u8),
        (None, None) => 1,
    }
}

fn is_exclusive_device(target: &str) -> bool {
    ["/dev/dri/", "/dev/input/", "/dev/snd/"]
        .iter()
        .any(|prefix| target.starts_with(prefix))
}

/// Lists devices this process still has open that a game will need. A DRM
/// file descriptor left open would keep DRM master away from the game, and
/// on plain ALSA an open sound device would leave it silent.
pub fn held_devices() -> Vec<String> {
    let Ok(entries) = fs::read_dir("/proc/self/fd") else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|entry| fs::read_link(entry.path()).ok())
        .map(|target| target.to_string_lossy().into_owned())
        .filter(|target| is_exclusive_device(target))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attract_shutdown_allows_the_child_to_flush_and_reaps_it() {
        let directory = tempfile::tempdir().unwrap();
        let mut child = Command::new("/bin/sh")
            .args([
                "-c",
                "trap 'printf flushed > state; exit 0' TERM; touch ready; while :; do sleep 1; done",
            ])
            .current_dir(directory.path())
            .process_group(0)
            .spawn()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        let ready = directory.path().join("ready");
        while !ready.exists() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
        if !ready.exists() {
            child.kill().unwrap();
            child.wait().unwrap();
            panic!("test game did not start");
        }
        let (status, reason) = stop_attract_child(child, "test game", ExitReason::Idle).unwrap();
        assert!(reason == ExitReason::Idle && status.success());
        assert_eq!(
            fs::read_to_string(directory.path().join("state")).unwrap(),
            "flushed"
        );
    }
    use std::path::Path;

    fn game(fields: &str) -> Game {
        let text = format!("id = \"g\"\ntitle = \"G\"\nplatform = \"p\"\n{fields}");
        Game::parse(&text, Path::new("/")).unwrap()
    }

    fn args_of(command: &Command) -> Vec<String> {
        command
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn arguments_keep_their_boundaries() {
        let plan = prepare(
            &game(
                r#"
                executable = "/usr/bin/sleep"
                args = ["-L", "a core.so", "Super Mario World.sfc", "", "'quoted' $HOME; rm -rf"]
                "#,
            ),
            None,
        )
        .unwrap();
        let command = plan.command();
        assert_eq!(command.get_program(), "/usr/bin/sleep");
        assert_eq!(
            args_of(&command),
            [
                "-L",
                "a core.so",
                "Super Mario World.sfc",
                "",
                "'quoted' $HOME; rm -rf"
            ]
        );
    }

    #[test]
    fn working_directory_and_environment_are_applied() {
        let plan = prepare(
            &game(
                r#"
                executable = "/usr/bin/sleep"
                working_directory = "/tmp"
                [env]
                KIOSK_MODE = "1"
                ROM_HOME = "{game_dir}roms"
                "#,
            ),
            None,
        )
        .unwrap();
        let command = plan.command();
        assert_eq!(command.get_current_dir(), Some(Path::new("/tmp")));
        let envs: Vec<_> = command
            .get_envs()
            .map(|(name, value)| (name.to_owned(), value.map(OsStr::to_owned)))
            .collect();
        assert_eq!(envs.len(), 2);
        assert_eq!(envs[0].0, "KIOSK_MODE");
        assert_eq!(envs[1].1.as_deref(), Some(OsStr::new("/roms")));
    }

    #[test]
    fn a_missing_rom_is_rejected_before_launch() {
        let error = prepare(
            &game(
                r#"
                executable = "/usr/bin/sleep"
                args = ["-f", "/games/no such rom.sfc"]
                "#,
            ),
            None,
        )
        .unwrap_err();
        assert!(error.contains("/games/no such rom.sfc"), "{error}");
    }

    #[test]
    fn expanded_arguments_are_path_checked() {
        let dir = tempfile::tempdir().unwrap();
        let text = "id = \"g\"\ntitle = \"G\"\nplatform = \"p\"\n\
                    executable = \"/usr/bin/sleep\"\nargs = [\"{game_dir}/rom.bin\"]\n";
        let game = Game::parse(text, dir.path()).unwrap();
        assert!(prepare(&game, None).is_err());
        fs::write(dir.path().join("rom.bin"), "").unwrap();
        let plan = prepare(&game, None).unwrap();
        assert_eq!(plan.args[0], dir.path().join("rom.bin").to_str().unwrap());
    }

    #[test]
    fn path_checking_can_be_disabled_and_ignores_other_arguments() {
        let unchecked = game(
            r#"
            executable = "/usr/bin/sleep"
            args = ["/this/will/be/created"]
            check_paths = false
            "#,
        );
        assert!(prepare(&unchecked, None).is_ok());

        let flags_only = game(
            r#"
            executable = "/usr/bin/sleep"
            args = ["-f", "--opt=/not/checked", "relative/path"]
            "#,
        );
        assert!(prepare(&flags_only, None).is_ok());
    }

    #[test]
    fn missing_executable_and_working_directory_are_reported() {
        let error = prepare(&game("executable = \"/no/such/emulator\"\n"), None).unwrap_err();
        assert!(error.contains("/no/such/emulator"), "{error}");
        let error = prepare(
            &game("executable = \"/usr/bin/sleep\"\nworking_directory = \"/no/such/dir\"\n"),
            None,
        )
        .unwrap_err();
        assert!(error.contains("/no/such/dir"), "{error}");
    }

    #[test]
    fn child_mode_reports_exit_status() {
        let ok = game("executable = \"/usr/bin/sleep\"\nargs = [\"0\"]\n");
        let status = run_child(&prepare(&ok, None).unwrap()).unwrap();
        assert!(status.success());
        assert_eq!(describe_exit(status), None);
        assert_eq!(exit_code(status), 0);

        let failing = game("executable = \"/usr/bin/false\"\n");
        let status = run_child(&prepare(&failing, None).unwrap()).unwrap();
        assert_eq!(describe_exit(status).unwrap(), "Game exited with status 1");
        assert_eq!(exit_code(status), 1);
    }

    #[test]
    fn signals_are_described_with_shell_exit_codes() {
        let killed = ExitStatus::from_raw(11);
        assert_eq!(describe_exit(killed).unwrap(), "Game stopped by signal 11");
        assert_eq!(exit_code(killed), 139);
    }

    #[test]
    fn recognises_devices_a_game_needs() {
        assert!(is_exclusive_device("/dev/dri/card0"));
        assert!(is_exclusive_device("/dev/input/event3"));
        assert!(is_exclusive_device("/dev/snd/pcmC0D0p"));
        assert!(!is_exclusive_device("/dev/null"));
        assert!(!is_exclusive_device("/dev/tty1"));
    }
}

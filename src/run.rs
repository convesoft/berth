//! `berth [-x] [--no-cache] [--] <command>`: wait for a slot, run the command unchanged, return
//! its status.

use crate::cache::{self, EnvChange};
use crate::slots::{self, Outcome};
use crate::{config, launch, project};
use std::io::{self, Write};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::process::{Command, ExitCode, ExitStatus};

/// Exit status of a measurement that does not run (EX_TEMPFAIL).
const BUSY: u8 = 75;
/// Exit status when the command cannot be started.
const CANNOT_RUN: u8 = 127;

// @mara implements REQ-QUEUE-FAILURE
// @mara implements REQ-NESTED-SLOT
// @mara implements REQ-COMMAND
pub fn main(args: &[String]) -> ExitCode {
    let mut exclusive = false;
    let mut no_cache = false;
    let mut rest = args;
    while let Some(first) = rest.first() {
        match first.as_str() {
            "-x" | "--exclusive" => exclusive = true,
            "--no-cache" => no_cache = true,
            "--" => {
                rest = &rest[1..];
                break;
            }
            _ => break,
        }
        rest = &rest[1..];
    }
    if rest.is_empty() {
        return missing_command();
    }
    let argv = rest;
    let no_cache = cache::no_cache_requested(no_cache);
    // Without a slot of its own berth adds no caches (a nested call inherits those of the outer
    // one), but it still takes them away when asked to.
    let direct_env = if no_cache {
        cache::without_caches()
    } else {
        Vec::new()
    };
    if std::env::var_os("BERTH_BYPASS").is_some_and(|v| v == "1") {
        return exec_directly(argv, &direct_env);
    }
    if let Some(holder) = slots::holder() {
        if exclusive && !holder.exclusive {
            note(&format!(
                "inside the shared slot of berth pid {}: running, but not exclusively",
                holder.pid
            ));
        }
        return exec_directly(argv, &direct_env);
    }
    let cfg = match config::load().map_err(|e| one_line(&e)) {
        Ok(cfg) => cfg,
        Err(e) if exclusive => {
            note(&format!(
                "invalid configuration: {e}; an exclusive command does not run unguarded"
            ));
            return ExitCode::from(BUSY);
        }
        Err(e) => {
            note(&format!(
                "invalid configuration: {e}; running the command directly"
            ));
            return exec_directly(argv, &direct_env);
        }
    };

    signals::install();
    let line = slots::command_line(argv);
    let ticket = match slots::acquire(&cfg, exclusive, &line, &mut signals::sleep) {
        Outcome::Run(ticket) => Some(ticket),
        Outcome::Busy => {
            note("machine busy, retry later");
            return ExitCode::from(BUSY);
        }
        Outcome::Interrupted(signal) => return ExitCode::from(128 + signal as u8),
        Outcome::Failed(why) if exclusive => {
            note(&format!(
                "{why}; an exclusive command does not run unguarded"
            ));
            return ExitCode::from(BUSY);
        }
        Outcome::Failed(why) => {
            note(&format!("{why}; running without a slot"));
            None
        }
    };

    let cwd = std::env::current_dir().unwrap_or_default();
    let project = project::of_dir(&cfg, &cwd);
    let mut command = launch::command(&cfg, &project, argv);
    // After `launch::command`, which moved berth into the command's scope: a cache server
    // started here lives in the project's slice. Without a slot berth has reported a problem
    // with the runtime directory already, where the cache's socket lives too.
    let cache_env = if no_cache {
        cache::without_caches()
    } else {
        cache::with_caches(&cfg, &project, ticket.is_some())
    };
    apply(&mut command, &cache_env);
    match &ticket {
        Some(ticket) => command.env(slots::SLOT_ENV, ticket.name()),
        None => command.env_remove(slots::SLOT_ENV),
    };
    let status = match command.spawn() {
        Ok(child) => signals::wait(child),
        Err(e) => {
            drop(ticket);
            note(&format!("cannot run {}: {e}", argv[0]));
            return ExitCode::from(CANNOT_RUN);
        }
    };
    drop(ticket);
    match status {
        Ok(status) => exit_code(status),
        Err(e) => {
            note(&format!("lost the status of {}: {e}", argv[0]));
            ExitCode::FAILURE
        }
    }
}

/// Replaces `berth` by the command, for the cases without a slot to hold: nothing of `berth`
/// stays between the caller and the command.
fn exec_directly(argv: &[String], env: &[EnvChange]) -> ExitCode {
    let mut command = Command::new(&argv[0]);
    command.args(&argv[1..]);
    apply(&mut command, env);
    let e = command.exec();
    note(&format!("cannot run {}: {e}", argv[0]));
    ExitCode::from(CANNOT_RUN)
}

fn apply(command: &mut Command, env: &[EnvChange]) {
    for (name, value) in env {
        match value {
            Some(value) => command.env(name, value),
            None => command.env_remove(name),
        };
    }
}

/// A command line with an argument that is not UTF-8. The queue, the scope and the hook work on
/// strings, so such a command runs directly, as if bypassed; a measurement does not run.
pub fn without_utf8(args: &[std::ffi::OsString]) -> ExitCode {
    let mut exclusive = false;
    let mut no_cache = false;
    let mut rest = args;
    while let Some(first) = rest.first() {
        match first.to_str() {
            Some("-x" | "--exclusive") => exclusive = true,
            Some("--no-cache") => no_cache = true,
            Some("--") => {
                rest = &rest[1..];
                break;
            }
            _ => break,
        }
        rest = &rest[1..];
    }
    let Some(program) = rest.first() else {
        return missing_command();
    };
    if exclusive && std::env::var_os("BERTH_BYPASS").is_none_or(|v| v != "1") {
        note("exclusive: an argument is not valid UTF-8, so the command cannot be queued");
        return ExitCode::from(BUSY);
    }
    note("an argument is not valid UTF-8: running the command directly");
    let mut command = Command::new(program);
    command.args(&rest[1..]);
    if cache::no_cache_requested(no_cache) {
        apply(&mut command, &cache::without_caches());
    }
    let e = command.exec();
    note(&format!("cannot run {}: {e}", program.to_string_lossy()));
    ExitCode::from(CANNOT_RUN)
}

fn missing_command() -> ExitCode {
    let _ = writeln!(
        io::stderr(),
        "berth: no command given\n  berth cargo test\n  berth --exclusive cargo bench\nRun berth --help for options."
    );
    ExitCode::from(2)
}

fn exit_code(status: ExitStatus) -> ExitCode {
    match (status.code(), status.signal()) {
        (Some(code), _) => ExitCode::from(code as u8),
        (None, Some(signal)) => ExitCode::from(128u8.wrapping_add(signal as u8)),
        (None, None) => ExitCode::FAILURE,
    }
}

/// Prints a line of `berth` itself on stderr. A failed write must not fail the command.
pub fn note(message: &str) {
    let _ = writeln!(io::stderr().lock(), "berth: {message}");
}

/// A multi-line error (TOML errors quote the offending line) as one line, without the quote.
pub fn one_line(text: &str) -> String {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.contains('|'))
        .collect::<Vec<_>>()
        .join(": ")
}

/// SIGINT, SIGTERM, SIGHUP and SIGQUIT: while `berth` waits in the queue they end the wait; once
/// the command runs they are passed on to it. Handlers rather than a blocked signal mask, because
/// child processes inherit the mask but not the handlers.
mod signals {
    use std::ffi::c_void;
    use std::io;
    use std::process::{Child, ExitStatus};
    use std::ptr;
    use std::sync::atomic::{AtomicI32, Ordering::SeqCst};
    use std::time::Duration;

    const PASSED_ON: [libc::c_int; 4] = [libc::SIGINT, libc::SIGTERM, libc::SIGHUP, libc::SIGQUIT];

    /// The running command, 0 before it starts and once it has exited.
    static CHILD: AtomicI32 = AtomicI32::new(0);
    /// A signal that arrived while no command ran.
    static PENDING: AtomicI32 = AtomicI32::new(0);

    pub fn install() {
        for signal in PASSED_ON {
            // An ignored signal stays ignored, for `berth` and for the command, as without `berth`.
            if ignored(signal) {
                continue;
            }
            unsafe {
                let mut action: libc::sigaction = std::mem::zeroed();
                action.sa_sigaction = on_signal
                    as extern "C" fn(libc::c_int, *mut libc::siginfo_t, *mut c_void)
                    as usize;
                action.sa_flags = libc::SA_SIGINFO | libc::SA_RESTART;
                libc::sigemptyset(&mut action.sa_mask);
                libc::sigaction(signal, &action, ptr::null_mut());
            }
        }
        // With SIGCHLD ignored the kernel reaps the command, and its exit status is lost.
        if ignored(libc::SIGCHLD) {
            unsafe { libc::signal(libc::SIGCHLD, libc::SIG_DFL) };
        }
    }

    fn ignored(signal: libc::c_int) -> bool {
        unsafe {
            let mut current: libc::sigaction = std::mem::zeroed();
            libc::sigaction(signal, ptr::null(), &mut current) == 0
                && current.sa_sigaction == libc::SIG_IGN
        }
    }

    // @mara implements REQ-SIGNALS
    extern "C" fn on_signal(signal: libc::c_int, info: *mut libc::siginfo_t, _: *mut c_void) {
        let child = CHILD.load(SeqCst);
        if child <= 0 {
            PENDING.store(signal, SeqCst);
            return;
        }
        // The terminal sends ^C, ^\ and hangups to its whole foreground process group: when the
        // command is in ours, it has this signal already.
        let from_terminal = !info.is_null() && unsafe { (*info).si_code } == libc::SI_KERNEL;
        if from_terminal && unsafe { libc::getpgid(child) == libc::getpgrp() } {
            return;
        }
        unsafe { libc::kill(child, signal) };
    }

    // @mara implements REQ-SIGNALS
    /// Sleeps for `duration`, or less when a signal arrives; returns that signal.
    pub fn sleep(duration: Duration) -> Option<i32> {
        let pending = PENDING.swap(0, SeqCst);
        if pending != 0 {
            return Some(pending);
        }
        let time = libc::timespec {
            tv_sec: duration.as_secs() as libc::time_t,
            tv_nsec: duration.subsec_nanos() as libc::c_long,
        };
        // Unlike std::thread::sleep, nanosleep returns as soon as a handler has run.
        unsafe { libc::nanosleep(&time, ptr::null_mut()) };
        match PENDING.swap(0, SeqCst) {
            0 => None,
            signal => Some(signal),
        }
    }

    /// Waits for the command to exit, passing on the signals that `berth` receives meanwhile.
    pub fn wait(mut child: Child) -> io::Result<ExitStatus> {
        let pid = child.id() as libc::pid_t;
        CHILD.store(pid, SeqCst);
        // The handler leaves a signal here only while CHILD was 0, so each one goes on once.
        let early = PENDING.swap(0, SeqCst);
        if early != 0 {
            unsafe { libc::kill(pid, early) };
        }
        // Wait without reaping: until CHILD is cleared, the pid must not be reused by another
        // process that the handler could signal.
        loop {
            let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
            let waited = unsafe {
                libc::waitid(
                    libc::P_PID,
                    pid as libc::id_t,
                    &mut info,
                    libc::WEXITED | libc::WNOWAIT,
                )
            };
            if waited == 0 || io::Error::last_os_error().kind() != io::ErrorKind::Interrupted {
                break;
            }
        }
        CHILD.store(0, SeqCst);
        child.wait()
    }
}

#[cfg(test)]
mod tests {
    use super::one_line;

    #[test]
    fn toml_errors_fit_on_one_line() {
        let text = "/x/config.toml: TOML parse error at line 1, column 9\n  |\n1 | slots = \"x\"\n  |         ^^^\ninvalid type: string \"x\", expected u32\n";
        assert_eq!(
            one_line(text),
            "/x/config.toml: TOML parse error at line 1, column 9: invalid type: string \"x\", expected u32"
        );
    }
}

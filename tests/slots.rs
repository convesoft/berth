//! Slots, the queue, exclusive mode and transparency, with the real binary, real locks and tiny
//! commands. Every test has its own runtime directory, configuration and slice name, and asserts
//! on order and state rather than on timings, since other work loads the machine meanwhile.

mod common;

use common::require_user_bus;
use std::collections::HashMap;
use std::ffi::OsStr;
use std::fs;
use std::io::Write;
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

const BERTH: &str = env!("CARGO_BIN_EXE_berth");
/// Upper bound for anything a test waits for; reached only when something is broken.
const PATIENCE: Duration = Duration::from_secs(30);

/// A test's own directory: configuration, runtime directory, log, gates and the output of the
/// `berth` processes it starts in the background.
struct Env {
    dir: PathBuf,
    slice: String,
    children: HashMap<String, Child>,
}

impl Env {
    fn new(config: &str) -> Env {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let n = COUNT.fetch_add(1, Ordering::SeqCst);
        let pid = std::process::id();
        let dir = std::env::temp_dir().join(format!("berth-test-{pid}-{n}"));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("run")).unwrap();
        // Commands of the test loop only while this file exists, so none outlives the test.
        fs::write(dir.join("alive"), "").unwrap();
        // Once commands run in systemd scopes, they do so in a slice of this test alone.
        let slice = format!("berthtest{pid}n{n}");
        let env = Env {
            dir,
            slice,
            children: HashMap::new(),
        };
        env.configure(config);
        env
    }

    fn configure(&self, config: &str) {
        let text = format!("slice = \"{}\"\nnest_under = []\n{config}", self.slice);
        fs::write(self.dir.join("config.toml"), text).unwrap();
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }

    fn slots_dir(&self) -> PathBuf {
        self.path("run/slots")
    }

    fn berth(&self, args: &[&str]) -> Command {
        let mut command = Command::new(BERTH);
        command
            .args(args)
            .current_dir(&self.dir)
            .env("BERTH_CONFIG", self.path("config.toml"))
            .env("BERTH_RUNTIME_DIR", self.path("run"))
            .env_remove("BERTH_SLOT")
            .env_remove("BERTH_BYPASS");
        command
    }

    fn output(&self, args: &[&str]) -> Output {
        self.berth(args).stdin(Stdio::null()).output().unwrap()
    }

    /// Starts `berth args` in the background; its stdout and stderr go to `<name>.out` and
    /// `<name>.err`. Returns the pid of `berth`.
    fn spawn(&mut self, name: &str, args: &[&str]) -> u32 {
        let mut command = self.berth(args);
        self.spawn_command(name, &mut command)
    }

    fn spawn_command(&mut self, name: &str, command: &mut Command) -> u32 {
        let out = fs::File::create(self.path(&format!("{name}.out"))).unwrap();
        let err = fs::File::create(self.path(&format!("{name}.err"))).unwrap();
        let child = command
            .stdin(Stdio::null())
            .stdout(out)
            .stderr(err)
            .spawn()
            .unwrap();
        let pid = child.id();
        self.children.insert(name.to_string(), child);
        pid
    }

    /// Starts a command that logs its start, runs until `release(name)`, then logs its end.
    fn spawn_holder(&mut self, name: &str, berth_args: &[&str]) -> u32 {
        let script = format!(
            "echo start {name} >> log; {}; echo end {name} >> log",
            gate_loop(&format!("gate.{name}"))
        );
        let mut args = berth_args.to_vec();
        args.extend(["sh", "-c", &script]);
        self.spawn(name, &args)
    }

    /// Starts a command that only logs that it ran.
    fn spawn_logger(&mut self, name: &str, berth_args: &[&str]) -> u32 {
        let script = format!("echo start {name} >> log; echo end {name} >> log");
        let mut args = berth_args.to_vec();
        args.extend(["sh", "-c", &script]);
        self.spawn(name, &args)
    }

    fn release(&self, name: &str) {
        fs::write(self.path(&format!("gate.{name}")), "").unwrap();
    }

    fn read(&self, name: &str) -> String {
        fs::read_to_string(self.path(name)).unwrap_or_default()
    }

    fn stderr(&self, name: &str) -> String {
        self.read(&format!("{name}.err"))
    }

    fn log(&self) -> Vec<String> {
        self.read("log").lines().map(str::to_string).collect()
    }

    fn logged(&self, line: &str) -> bool {
        self.log().iter().any(|l| l == line)
    }

    fn index(&self, line: &str) -> usize {
        let log = self.log();
        log.iter()
            .position(|l| l == line)
            .unwrap_or_else(|| panic!("{line:?} not in log {log:?}"))
    }

    fn wait_until(&self, what: &str, condition: impl Fn() -> bool) {
        let deadline = Instant::now() + PATIENCE;
        while !condition() {
            if Instant::now() > deadline {
                panic!("timed out waiting until {what}; log: {:?}", self.log());
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn wait_started(&self, name: &str) {
        let line = format!("start {name}");
        self.wait_until(&line.clone(), || self.logged(&line));
    }

    fn wait_stderr(&self, name: &str, text: &str) {
        self.wait_until(&format!("{name} prints {text:?}"), || {
            self.stderr(name).contains(text)
        });
    }

    fn wait_exit(&mut self, name: &str) -> ExitStatus {
        let child = self.children.get_mut(name).unwrap();
        let deadline = Instant::now() + PATIENCE;
        loop {
            if let Some(status) = child.try_wait().unwrap() {
                return status;
            }
            if Instant::now() > deadline {
                panic!("{name} did not exit; stderr: {}", self.stderr(name));
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Holds the queue mutex until the file is dropped, so that no `berth` can start waiting,
    /// take a slot or give up meanwhile.
    fn hold_queue(&self) -> fs::File {
        fs::create_dir_all(self.slots_dir()).unwrap();
        let file = fs::File::create(self.slots_dir().join("lock")).unwrap();
        assert_eq!(unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) }, 0);
        file
    }

    /// Stops the `berth` started as `name` while it tries to take the queue mutex, which the test
    /// holds. Stopped there, it cannot give up on the mutex, however slowly the test goes on.
    /// Returns whether that worked before `berth` gave up and ran its command without a slot.
    fn stop_at_mutex(&self, name: &str) -> bool {
        let pid = self.children[name].id();
        let lock = self.slots_dir().join("lock").canonicalize().unwrap();
        // The directory is unreadable once berth has exited.
        let at_mutex = || {
            fs::read_dir(format!("/proc/{pid}/fd")).is_ok_and(|fds| {
                fds.flatten()
                    .any(|fd| fs::read_link(fd.path()).is_ok_and(|to| to == lock))
            })
        };
        let too_late = || self.stderr(name).contains("running without one");
        self.wait_until("berth stops at the queue mutex", || {
            if !at_mutex() {
                return too_late();
            }
            kill(pid, libc::SIGSTOP);
            self.wait_until("berth is stopped", || {
                let stat = fs::read_to_string(format!("/proc/{pid}/stat")).unwrap();
                let state = stat.rsplit(") ").next().unwrap();
                state.starts_with(['T', 'Z'])
            });
            if !at_mutex() {
                kill(pid, libc::SIGCONT);
                return too_late();
            }
            true
        });
        !too_late()
    }

    /// Tickets in the queue directory, live or not.
    fn ticket_files(&self) -> Vec<String> {
        let Ok(dir) = fs::read_dir(self.slots_dir()) else {
            return Vec::new();
        };
        let mut names: Vec<String> = dir
            .filter_map(|e| e.ok()?.file_name().into_string().ok())
            .filter(|n| n.contains('-'))
            .collect();
        names.sort();
        names
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        let _ = fs::remove_file(self.path("alive"));
        for child in self.children.values_mut() {
            let _ = child.kill();
            let _ = child.wait();
        }
        let _ = Command::new("systemctl")
            .args(["--user", "stop", &format!("{}.slice", self.slice)])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        for dir in [self.path("run"), self.slots_dir()] {
            let _ = fs::set_permissions(&dir, fs::Permissions::from_mode(0o755));
        }
        let _ = fs::remove_dir_all(&self.dir);
    }
}

/// A shell loop that ends when `gate` appears, when the test ends, or after a minute.
fn gate_loop(gate: &str) -> String {
    format!(
        "i=0; while [ ! -e {gate} ] && [ -e alive ] && [ $i -lt 600 ]; do sleep 0.1; i=$((i+1)); done"
    )
}

fn stderr_lines(text: &str) -> Vec<&str> {
    text.lines().filter(|l| l.starts_with("berth:")).collect()
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn kill(pid: u32, signal: i32) {
    assert_eq!(unsafe { libc::kill(pid as libc::pid_t, signal) }, 0);
}

// @mara verifies REQ-QUEUE-ORDER
#[test]
fn at_most_slots_commands_run_at_once() {
    let mut env = Env::new("slots = 2\nwait_shared_secs = 120\n");
    let names: Vec<String> = (0..6).map(|i| format!("c{i}")).collect();
    let script = |name: &str| {
        format!(
            "echo start {name} >> log; {}; sleep 0.2; echo end {name} >> log",
            gate_loop("go")
        )
    };
    for name in &names {
        env.spawn(name, &["sh", "-c", &script(name)]);
    }
    env.wait_until("two run and four wait", || {
        let waiting = names
            .iter()
            .filter(|n| env.stderr(n).contains("waiting for a slot"))
            .count();
        let started = env.log().iter().filter(|l| l.starts_with("start")).count();
        waiting == 4 && started == 2
    });
    fs::write(env.path("go"), "").unwrap();
    for name in &names {
        assert!(env.wait_exit(name).success());
    }
    let log = env.log();
    let (mut running, mut most) = (0, 0);
    for line in &log {
        if line.starts_with("start") {
            running += 1;
            most = most.max(running);
        } else {
            running -= 1;
        }
    }
    assert_eq!(log.len(), 12, "{log:?}");
    assert_eq!(most, 2, "{log:?}");
}

// @mara verifies REQ-QUEUE-ORDER
/// Many processes enter, poll and leave the queue at once, so decisions made without the queue
/// mutex collide. The order of the log proves an overlap: a command logs its start after `berth`
/// got its slot and its end before `berth` gives the slot up, and appends to one file are ordered.
/// Two commands that overlap in the log therefore held their slots at the same time, however
/// slowly the machine runs them.
#[test]
fn a_crowd_of_commands_never_exceeds_the_slots_or_overlaps_a_measurement() {
    const COMMANDS: usize = 100;
    const CALLERS: usize = 24;
    const SLOTS: usize = 3;
    let exclusive = |i: usize| i % 7 == 3;
    // A broken queue can leave commands waiting for good. A healthy one runs all of them in a
    // small part of this limit, which each command has to itself.
    let limit = PATIENCE.as_secs();
    let env = Env::new(&format!(
        "slots = {SLOTS}\nwait_shared_secs = {limit}\nwait_exclusive_secs = {limit}\n"
    ));
    // Without `busctl` on its PATH berth starts the command at once, outside a scope.
    let no_busctl = env.path("empty-bin");
    fs::create_dir(&no_busctl).unwrap();
    let path = std::env::var_os("PATH").unwrap();
    let script = r#"PATH=$TEST_PATH; echo "start $1" >> log && sleep "$2" && echo "end $1" >> log"#;

    let next = AtomicUsize::new(0);
    let failed = AtomicBool::new(false);
    let failures = Mutex::new(Vec::new());
    std::thread::scope(|scope| {
        for _ in 0..CALLERS {
            scope.spawn(|| {
                // The first failure ends the test, so that waits up to the limit do not add up.
                while !failed.load(Ordering::SeqCst) {
                    let i = next.fetch_add(1, Ordering::SeqCst);
                    if i >= COMMANDS {
                        break;
                    }
                    let (id, pause) = (i.to_string(), format!("0.0{}", 10 + i * 11 % 31));
                    let mut args = if exclusive(i) { vec!["-x"] } else { vec![] };
                    args.extend(["/bin/sh", "-c", script, "sh", &id, &pause]);
                    let out = env
                        .berth(&args)
                        .env("PATH", &no_busctl)
                        .env("TEST_PATH", &path)
                        .stdin(Stdio::null())
                        .output()
                        .unwrap();
                    let stderr = text(&out.stderr);
                    let no_slot = ["running without one", "running without a slot"]
                        .iter()
                        .any(|message| stderr.contains(message));
                    if no_slot || !out.status.success() {
                        failed.store(true, Ordering::SeqCst);
                        failures
                            .lock()
                            .unwrap()
                            .push(format!("command {i}, {}: {stderr}", out.status));
                    }
                }
            });
        }
    });

    let log = env.log();
    let what = |i: usize| format!("{i} ({})", if exclusive(i) { "-x" } else { "shared" });
    let (mut started, mut ended) = (Vec::new(), Vec::new());
    let mut running: Vec<usize> = Vec::new();
    let mut overlaps = Vec::new();
    for (n, line) in log.iter().enumerate() {
        let (event, id) = line.split_once(' ').unwrap();
        let id: usize = id.parse().unwrap();
        if event == "end" {
            running.retain(|&r| r != id);
            ended.push(id);
            continue;
        }
        let allowed = if exclusive(id) {
            running.is_empty()
        } else {
            running.len() < SLOTS && !running.iter().any(|&r| exclusive(r))
        };
        if !allowed {
            let others: Vec<String> = running.iter().map(|&r| what(r)).collect();
            overlaps.push(format!(
                "log line {}: {} started while these ran: {}",
                n + 1,
                what(id),
                others.join(", ")
            ));
        }
        running.push(id);
        started.push(id);
    }
    // A command that ran without a slot may overlap others, so its failure comes first.
    let failures = failures.into_inner().unwrap();
    assert!(
        failures.is_empty(),
        "commands failed or got no slot (wait limit {limit}s):\n{}\nfirst overlap: {:?}",
        failures.join("\n"),
        overlaps.first()
    );
    assert!(overlaps.is_empty(), "{}", overlaps.join("\n"));
    started.sort_unstable();
    ended.sort_unstable();
    let all: Vec<usize> = (0..COMMANDS).collect();
    assert_eq!(started, all, "every command starts once");
    assert_eq!(ended, all, "every command ends once");
}

// @mara verifies REQ-NESTED-SLOT
#[test]
fn stale_or_forged_slot_names_grant_nothing() {
    let mut env = Env::new("slots = 1\nwait_shared_secs = 120\n");
    let out = env.output(&["sh", "-c", "echo $BERTH_SLOT"]);
    let stale = text(&out.stdout).trim().to_string();
    env.spawn_holder("h", &[]);
    env.wait_started("h");
    let h_slot = env.ticket_files().pop().unwrap();
    env.spawn_holder("x", &["-x"]);
    env.wait_stderr("x", "exclusive: waiting");
    let x_slot = env
        .ticket_files()
        .into_iter()
        .find(|n| *n != h_slot)
        .unwrap();
    // A finished command's slot, a waiting ticket, nonsense and a path out of the queue.
    for (i, value) in [stale.as_str(), &x_slot, "1-1", "../../alive", ""]
        .into_iter()
        .enumerate()
    {
        let name = format!("w{i}");
        let mut command = env.berth(&["true"]);
        command.env("BERTH_SLOT", value);
        env.spawn_command(&name, &mut command);
        env.wait_stderr(&name, "waiting for a slot");
    }
    env.release("h");
    env.wait_started("x");
    env.release("x");
    for i in 0..5 {
        assert!(env.wait_exit(&format!("w{i}")).success());
    }
}

// @mara verifies REQ-QUEUE-ORDER
#[test]
fn exclusive_waits_for_running_commands_holds_back_later_ones_and_overtakes_earlier_ones() {
    let mut env = Env::new("slots = 2\nwait_shared_secs = 120\nwait_exclusive_secs = 120\n");
    env.spawn_holder("h1", &[]);
    env.spawn_holder("h2", &[]);
    env.wait_started("h1");
    env.wait_started("h2");
    env.spawn_logger("early", &[]);
    env.wait_stderr("early", "position 1 in the queue");
    env.spawn_holder("x", &["--exclusive"]);
    env.wait_stderr("x", "exclusive: waiting for 2 running commands to finish");
    env.wait_stderr(
        "early",
        "position 2 in the queue, behind an exclusive command",
    );
    env.spawn_logger("late", &[]);
    env.wait_stderr("late", "position 3 in the queue");

    env.release("h1");
    env.wait_stderr("x", "exclusive: waiting for 1 running command to finish");
    // A slot is free now, yet a new shared command waits behind the measurement.
    env.spawn_logger("later", &[]);
    env.wait_stderr("later", "behind an exclusive command");

    env.release("h2");
    env.wait_started("x");
    env.spawn_logger("during", &[]);
    env.wait_stderr("during", "behind an exclusive command");
    env.release("x");
    for name in ["early", "late", "later", "during", "x", "h1", "h2"] {
        assert!(env.wait_exit(name).success(), "{name}");
    }
    let x_start = env.index("start x");
    assert!(x_start > env.index("end h1"));
    assert!(x_start > env.index("end h2"));
    let x_end = env.index("end x");
    for name in ["early", "late", "later", "during"] {
        assert!(env.index(&format!("start {name}")) > x_end, "{name}");
    }
}

// @mara verifies REQ-QUEUE-ORDER
#[test]
fn exclusive_commands_run_one_after_another_in_arrival_order() {
    let mut env = Env::new("slots = 2\nwait_shared_secs = 120\nwait_exclusive_secs = 120\n");
    env.spawn_holder("h", &[]);
    env.wait_started("h");
    env.spawn_holder("x1", &["-x"]);
    env.wait_stderr("x1", "exclusive: waiting for 1 running command");
    env.spawn_holder("x2", &["-x"]);
    env.wait_stderr("x2", "exclusive: waiting, position 2 in the queue");
    env.spawn_logger("s", &[]);
    env.wait_stderr("s", "position 3 in the queue");
    env.release("h");
    env.wait_started("x1");
    env.wait_stderr("x2", "exclusive: waiting for 1 running command");
    env.release("x1");
    env.wait_started("x2");
    env.release("x2");
    assert!(env.wait_exit("s").success());
    let starts: Vec<String> = env
        .log()
        .into_iter()
        .filter(|l| l.starts_with("start"))
        .collect();
    assert_eq!(starts, ["start h", "start x1", "start x2", "start s"]);
    assert!(env.index("start x2") > env.index("end x1"));
}

// @mara verifies REQ-QUEUE-FAILURE
#[test]
fn shared_command_runs_anyway_after_the_wait_limit_even_behind_a_measurement() {
    let mut env = Env::new("slots = 1\nwait_shared_secs = 1\n");
    for (holder, berth_args) in [("h", &[][..]), ("x", &["-x"][..])] {
        env.spawn_holder(holder, berth_args);
        env.wait_started(holder);
        let waiter = format!("w{holder}");
        env.spawn_logger(&waiter, &[]);
        assert!(env.wait_exit(&waiter).success());
        assert!(env.logged(&format!("end {waiter}")));
        let stderr = env.stderr(&waiter);
        assert!(
            stderr.contains("for a slot (wait_shared_secs); running without one"),
            "{stderr}"
        );
        assert!(!env.logged(&format!("end {holder}")));
        env.release(holder);
        assert!(env.wait_exit(holder).success());
    }
}

// @mara verifies REQ-QUEUE-ORDER
#[test]
fn a_measurement_does_not_wait_for_commands_outside_the_queue() {
    let mut env = Env::new("slots = 1\nwait_exclusive_secs = 120\n");
    let mutex = env.hold_queue();
    env.spawn_holder("failed", &[]);
    env.wait_started("failed");
    drop(mutex);
    let stderr = env.stderr("failed");
    assert!(stderr.contains("running without a slot"), "{stderr}");

    let script = format!(
        "echo start bypass >> log; {}; echo end bypass >> log",
        gate_loop("gate.bypass")
    );
    let mut command = env.berth(&["sh", "-c", &script]);
    command.env("BERTH_BYPASS", "1");
    env.spawn_command("bypass", &mut command);
    env.wait_started("bypass");

    let script = format!(
        "echo start bytes >> log; {}; echo end bytes >> log",
        gate_loop("gate.bytes")
    );
    let mut command = env.berth(&["sh", "-c", &script]);
    command.arg(OsStr::from_bytes(b"\xff"));
    env.spawn_command("bytes", &mut command);
    env.wait_started("bytes");

    let out = env.output(&["-x", "true"]);
    assert!(out.status.success(), "{}", text(&out.stderr));
    for name in ["failed", "bypass", "bytes"] {
        assert!(!env.logged(&format!("end {name}")));
        env.release(name);
        assert!(env.wait_exit(name).success());
    }
}

/// A measurement in `env` refuses to run, because it cannot read the ticket `name`.
fn assert_refused_for_ticket(env: &Env, out: &Output, name: &str) {
    let stderr = text(&out.stderr);
    assert_eq!(out.status.code(), Some(75), "{stderr}");
    let ticket = env.slots_dir().join(name);
    let start = format!("berth: cannot read {}: ", ticket.display());
    assert!(stderr.starts_with(&start), "{stderr}");
    assert!(
        stderr.ends_with("; an exclusive command does not run unguarded\n"),
        "{stderr}"
    );
    assert_eq!(stderr.lines().count(), 1, "{stderr}");
    assert!(!env.path("ran").exists());
}

// @mara verifies REQ-QUEUE-ORDER
#[test]
fn a_measurement_without_descriptors_for_the_tickets_does_not_run() {
    let mut env = Env::new("slots = 2\n");
    env.spawn_holder("h", &[]);
    env.wait_started("h");
    let mut command = env.berth(&["-x", "touch", "ran"]);
    // Enough for the standard streams, the queue mutex and the directory, but for no ticket.
    let limit = libc::rlimit {
        rlim_cur: 5,
        rlim_max: 5,
    };
    unsafe {
        command.pre_exec(move || {
            // Those two descriptors must be free, whatever the test inherited.
            for fd in [3, 4] {
                libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC);
            }
            match libc::setrlimit(libc::RLIMIT_NOFILE, &limit) {
                0 => Ok(()),
                _ => Err(std::io::Error::last_os_error()),
            }
        });
    }
    let out = command.stdin(Stdio::null()).output().unwrap();
    assert_refused_for_ticket(&env, &out, &env.ticket_files()[0]);
    assert!(!env.logged("end h"));
    env.release("h");
    assert!(env.wait_exit("h").success());
}

/// Root can read any file.
mod needs_non_root {
    use super::*;

    // @mara verifies REQ-QUEUE-ORDER
    #[test]
    fn a_measurement_waits_for_a_command_with_an_unusual_umask() {
        require_non_root();
        let mut env = Env::new("slots = 2\nwait_exclusive_secs = 1\n");
        // Only the ticket is created under the umask.
        drop(env.hold_queue());
        fs::write(env.path("log"), "").unwrap();
        let script = format!("echo start h >> log; {}", gate_loop("gate.h"));
        let mut command = env.berth(&["sh", "-c", &script]);
        unsafe {
            command.pre_exec(|| {
                libc::umask(0o477);
                Ok(())
            });
        }
        env.spawn_command("h", &mut command);
        env.wait_started("h");
        // Readable for berth, but not for other users, since it holds the command line.
        let ticket = env.slots_dir().join(&env.ticket_files()[0]);
        let mode = fs::metadata(ticket).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);

        let out = env.output(&["-x", "touch", "ran"]);
        let stderr = text(&out.stderr);
        assert_eq!(out.status.code(), Some(75), "{stderr}");
        assert!(
            stderr.contains("waiting for 1 running command to finish"),
            "{stderr}"
        );
        assert!(!env.path("ran").exists());

        env.release("h");
        assert!(env.wait_exit("h").success());
        assert!(env.output(&["-x", "true"]).status.success());
    }

    // @mara verifies REQ-QUEUE-ORDER
    #[test]
    fn a_measurement_does_not_start_beside_a_ticket_it_cannot_read() {
        require_non_root();
        let mut env = Env::new("slots = 2\nwait_exclusive_secs = 120\n");
        env.spawn_holder("hidden", &[]);
        env.wait_started("hidden");
        let name = env.ticket_files().remove(0);
        let hide = fs::Permissions::from_mode(0o000);
        fs::set_permissions(env.slots_dir().join(&name), hide).unwrap();

        let out = env.output(&["-x", "touch", "ran"]);
        assert_refused_for_ticket(&env, &out, &name);
        assert!(env.output(&["true"]).status.success());

        // Also when it had to wait for another command first.
        env.spawn_holder("seen", &[]);
        env.wait_started("seen");
        env.spawn("x", &["-x", "touch", "ran"]);
        env.wait_stderr("x", "waiting for 1 running command to finish");
        env.release("seen");
        assert_eq!(env.wait_exit("x").code(), Some(75));
        assert!(env.stderr("x").contains(&name), "{}", env.stderr("x"));
        assert!(!env.path("ran").exists());

        env.release("hidden");
        assert!(env.wait_exit("hidden").success());
        assert!(env.output(&["-x", "true"]).status.success());
    }
}

// @mara verifies REQ-QUEUE-FAILURE
#[test]
fn exclusive_command_gives_up_after_its_wait_limit_without_running() {
    let mut env = Env::new("slots = 1\nwait_exclusive_secs = 1\n");
    env.spawn_holder("h", &[]);
    env.wait_started("h");
    let out = env.output(&["-x", "sh", "-c", "touch ran"]);
    let stderr = text(&out.stderr);
    assert_eq!(out.status.code(), Some(75), "{stderr}");
    assert_eq!(
        stderr_lines(&stderr).last(),
        Some(&"berth: machine busy, retry later")
    );
    assert!(!env.path("ran").exists());
    assert_eq!(
        env.ticket_files().len(),
        1,
        "only the holder's ticket is left"
    );
    env.release("h");
}

// @mara verifies REQ-SLOT-RELEASE
#[test]
fn killed_waiter_leaves_the_queue() {
    let mut env = Env::new("slots = 1\nwait_shared_secs = 120\n");
    env.spawn_holder("h", &[]);
    env.wait_started("h");
    let a = env.spawn_logger("a", &[]);
    env.wait_stderr("a", "position 1 in the queue");
    env.spawn_logger("b", &[]);
    env.wait_stderr("b", "position 2 in the queue");
    kill(a, libc::SIGKILL);
    env.wait_stderr("b", "position 1 in the queue");
    env.release("h");
    assert!(env.wait_exit("b").success());
    assert!(!env.logged("start a"));
}

fn read_only(path: &Path) {
    let mode = if path.is_dir() { 0o555 } else { 0o444 };
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}

/// Makes the queue directory read-only, as the Codex sandbox does: files that exist can still
/// be opened for reading and locked, but nothing can be created or written.
fn make_runtime_read_only(env: &Env) {
    for item in fs::read_dir(env.slots_dir()).unwrap() {
        read_only(&item.unwrap().path());
    }
    read_only(&env.slots_dir());
    read_only(&env.path("run"));
}

fn require_non_root() {
    assert_ne!(
        unsafe { libc::geteuid() },
        0,
        "this test needs a user other than root"
    );
}

// @mara verifies REQ-QUEUE-FAILURE
#[test]
fn invalid_configuration_fails_open_for_shared_and_refuses_exclusive() {
    for config in ["slots = \"many\"\n", "slots = 0\n", "no_such_key = 1\n"] {
        let env = Env::new(config);
        let out = env.output(&["sh", "-c", "echo ran"]);
        let stderr = text(&out.stderr);
        assert!(out.status.success(), "{stderr}");
        assert_eq!(text(&out.stdout), "ran\n");
        assert_eq!(stderr.lines().count(), 1, "{stderr}");
        assert!(
            stderr.starts_with("berth: invalid configuration: "),
            "{stderr}"
        );
        let out = env.output(&["-x", "true"]);
        assert_eq!(out.status.code(), Some(75));
        assert_eq!(text(&out.stderr).lines().count(), 1);
    }
}

// @mara verifies REQ-QUEUE-FAILURE
#[test]
fn bypass_runs_directly_without_queue_or_messages() {
    let mut env = Env::new("slots = 1\nwait_exclusive_secs = 120\n");
    env.spawn_holder("h", &[]);
    env.wait_started("h");
    for args in [
        &["sh", "-c", "echo ran"][..],
        &["-x", "sh", "-c", "echo ran"],
    ] {
        let out = env.berth(args).env("BERTH_BYPASS", "1").output().unwrap();
        assert!(out.status.success());
        assert_eq!(text(&out.stdout), "ran\n");
        assert_eq!(text(&out.stderr), "");
    }
    env.configure("slots = \"broken\"\n");
    let out = env
        .berth(&["-x", "true"])
        .env("BERTH_BYPASS", "1")
        .env("BERTH_RUNTIME_DIR", env.path("config.toml").join("x"))
        .output()
        .unwrap();
    assert!(out.status.success());
    assert_eq!(text(&out.stderr), "");
    env.release("h");
}

// @mara verifies REQ-SIGNALS
#[test]
fn signals_sent_to_berth_reach_the_command() {
    let mut env = Env::new("");
    let signals = [
        ("INT", libc::SIGINT),
        ("TERM", libc::SIGTERM),
        ("HUP", libc::SIGHUP),
        ("QUIT", libc::SIGQUIT),
    ];
    for (name, signal) in signals {
        let script = format!(
            "trap 'echo got {name}; exit 3' {name}; touch ready.{name}; while [ -e alive ]; do sleep 0.1 & wait $!; done"
        );
        let pid = env.spawn(name, &["sh", "-c", &script]);
        let ready = env.path(&format!("ready.{name}"));
        env.wait_until(&format!("ready.{name}"), || ready.exists());
        kill(pid, signal);
        let status = env.wait_exit(name);
        assert_eq!(status.code(), Some(3), "{name}: {}", env.stderr(name));
        assert_eq!(env.read(&format!("{name}.out")), format!("got {name}\n"));
    }
}

// @mara verifies REQ-SIGNALS
#[test]
fn signal_while_waiting_ends_berth_and_leaves_no_queue_entry() {
    let mut env = Env::new("slots = 1\nwait_shared_secs = 120\n");
    env.spawn_holder("h", &[]);
    env.wait_started("h");
    let signals = [
        ("int", libc::SIGINT),
        ("term", libc::SIGTERM),
        ("hup", libc::SIGHUP),
        ("quit", libc::SIGQUIT),
    ];
    for (name, signal) in signals {
        let pid = env.spawn_logger(name, &[]);
        env.wait_stderr(name, "position 1 in the queue");
        assert_eq!(env.ticket_files().len(), 2);
        kill(pid, signal);
        let status = env.wait_exit(name);
        assert_eq!(status.code(), Some(128 + signal), "{status:?}");
        assert_eq!(status.signal(), None);
        assert_eq!(env.ticket_files().len(), 1);
    }
    env.release("h");
    assert!(env.wait_exit("h").success());
    for (name, _) in signals {
        assert!(!env.logged(&format!("start {name}")));
    }
}

// @mara verifies REQ-SIGNALS
/// `berth` looks for signals between two looks at the queue. One that arrives while it takes the
/// queue mutex comes too late if that look ends the wait, with a slot or at the wait limit.
#[test]
fn a_signal_that_comes_too_late_to_end_the_wait_reaches_the_command() {
    // The missing program shows that berth went on to start the command, the loop that the
    // command received the signal. The loop also ends with the test, unlike a long sleep, which
    // would outlive a killed berth that had no scope.
    let endless = gate_loop("gate.never");
    let commands = [
        (&["/nonexistent/command"][..], 127),
        (&["sh", "-c", &endless], 128 + libc::SIGTERM),
    ];
    for (command, code) in commands {
        for granted in [true, false] {
            // On a slow machine berth can give up before the test has stopped it; then a longer
            // limit is due.
            let mut limit = if granted { 120 } else { 1 };
            let (mut env, pid, mutex) = loop {
                let mut env = Env::new(&format!("slots = 1\nwait_shared_secs = {limit}\n"));
                env.spawn_holder("h", &[]);
                env.wait_started("h");
                let pid = env.spawn("w", command);
                env.wait_stderr("w", "position 1 in the queue");
                let mutex = env.hold_queue();
                if granted {
                    env.release("h");
                    assert!(env.wait_exit("h").success());
                }
                if env.stop_at_mutex("w") {
                    break (env, pid, mutex);
                }
                assert!(limit < 16, "{}", env.stderr("w"));
                limit *= 4;
            };
            kill(pid, libc::SIGTERM);
            drop(mutex);
            kill(pid, libc::SIGCONT);

            let status = env.wait_exit("w");
            let stderr = env.stderr("w");
            assert_eq!(status.code(), Some(code), "{command:?}: {stderr}");
            assert_eq!(stderr.contains("running without one"), !granted, "{stderr}");
        }
    }
}

// @mara verifies REQ-SIGNALS
#[test]
fn an_ignored_signal_stays_ignored_while_waiting_and_for_the_command() {
    let mut env = Env::new("slots = 1\nwait_shared_secs = 120\n");
    env.spawn_holder("h", &[]);
    env.wait_started("h");
    let mut command = env.berth(&["sh", "-c", "kill -HUP $$; echo survived"]);
    // As `nohup` does. SAFETY: signal(2) is async-signal-safe.
    unsafe {
        command.pre_exec(|| {
            libc::signal(libc::SIGHUP, libc::SIG_IGN);
            Ok(())
        });
    }
    let pid = env.spawn_command("w", &mut command);
    env.wait_stderr("w", "position 1 in the queue");
    kill(pid, libc::SIGHUP);
    env.release("h");
    assert!(env.wait_exit("w").success(), "{}", env.stderr("w"));
    assert_eq!(env.read("w.out"), "survived\n");
}

fn status_json(env: &Env) -> serde_json::Value {
    let out = env.output(&["status", "--json"]);
    assert!(out.status.success(), "{}", text(&out.stderr));
    serde_json::from_slice(&out.stdout).unwrap()
}

// @mara verifies REQ-CLI-OUTPUT
#[test]
fn status_shows_slots_holders_and_the_queue() {
    let mut env = Env::new("slots = 1\nwait_shared_secs = 120\nwait_exclusive_secs = 120\n");
    let status = |env: &Env| text(&env.output(&["status"]).stdout);
    assert_eq!(
        status(&env),
        "slots: 0 of 1 in use\nrunning: none\nqueue: empty\n"
    );
    assert_eq!(
        text(&env.output(&["status", "--plain"]).stdout),
        status(&env)
    );
    assert_eq!(
        status_json(&env),
        serde_json::json!({"slots":1, "used":0, "running":[], "queue":[]})
    );
    let h = env.spawn_holder("h", &[]);
    env.wait_started("h");
    let w = env.spawn_logger("w", &[]);
    env.wait_stderr("w", "position 1");
    let x = env.spawn_holder("x", &["-x"]);
    env.wait_stderr("w", "position 2");
    let shown = status(&env);
    assert!(shown.starts_with("slots: 1 of 1 in use\n"), "{shown}");
    assert!(shown.contains("exclusive: 1 waiting"), "{shown}");
    let line = |pid: u32| {
        shown
            .lines()
            .find(|l| l.contains(&format!("pid {pid} ")))
            .unwrap_or_else(|| panic!("no pid {pid} in {shown}"))
            .to_string()
    };
    assert!(line(h).contains("shared") && line(h).contains("sh -c 'echo start h"));
    assert!(line(x).trim_start().starts_with("1. ") && line(x).contains("exclusive"));
    assert!(line(w).trim_start().starts_with("2. ") && line(w).contains("shared"));
    let report = status_json(&env);
    assert_eq!(report["used"], 1);
    let job = &report["running"][0];
    assert_eq!(job["pid"], h);
    assert_eq!(job["mode"], "shared");
    assert!(job["seconds"].is_u64());
    assert!(
        job["command"]
            .as_str()
            .unwrap()
            .starts_with("sh -c 'echo start h")
    );
    assert_eq!(report["queue"][0]["pid"], x);
    assert_eq!(report["queue"][0]["mode"], "exclusive");
    assert_eq!(report["queue"][1]["pid"], w);
    assert_eq!(report["queue"][1]["mode"], "shared");
    env.release("h");
    env.wait_started("x");
    let shown = status(&env);
    assert!(
        shown.starts_with(&format!(
            "slots: 1, all held by the exclusive command of pid {x}\n"
        )),
        "{shown}"
    );
    env.release("x");
    assert!(env.wait_exit("w").success());
}

// @mara verifies REQ-CLI-OUTPUT
#[test]
fn status_counts_all_slots_for_an_exclusive_holder_and_none_for_overtime() {
    let mut env = Env::new("slots = 3\nwait_shared_secs = 0\n");
    env.spawn_holder("exclusive", &["-x"]);
    env.wait_started("exclusive");
    env.spawn_holder("overtime", &[]);
    env.wait_started("overtime");
    let report = status_json(&env);
    assert_eq!(report["used"], 3);
    assert_eq!(report["running"][0]["mode"], "exclusive");
    assert_eq!(report["running"][1]["mode"], "overtime");
    env.release("exclusive");
    assert!(env.wait_exit("exclusive").success());
    assert_eq!(status_json(&env)["used"], 0);
    env.release("overtime");
    assert!(env.wait_exit("overtime").success());
}

// @mara verifies REQ-CLI-OUTPUT
#[test]
fn status_distinguishes_an_unavailable_queue_from_an_empty_queue() {
    let env = Env::new("slots = 2\n");
    let missing = env
        .berth(&["status", "--json"])
        .env_remove("BERTH_RUNTIME_DIR")
        .env_remove("XDG_RUNTIME_DIR")
        .output()
        .unwrap();
    assert!(missing.status.success());
    let report: serde_json::Value = serde_json::from_slice(&missing.stdout).unwrap();
    assert!(
        report["error"]
            .as_str()
            .unwrap()
            .contains("BERTH_RUNTIME_DIR")
    );

    fs::write(env.slots_dir(), "not a directory").unwrap();
    let unreadable = env.output(&["status", "--json"]);
    assert_eq!(unreadable.status.code(), Some(1));
    let report: serde_json::Value = serde_json::from_slice(&unreadable.stdout).unwrap();
    assert!(report["error"].as_str().unwrap().contains("cannot read"));
    assert!(text(&unreadable.stderr).starts_with("berth:"));
}

/// These check all of berth's stderr, where it reports a missing scope. Skip with a filter on
/// `needs_user_bus`; see AGENTS.md.
mod needs_user_bus {
    use super::*;

    // @mara verifies REQ-QUEUE-ORDER
    #[test]
    fn waiters_start_in_arrival_order_and_print_their_position_when_it_changes() {
        require_user_bus();
        let mut env = Env::new("slots = 1\nwait_shared_secs = 120\n");
        env.spawn_holder("h", &[]);
        env.wait_started("h");
        let names = ["a", "b", "c", "d"];
        for (i, name) in names.iter().enumerate() {
            env.spawn_holder(name, &[]);
            env.wait_stderr(name, &format!("position {} in the queue", i + 1));
        }
        env.release("h");
        for (i, name) in names.iter().enumerate() {
            env.wait_started(name);
            // The waiters behind have moved up by one: each says so once.
            for (j, behind) in names.iter().enumerate().skip(i + 1) {
                env.wait_stderr(behind, &format!("position {} in the queue", j - i));
            }
            env.release(name);
        }
        for name in names {
            assert!(env.wait_exit(name).success());
        }
        let starts: Vec<String> = env
            .log()
            .into_iter()
            .filter(|l| l.starts_with("start"))
            .collect();
        assert_eq!(
            starts,
            ["start h", "start a", "start b", "start c", "start d"]
        );
        let d = env.stderr("d");
        let expected: Vec<String> = (1..=4)
            .rev()
            .map(|p| format!("berth: waiting for a slot, position {p} in the queue"))
            .collect();
        assert_eq!(stderr_lines(&d), expected, "stderr of d: {d}");
    }

    // @mara verifies REQ-NESTED-SLOT
    #[test]
    fn nested_call_runs_at_once_in_the_outer_slot() {
        require_user_bus();
        let env = Env::new("slots = 1\nwait_shared_secs = 120\n");
        let out = env.output(&[
        "sh",
        "-c",
        r#"berth_slot=$BERTH_SLOT; "$0" sh -c 'echo inner "$BERTH_SLOT"'; "$0" -x true; echo "$berth_slot" > outer.slot"#,
        BERTH,
    ]);
        let stderr = text(&out.stderr);
        assert!(out.status.success(), "{stderr}");
        let slot = env.read("outer.slot").trim().to_string();
        assert!(slot.contains('-'), "BERTH_SLOT of the command: {slot:?}");
        assert_eq!(text(&out.stdout), format!("inner {slot}\n"));
        assert_eq!(
            stderr_lines(&stderr),
            [format!(
                "berth: inside the shared slot of berth pid {}: running, but not exclusively",
                slot.split('-').nth(1).unwrap()
            )],
            "{stderr}"
        );
    }

    // @mara verifies REQ-SLOT-RELEASE
    #[test]
    fn killed_holder_frees_its_slot() {
        require_user_bus();
        let mut env = Env::new("slots = 1\nwait_shared_secs = 120\n");
        let pid = env.spawn_holder("h", &[]);
        env.wait_started("h");
        env.spawn_logger("w", &[]);
        env.wait_stderr("w", "position 1 in the queue");
        kill(pid, libc::SIGKILL);
        assert!(env.wait_exit("w").success());
        // The command of the killed berth still runs, but holds no slot.
        assert!(!env.logged("end h"));
        for args in [&["true"][..], &["-x", "true"]] {
            let out = env.output(args);
            assert!(out.status.success());
            assert_eq!(text(&out.stderr), "");
        }
        assert!(!env.logged("end h"));
        env.release("h");
    }

    // @mara verifies REQ-SLOT-RELEASE
    #[test]
    fn daemon_left_behind_by_the_command_holds_no_slot() {
        require_user_bus();
        let env = Env::new("slots = 1\nwait_shared_secs = 120\n");
        let script = format!(
            "({}) </dev/null >/dev/null 2>&1 & echo $! > daemon.pid",
            gate_loop("gate.daemon")
        );
        let out = env.output(&["sh", "-c", &script]);
        assert!(out.status.success());
        let daemon = env.read("daemon.pid").trim().to_string();
        let fds = fs::read_dir(format!("/proc/{daemon}/fd")).expect("the daemon runs");
        let run = env.path("run");
        for fd in fds {
            let target = fs::read_link(fd.unwrap().path()).unwrap_or_default();
            assert!(!target.starts_with(&run), "the daemon has {target:?} open");
        }
        let out = env.output(&["sh", "-c", "echo second"]);
        assert_eq!(text(&out.stdout), "second\n");
        assert_eq!(text(&out.stderr), "");
        env.release("daemon");
    }

    // @mara verifies REQ-COMMAND
    #[test]
    fn exit_status_and_death_by_signal_pass_through() {
        require_user_bus();
        let env = Env::new("");
        for (script, code) in [
            ("exit 0", 0),
            ("exit 7", 7),
            ("exit 255", 255),
            ("kill -TERM $$", 128 + 15),
            ("kill -KILL $$", 128 + 9),
        ] {
            let out = env.output(&["sh", "-c", script]);
            assert_eq!(out.status.code(), Some(code), "{script}");
        }
        let out = env.output(&["/nonexistent/command"]);
        assert_eq!(out.status.code(), Some(127));
        assert!(text(&out.stderr).starts_with("berth: cannot run /nonexistent/command: "));
    }

    // @mara verifies REQ-COMMAND
    #[test]
    fn stdin_stdout_stderr_arguments_and_directory_pass_through() {
        require_user_bus();
        let env = Env::new("");
        let mut child = env
            .berth(&["cat"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(b"hello\nworld\n")
            .unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success());
        assert_eq!(text(&out.stdout), "hello\nworld\n");

        let out = env.output(&[
            "sh",
            "-c",
            r#"printf '[%s]' "$@"; echo; pwd; echo oops >&2"#,
            "sh",
            "a b",
            "",
            "--json",
            "--plain",
            "-x",
            "--",
        ]);
        assert!(out.status.success());
        let here = env.dir.canonicalize().unwrap();
        assert_eq!(
            text(&out.stdout),
            format!("[a b][][--json][--plain][-x][--]\n{}\n", here.display())
        );
        assert_eq!(text(&out.stderr), "oops\n");
    }

    /// Root ignores file permissions. Skip with a filter on `needs_non_root`; see AGENTS.md.
    mod needs_non_root {
        use super::*;

        // @mara verifies REQ-QUEUE-FAILURE
        #[test]
        fn unusable_runtime_directory_fails_open_for_shared_and_refuses_exclusive() {
            require_user_bus();
            require_non_root();
            let env = Env::new("slots = 1\n");
            // The queue's directories read-only, with its files writable and then also read-only (as
            // in the Codex sandbox, where the lock file still opens read-only and locks), and a runtime
            // directory that cannot be created.
            let not_a_directory = env.path("config.toml").join("run");
            for (round, runtime) in [env.path("run"), env.path("run"), not_a_directory]
                .into_iter()
                .enumerate()
            {
                if round == 0 {
                    assert!(env.output(&["true"]).status.success());
                    read_only(&env.slots_dir());
                    read_only(&env.path("run"));
                } else if round == 1 {
                    make_runtime_read_only(&env);
                }
                let out = env
                    .berth(&["sh", "-c", "echo ran"])
                    .env("BERTH_RUNTIME_DIR", &runtime)
                    .output()
                    .unwrap();
                let stderr = text(&out.stderr);
                assert!(out.status.success(), "{stderr}");
                assert_eq!(text(&out.stdout), "ran\n");
                let lines = stderr_lines(&stderr);
                assert_eq!(lines.len(), 1, "{stderr}");
                assert!(lines[0].ends_with("; running without a slot"), "{stderr}");
                assert_eq!(stderr.lines().count(), 1, "{stderr}");

                let out = env
                    .berth(&["-x", "sh", "-c", "echo ran"])
                    .env("BERTH_RUNTIME_DIR", &runtime)
                    .output()
                    .unwrap();
                let stderr = text(&out.stderr);
                assert_eq!(out.status.code(), Some(75), "{stderr}");
                assert_eq!(text(&out.stdout), "");
                assert!(
                    stderr.ends_with("; an exclusive command does not run unguarded\n"),
                    "{stderr}"
                );
            }
        }

        #[test]
        fn nested_call_is_recognised_in_a_read_only_runtime_directory() {
            require_user_bus();
            require_non_root();
            let mut env = Env::new("slots = 1\n");
            let script = format!(
                r#"echo start o >> log; {}; "$0" sh -c 'echo inner >> log'"#,
                gate_loop("gate.o")
            );
            env.spawn("o", &["sh", "-c", &script, BERTH]);
            env.wait_started("o");
            make_runtime_read_only(&env);
            env.release("o");
            assert!(env.wait_exit("o").success());
            assert!(env.logged("inner"));
            assert_eq!(env.stderr("o"), "");
        }
    }
}

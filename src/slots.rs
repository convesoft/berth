//! Machine-wide slots, the waiting queue and exclusive mode.
//!
//! All state lives in `<runtime dir>/slots/`, and there is no daemon.
//!
//! - Every `berth` that waits or runs a command owns one ticket file, `<seq>-<pid>`, and holds an
//!   exclusive `flock` on it for as long as it lives, on a close-on-exec descriptor so that neither
//!   the command nor a daemon it leaves behind shares the lock. The kernel drops the lock however
//!   its holder dies, so a ticket whose lock is free belongs to a dead process: everyone ignores
//!   it, and whoever next holds the queue mutex deletes it. A slot is such a lock on a ticket in
//!   state `R`, which is why a killed `berth` frees its slot, or its place in the queue, at once.
//! - The first byte of a ticket is its state: `W` waiting, `R` running in a slot, `O` running
//!   without a slot after the shared wait limit. The third byte is the mode, `S` shared or `X`
//!   exclusive; the rest is the command line, for `berth status`. A state change rewrites that one
//!   byte, so no reader sees a torn ticket, and the file's mtime tells since when it is in that
//!   state.
//! - `seq` is the arrival order. Tickets are numbered, created and change state only under an
//!   exclusive `flock` on `slots/lock`, the queue mutex, which is held for a few system calls. A new
//!   ticket is written under a temporary name and renamed into place already locked, so nobody can
//!   take it for a dead one.
//! - The rules are in `may_start`: waiting exclusive tickets queue before waiting shared ones,
//!   each kind in arrival order. An exclusive ticket starts when it is first and nothing runs (no
//!   `R` and no `O`). A shared ticket starts when there is no exclusive ticket at all and it is
//!   among the first `slots - running shared` shared waiters. `O` tickets hold no slot.
//! - A ticket that cannot be read may belong to a running command, so an exclusive ticket does not
//!   start beside one: its `berth` fails instead. Shared commands fail open and ignore it.
//! - A waiter polls: every `POLL` it rescans without the mutex to update the position it prints,
//!   and takes the mutex only to start, to give up or to go over its wait limit. Polling is also
//!   what notices a holder that died, since nothing signals that a lock went away.

use crate::config::{self, Config};
use crate::run::{note, one_line};
use crate::ui::{Format, Tone, clean, style};
use serde::Serialize;
use serde_json::json;
use std::fmt::Write as _;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{FileExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant, SystemTime};

/// Set by `berth` for the command it runs: the name of its ticket. A `berth` below it that finds
/// this ticket still locked and running runs inside the same slot.
pub const SLOT_ENV: &str = "BERTH_SLOT";

/// How often a waiter looks at the queue again.
const POLL: Duration = Duration::from_millis(100);
/// How long `berth` waits for the queue mutex before it gives up on the queue. The mutex is held
/// for microseconds, so a long wait means that its holder is stopped.
const LOCK_TIMEOUT: Duration = Duration::from_secs(3);
/// Longest command line kept in a ticket.
const COMMAND_MAX: usize = 1000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Waiting,
    Running,
    Overtime,
}

impl State {
    fn byte(self) -> u8 {
        match self {
            State::Waiting => b'W',
            State::Running => b'R',
            State::Overtime => b'O',
        }
    }
}

#[derive(Debug, Clone)]
struct Entry {
    seq: u64,
    pid: u32,
    state: State,
    exclusive: bool,
    command: String,
    /// When the ticket entered its state.
    since: Option<SystemTime>,
}

/// A ticket of this process. Dropping it leaves the queue or frees the slot.
pub struct Ticket {
    path: PathBuf,
    name: String,
    seq: u64,
    file: File,
}

impl Ticket {
    // @mara implements REQ-SLOT-RELEASE
    /// Creates a locked ticket; the caller holds the queue mutex.
    fn create(
        dir: &Path,
        seq: u64,
        state: State,
        exclusive: bool,
        command: &str,
    ) -> io::Result<Ticket> {
        let pid = std::process::id();
        let temporary = dir.join(format!(".new-{pid}"));
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&temporary)?;
        let name = format!("{seq}-{pid}");
        let path = dir.join(&name);
        // The umask may have taken away the right to read it, which every other `berth` needs.
        let created = file
            .set_permissions(fs::Permissions::from_mode(0o600))
            .and_then(|()| flock(&file, libc::LOCK_EX | libc::LOCK_NB))
            .and_then(|()| (&file).write_all(&encode(state, exclusive, command)))
            .and_then(|()| fs::rename(&temporary, &path));
        if let Err(e) = created {
            let _ = fs::remove_file(&temporary);
            return Err(e);
        }
        Ok(Ticket {
            path,
            name,
            seq,
            file,
        })
    }

    /// The value of `BERTH_SLOT` for the command.
    pub fn name(&self) -> &str {
        &self.name
    }

    fn set_state(&self, state: State) -> io::Result<()> {
        self.file.write_all_at(&[state.byte()], 0)
    }
}

impl Drop for Ticket {
    fn drop(&mut self) {
        // Unlink before the descriptor closes, so that the file never lingers unlocked.
        let _ = fs::remove_file(&self.path);
    }
}

pub enum Outcome {
    /// Run the command, and keep the ticket until it has exited.
    Run(Ticket),
    /// An exclusive command waited `wait_exclusive_secs` in vain.
    Busy,
    /// This signal arrived while waiting.
    Interrupted(i32),
    /// The queue cannot be used, for this reason.
    Failed(String),
}

/// Takes a slot, waiting in the queue as long as needed and allowed. `sleep` waits for the given
/// time and returns early with a signal that arrived meanwhile.
pub fn acquire(
    cfg: &Config,
    exclusive: bool,
    command: &str,
    sleep: &mut dyn FnMut(Duration) -> Option<i32>,
) -> Outcome {
    let Some(runtime) = config::runtime_dir() else {
        return Outcome::Failed(
            "no runtime directory: neither BERTH_RUNTIME_DIR nor XDG_RUNTIME_DIR is set".into(),
        );
    };
    let dir = runtime.join("slots");
    let (ticket, message) = match enqueue(&dir, cfg.slots, exclusive, command) {
        Ok((ticket, None)) => return Outcome::Run(ticket),
        Ok((ticket, Some(message))) => (ticket, message),
        Err(why) => return Outcome::Failed(why),
    };
    note(&message);
    let limit = if exclusive {
        cfg.wait_exclusive_secs
    } else {
        cfg.wait_shared_secs
    };
    wait(
        &dir,
        cfg.slots,
        exclusive,
        ticket,
        message,
        Duration::from_secs(limit),
        sleep,
    )
}

/// Puts a ticket in the queue: running if it may start at once, else waiting, with the message
/// that tells where it waits.
fn enqueue(
    dir: &Path,
    slots: u32,
    exclusive: bool,
    command: &str,
) -> Result<(Ticket, Option<String>), String> {
    let _mutex = lock_queue(dir)?;
    let Scan {
        mut entries,
        last,
        unreadable,
    } = scan(dir, true).map_err(|e| format!("cannot read {}: {e}", dir.display()))?;
    let seq = last + 1;
    entries.push(Entry {
        seq,
        pid: std::process::id(),
        state: State::Waiting,
        exclusive,
        command: String::new(),
        since: None,
    });
    let start = may_start(&entries, seq, slots);
    if start
        && exclusive
        && let Some(why) = unreadable
    {
        return Err(why);
    }
    let state = if start {
        State::Running
    } else {
        State::Waiting
    };
    let ticket = Ticket::create(dir, seq, state, exclusive, command)
        .map_err(|e| format!("cannot write to {}: {e}", dir.display()))?;
    let message = (!start).then(|| waiting_message(&entries, seq).unwrap_or_default());
    Ok((ticket, message))
}

// @mara implements REQ-QUEUE-FAILURE
fn wait(
    dir: &Path,
    slots: u32,
    exclusive: bool,
    ticket: Ticket,
    mut shown: String,
    limit: Duration,
    sleep: &mut dyn FnMut(Duration) -> Option<i32>,
) -> Outcome {
    let started = Instant::now();
    loop {
        if let Some(signal) = sleep(POLL) {
            return Outcome::Interrupted(signal);
        }
        let overdue = started.elapsed() >= limit;
        let mut entries = scan(dir, false).unwrap_or_default().entries;
        let gone = !entries.iter().any(|e| e.seq == ticket.seq);
        if overdue || gone || may_start(&entries, ticket.seq, slots) {
            let mutex = lock_queue(dir).ok();
            if mutex.is_some() {
                let found = match scan(dir, true) {
                    Ok(found) => found,
                    Err(e) => {
                        return Outcome::Failed(format!("cannot read {}: {e}", dir.display()));
                    }
                };
                entries = found.entries;
                if !entries.iter().any(|e| e.seq == ticket.seq) {
                    return Outcome::Failed(found.unreadable.unwrap_or_else(|| {
                        format!("the queue entry {} disappeared", ticket.path.display())
                    }));
                }
                if may_start(&entries, ticket.seq, slots) {
                    if exclusive && let Some(why) = found.unreadable {
                        return Outcome::Failed(why);
                    }
                    return switch(ticket, State::Running);
                }
            }
            if overdue {
                if exclusive {
                    return Outcome::Busy;
                }
                note(&format!(
                    "waited {}s for a slot (wait_shared_secs); running without one",
                    started.elapsed().as_secs()
                ));
                return switch(ticket, State::Overtime);
            }
        }
        if let Some(message) = waiting_message(&entries, ticket.seq)
            && message != shown
        {
            note(&message);
            shown = message;
        }
    }
}

fn switch(ticket: Ticket, state: State) -> Outcome {
    match ticket.set_state(state) {
        Ok(()) => Outcome::Run(ticket),
        Err(e) => Outcome::Failed(format!("cannot write {}: {e}", ticket.path.display())),
    }
}

// @mara implements REQ-QUEUE-ORDER
/// Whether the waiting ticket `seq` may start now.
fn may_start(entries: &[Entry], seq: u64, slots: u32) -> bool {
    let Some(me) = entries
        .iter()
        .find(|e| e.seq == seq && e.state == State::Waiting)
    else {
        return false;
    };
    let waiting = entries.iter().filter(|e| e.state == State::Waiting);
    if me.exclusive {
        let first = waiting.filter(|e| e.exclusive).map(|e| e.seq).min();
        return first == Some(seq) && entries.iter().all(|e| e.state == State::Waiting);
    }
    if entries.iter().any(|e| e.exclusive) {
        return false;
    }
    let running = entries.iter().filter(|e| e.state == State::Running).count();
    let ahead = waiting.filter(|e| e.seq < seq).count();
    ahead < (slots as usize).saturating_sub(running)
}

/// Waiting tickets in queue order: exclusive ones first, each kind in arrival order.
fn queue(entries: &[Entry]) -> Vec<&Entry> {
    let mut queue: Vec<&Entry> = entries
        .iter()
        .filter(|e| e.state == State::Waiting)
        .collect();
    queue.sort_by_key(|e| (!e.exclusive, e.seq));
    queue
}

/// What the waiting ticket `seq` prints; a new line appears only when this text changes.
fn waiting_message(entries: &[Entry], seq: u64) -> Option<String> {
    let me = entries.iter().find(|e| e.seq == seq)?;
    let position = queue(entries).iter().position(|e| e.seq == seq)? + 1;
    let running = entries.iter().filter(|e| e.state != State::Waiting).count();
    Some(if me.exclusive && position == 1 && running > 0 {
        let s = if running == 1 { "" } else { "s" };
        format!("exclusive: waiting for {running} running command{s} to finish")
    } else if me.exclusive {
        format!("exclusive: waiting, position {position} in the queue")
    } else if entries.iter().any(|e| e.exclusive) {
        format!("waiting for a slot, position {position} in the queue, behind an exclusive command")
    } else {
        format!("waiting for a slot, position {position} in the queue")
    })
}

/// The slot of a `berth` above this process.
pub struct Holder {
    pub pid: u32,
    pub exclusive: bool,
}

// @mara implements REQ-NESTED-SLOT
/// The slot this process runs inside, if any: `BERTH_SLOT` names the ticket of the `berth` that
/// runs the command this process descends from, and it counts only while that ticket is locked
/// and running. A stale value grants nothing once that command has ended, and a forged one
/// grants no more than the lifetime of the ticket it names.
pub fn holder() -> Option<Holder> {
    let name = std::env::var(SLOT_ENV).ok()?;
    let (seq, pid) = parse_name(&name)?;
    // Read-only, which is enough for `flock` and works where the runtime directory is read-only.
    let file = File::open(config::runtime_dir()?.join("slots").join(&name)).ok()?;
    if !is_held(&file).ok()? {
        return None;
    }
    let entry = read_entry(&file, seq, pid).ok()?;
    (entry.state != State::Waiting).then_some(Holder {
        pid,
        exclusive: entry.exclusive,
    })
}

/// `berth status`: reads the queue without taking any lock that could block.
// @mara implements REQ-CLI-OUTPUT
pub fn status(format: Format) -> ExitCode {
    let slots = match config::load() {
        Ok(cfg) => cfg.slots,
        Err(e) => {
            note(&format!(
                "configuration ignored, using defaults: {}",
                one_line(&e)
            ));
            Config::default().slots
        }
    };
    let Some(runtime) = config::runtime_dir() else {
        let error = "no runtime directory: neither BERTH_RUNTIME_DIR nor XDG_RUNTIME_DIR is set";
        if format == Format::Json {
            println!("{}", json!({"error": error}));
        } else {
            println!("{error}");
        }
        return ExitCode::SUCCESS;
    };
    let dir = runtime.join("slots");
    let entries = match scan(&dir, false) {
        Ok(found) => found.entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => Vec::new(),
        Err(e) => {
            let error = format!("cannot read {}: {e}", dir.display());
            note(&error);
            if format == Format::Json {
                println!("{}", json!({"error": error}));
            }
            return ExitCode::FAILURE;
        }
    };
    let report = Status::new(&entries, slots, SystemTime::now());
    match format {
        Format::Plain => print!("{}", report.plain()),
        Format::Terminal => print!("{}", report.terminal()),
        Format::Json => println!("{}", json!(report)),
    }
    ExitCode::SUCCESS
}

#[derive(Serialize)]
struct Status<'a> {
    slots: u32,
    used: usize,
    running: Vec<Job<'a>>,
    queue: Vec<Job<'a>>,
}

#[derive(Serialize)]
struct Job<'a> {
    pid: u32,
    seconds: Option<u64>,
    mode: Mode,
    command: &'a str,
}

#[derive(PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
enum Mode {
    Shared,
    Exclusive,
    Overtime,
}

impl Job<'_> {
    fn kind(&self) -> &'static str {
        match self.mode {
            Mode::Shared => "shared",
            Mode::Exclusive => "exclusive",
            Mode::Overtime => "no slot",
        }
    }

    fn age(&self) -> String {
        self.seconds.map(duration).unwrap_or_default()
    }
}

impl<'a> Status<'a> {
    fn new(entries: &'a [Entry], slots: u32, now: SystemTime) -> Self {
        let job = |e: &'a Entry| Job {
            pid: e.pid,
            seconds: e
                .since
                .and_then(|since| now.duration_since(since).ok())
                .map(|d| d.as_secs()),
            mode: match (e.state, e.exclusive) {
                (State::Overtime, _) => Mode::Overtime,
                (_, true) => Mode::Exclusive,
                (_, false) => Mode::Shared,
            },
            command: &e.command,
        };
        let running: Vec<_> = entries
            .iter()
            .filter(|e| e.state != State::Waiting)
            .map(job)
            .collect();
        let used = if running.iter().any(|e| e.mode == Mode::Exclusive) {
            slots as usize
        } else {
            running.iter().filter(|e| e.mode == Mode::Shared).count()
        };
        Self {
            slots,
            used,
            running,
            queue: queue(entries).into_iter().map(job).collect(),
        }
    }

    fn plain(&self) -> String {
        let mut out = String::new();
        if let Some(x) = self.running.iter().find(|e| e.mode == Mode::Exclusive) {
            let _ = writeln!(
                out,
                "slots: {}, all held by the exclusive command of pid {}",
                self.slots, x.pid
            );
        } else {
            let _ = writeln!(out, "slots: {} of {} in use", self.used, self.slots);
        }
        let exclusive_waiting = self
            .queue
            .iter()
            .filter(|e| e.mode == Mode::Exclusive)
            .count();
        if exclusive_waiting > 0 {
            let _ = writeln!(
                out,
                "exclusive: {exclusive_waiting} waiting; no new shared command starts until it has run"
            );
        }
        let line = |out: &mut String, prefix: String, e: &Job| {
            let _ = writeln!(
                out,
                "  {prefix}pid {:<8} {:>7}  {:<9}  {}",
                e.pid,
                e.age(),
                e.kind(),
                e.command
            );
        };
        let _ = writeln!(
            out,
            "running:{}",
            if self.running.is_empty() { " none" } else { "" }
        );
        for e in &self.running {
            line(&mut out, String::new(), e);
        }
        let _ = writeln!(
            out,
            "queue:{}",
            if self.queue.is_empty() { " empty" } else { "" }
        );
        for (i, e) in self.queue.iter().enumerate() {
            line(&mut out, format!("{:>2}. ", i + 1), e);
        }
        if self.running.iter().any(|e| e.mode == Mode::Overtime) {
            let _ = writeln!(
                out,
                r#"("no slot": waited wait_shared_secs and runs without a slot)"#
            );
        }
        out
    }

    fn terminal(&self) -> String {
        let mut out = format!(
            "{} · {} waiting\n",
            style(
                Tone::Bold,
                format_args!("{} of {} slots in use", self.used, self.slots)
            ),
            self.queue.len()
        );
        let line = |out: &mut String, position: String, job: &Job| {
            let pid = style(
                Tone::Dim,
                format_args!("PID {:<7} {:>7}", job.pid, job.age()),
            );
            let kind = format!("{:<9}", job.kind());
            let kind = if job.mode == Mode::Shared {
                kind
            } else {
                style(Tone::Warn, kind)
            };
            let _ = writeln!(out, "{position:>4}{pid}  {kind}  {}", clean(job.command));
        };
        if !self.running.is_empty() {
            let _ = writeln!(out, "\n{}", style(Tone::Good, "Running"));
            for job in &self.running {
                line(&mut out, String::new(), job);
            }
        }
        if !self.queue.is_empty() {
            let _ = writeln!(out, "\n{}", style(Tone::Warn, "Queue"));
            for (i, job) in self.queue.iter().enumerate() {
                line(&mut out, format!("{}. ", i + 1), job);
            }
        }
        if let Some(job) = self.queue.first().filter(|j| j.mode == Mode::Exclusive) {
            let _ = writeln!(
                out,
                "\nPID {} needs all slots. New shared commands wait.",
                job.pid
            );
        }
        if self.running.iter().any(|e| e.mode == Mode::Overtime) {
            let _ = writeln!(
                out,
                "\nJobs marked \"no slot\" exceeded the shared wait limit."
            );
        }
        out
    }
}

fn duration(s: u64) -> String {
    match s {
        0..60 => format!("{s}s"),
        60..3600 => format!("{}m{:02}s", s / 60, s % 60),
        _ => format!("{}h{:02}m", s / 3600, s / 60 % 60),
    }
}

/// The command line as `berth status` shows it: shell-quoted where needed, one line, bounded.
pub fn command_line(argv: &[String]) -> String {
    let mut line = String::new();
    for arg in argv {
        if !line.is_empty() {
            line.push(' ');
        }
        let plain = !arg.is_empty()
            && arg
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_./=:,+@%^".contains(&b));
        if plain {
            line.push_str(arg);
        } else {
            line.push('\'');
            line.push_str(&arg.replace('\'', r"'\''"));
            line.push('\'');
        }
        if line.len() > COMMAND_MAX {
            break;
        }
    }
    line.chars()
        .take(COMMAND_MAX)
        .map(|c| if c.is_control() { '?' } else { c })
        .collect()
}

fn encode(state: State, exclusive: bool, command: &str) -> Vec<u8> {
    let mode = if exclusive { 'X' } else { 'S' };
    format!("{} {mode} {command}\n", state.byte() as char).into_bytes()
}

fn decode(content: &[u8]) -> Option<(State, bool, String)> {
    let state = match content.first()? {
        b'W' => State::Waiting,
        b'R' => State::Running,
        b'O' => State::Overtime,
        _ => return None,
    };
    let exclusive = match content.get(2)? {
        b'S' => false,
        b'X' => true,
        _ => return None,
    };
    let command = String::from_utf8_lossy(content.get(4..).unwrap_or_default());
    Some((state, exclusive, command.trim_end_matches('\n').to_string()))
}

/// `<seq>-<pid>`, digits only, so that `BERTH_SLOT` cannot point outside the queue directory.
fn parse_name(name: &str) -> Option<(u64, u32)> {
    let (seq, pid) = name.split_once('-')?;
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    if !digits(seq) || !digits(pid) {
        return None;
    }
    Some((seq.parse().ok()?, pid.parse().ok()?))
}

fn read_entry(mut file: &File, seq: u64, pid: u32) -> io::Result<Entry> {
    let mut content = Vec::with_capacity(128);
    file.read_to_end(&mut content)?;
    let (state, exclusive, command) =
        decode(&content).ok_or_else(|| io::Error::other("not a queue entry"))?;
    Ok(Entry {
        seq,
        pid,
        state,
        exclusive,
        command,
        since: file.metadata().and_then(|m| m.modified()).ok(),
    })
}

#[derive(Default)]
struct Scan {
    /// The live tickets in arrival order.
    entries: Vec<Entry>,
    /// The highest seq of any ticket file.
    last: u64,
    /// Why a ticket that may be live is missing from `entries`, if one is.
    unreadable: Option<String>,
}

/// Reads the tickets in `dir`. With `sweep`, which needs the queue mutex, the files of dead
/// processes are deleted.
fn scan(dir: &Path, sweep: bool) -> io::Result<Scan> {
    let mut entries = Vec::new();
    let mut last = 0;
    let mut unreadable = None;
    for item in fs::read_dir(dir)? {
        let item = item?;
        let file_name = item.file_name();
        let Some(name) = file_name.to_str() else {
            continue;
        };
        if name.starts_with(".new-") {
            // Only a process inside the mutex has one, and it died there.
            if sweep {
                let _ = fs::remove_file(item.path());
            }
            continue;
        }
        let Some((seq, pid)) = parse_name(name) else {
            continue;
        };
        last = last.max(seq);
        let opened = match File::open(item.path()) {
            // Its command ended after the directory was read.
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            opened => opened,
        };
        let entry = opened.and_then(|file| {
            if is_held(&file)? {
                return read_entry(&file, seq, pid).map(Some);
            }
            if sweep {
                let _ = fs::remove_file(item.path());
            }
            Ok(None)
        });
        match entry {
            Ok(entry) => entries.extend(entry),
            Err(e) => {
                unreadable = Some(format!("cannot read {}: {e}", item.path().display()));
            }
        }
    }
    entries.sort_by_key(|e| e.seq);
    Ok(Scan {
        entries,
        last,
        unreadable,
    })
}

/// Takes the queue mutex, creating the queue directory if needed. Dropping the file releases it.
fn lock_queue(dir: &Path) -> Result<File, String> {
    let path = dir.join("lock");
    let open = || {
        OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o644)
            .open(&path)
    };
    let file = match open() {
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
            open()
        }
        opened => opened,
    }
    .map_err(|e| format!("cannot open {}: {e}", path.display()))?;
    let deadline = Instant::now() + LOCK_TIMEOUT;
    let mut pause = Duration::from_millis(1);
    loop {
        match flock(&file, libc::LOCK_EX | libc::LOCK_NB) {
            Ok(()) => return Ok(file),
            Err(e) if e.raw_os_error() != Some(libc::EWOULDBLOCK) => {
                return Err(format!("cannot lock {}: {e}", path.display()));
            }
            Err(_) if Instant::now() >= deadline => {
                return Err(format!(
                    "{} stayed locked for {}s",
                    path.display(),
                    LOCK_TIMEOUT.as_secs()
                ));
            }
            Err(_) => {
                std::thread::sleep(pause);
                pause = (pause * 2).min(Duration::from_millis(20));
            }
        }
    }
}

fn flock(file: &File, operation: libc::c_int) -> io::Result<()> {
    loop {
        if unsafe { libc::flock(file.as_raw_fd(), operation) } == 0 {
            return Ok(());
        }
        let e = io::Error::last_os_error();
        if e.kind() != io::ErrorKind::Interrupted {
            return Err(e);
        }
    }
}

// @mara implements REQ-SLOT-RELEASE
/// Whether a live process holds the lock of this ticket. The probe takes a shared lock, so that
/// probes of a dead ticket do not fail each other.
fn is_held(file: &File) -> io::Result<bool> {
    match flock(file, libc::LOCK_SH | libc::LOCK_NB) {
        Ok(()) => Ok(false),
        Err(e) if e.raw_os_error() == Some(libc::EWOULDBLOCK) => Ok(true),
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(seq: u64, state: State, exclusive: bool) -> Entry {
        Entry {
            seq,
            pid: 100 + seq as u32,
            state,
            exclusive,
            command: format!("cmd{seq}"),
            since: None,
        }
    }

    use State::{Overtime as O, Running as R, Waiting as W};

    #[test]
    fn shared_tickets_fill_free_slots_in_arrival_order() {
        let q = [entry(1, R, false), entry(2, W, false), entry(3, W, false)];
        assert!(may_start(&q, 2, 2));
        assert!(!may_start(&q, 3, 2));
        assert!(may_start(&q, 3, 3));
        assert!(!may_start(&q, 2, 1));
        // Running tickets never start again, and unknown tickets do not start.
        assert!(!may_start(&q, 1, 4));
        assert!(!may_start(&q, 9, 4));
    }

    #[test]
    fn overtime_holds_no_slot() {
        let q = [entry(1, O, false), entry(2, W, false)];
        assert!(may_start(&q, 2, 1));
    }

    #[test]
    fn more_running_than_slots_blocks() {
        let q = [entry(1, R, false), entry(2, R, false), entry(3, W, false)];
        assert!(!may_start(&q, 3, 1));
    }

    // @mara verifies REQ-QUEUE-ORDER
    #[test]
    fn exclusive_waits_for_everything_running() {
        let q = [entry(1, R, false), entry(2, W, false), entry(3, W, true)];
        assert!(!may_start(&q, 3, 4));
        // ... and holds back the shared ticket that came before it, despite free slots.
        assert!(!may_start(&q, 2, 4));
        let q = [entry(1, O, false), entry(3, W, true)];
        assert!(!may_start(&q, 3, 4));
        let q = [entry(2, W, false), entry(3, W, true)];
        assert!(may_start(&q, 3, 4));
    }

    #[test]
    fn exclusive_tickets_run_one_after_another() {
        let q = [entry(4, W, true), entry(5, W, true)];
        assert!(may_start(&q, 4, 4));
        assert!(!may_start(&q, 5, 4));
        let q = [entry(4, R, true), entry(5, W, true), entry(6, W, false)];
        assert!(!may_start(&q, 5, 4));
        assert!(!may_start(&q, 6, 4));
    }

    #[test]
    fn exclusive_queues_first_and_positions_follow() {
        let q = [
            entry(1, R, false),
            entry(2, W, false),
            entry(3, W, true),
            entry(4, W, false),
        ];
        let order: Vec<u64> = queue(&q).iter().map(|e| e.seq).collect();
        assert_eq!(order, [3, 2, 4]);
        assert_eq!(
            waiting_message(&q, 3).unwrap(),
            "exclusive: waiting for 1 running command to finish"
        );
        assert_eq!(
            waiting_message(&q, 2).unwrap(),
            "waiting for a slot, position 2 in the queue, behind an exclusive command"
        );
        let q = [entry(1, R, false), entry(2, W, false)];
        assert_eq!(
            waiting_message(&q, 2).unwrap(),
            "waiting for a slot, position 1 in the queue"
        );
    }

    #[test]
    fn ticket_content_round_trips() {
        for (state, exclusive) in [(W, false), (R, true), (O, false)] {
            let bytes = encode(state, exclusive, "cargo test -p x");
            let (s, x, command) = decode(&bytes).unwrap();
            assert_eq!(
                (s, x, command.as_str()),
                (state, exclusive, "cargo test -p x")
            );
        }
        assert!(decode(b"").is_none());
        assert!(decode(b"Q S x").is_none());
    }

    #[test]
    fn names_are_digits_only() {
        assert_eq!(parse_name("12-345"), Some((12, 345)));
        for bad in [
            "", "1", "-1", "1-", "+1-2", "../1-2", "1-2/x", "a-1", ".new-1",
        ] {
            assert_eq!(parse_name(bad), None, "{bad}");
        }
    }

    #[test]
    fn command_lines_are_quoted_and_bounded() {
        let argv = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(
            command_line(&argv(&["cargo", "test", "-p", "x"])),
            "cargo test -p x"
        );
        assert_eq!(
            command_line(&argv(&["sh", "-c", "echo 'a b'", ""])),
            r"sh -c 'echo '\''a b'\''' ''"
        );
        assert_eq!(command_line(&argv(&["a\nb"])), "'a?b'");
        let long = "x".repeat(5000);
        assert_eq!(command_line(&argv(&[&long])).len(), COMMAND_MAX);
    }

    #[test]
    fn durations_read_well() {
        assert_eq!(duration(5), "5s");
        assert_eq!(duration(125), "2m05s");
        assert_eq!(duration(3720), "1h02m");
    }

    #[test]
    fn status_lists_holders_and_queue() {
        let now = SystemTime::now();
        let mut q = vec![
            entry(1, R, false),
            entry(2, O, false),
            entry(3, W, false),
            entry(4, W, true),
        ];
        q[0].since = Some(now - Duration::from_secs(65));
        let text = Status::new(&q, 4, now).plain();
        assert!(text.starts_with("slots: 1 of 4 in use\n"), "{text}");
        assert!(text.contains("exclusive: 1 waiting"), "{text}");
        assert!(
            text.contains("pid 101        1m05s  shared     cmd1"),
            "{text}"
        );
        assert!(text.contains("no slot    cmd2"), "{text}");
        let first = text.find(" 1. pid 104").expect(&text);
        let second = text.find(" 2. pid 103").expect(&text);
        assert!(first < second);
        let idle = Status::new(&[], 4, now).plain();
        assert_eq!(idle, "slots: 0 of 4 in use\nrunning: none\nqueue: empty\n");
    }
}

//! Builds the process of a top-level heavy command and puts it into a transient systemd user
//! scope inside its project's slice.
//!
//! How the scope is made: `berth` moves *itself* into a new scope and only then spawns the
//! command, which inherits the cgroup on fork. This is what `systemd-run --user --scope` does
//! before it execs, done in-process: a `StartTransientUnit` call to the user manager with
//! `PIDs=[berth's pid]`, then a wait for the start job's result (see `dbus.rs`). Every failure
//! (no socket, connection refused or not permitted, request refused, job failed, timeout)
//! happens before the command exists, so `berth` says why in one line and spawns the command
//! where it is. The command therefore runs exactly once, and a systemd failure can never be
//! mistaken for the command's exit status. The command is an ordinary child of `berth`: it keeps
//! the process group, session, controlling terminal, stdio, working directory and environment,
//! and `run.rs` waits for it and sees its exit status or signal directly.
//!
//! Slice names: a dash in a slice name is a hierarchy separator, so the project name is escaped
//! as `systemd-escape` does (`nx-rust` becomes `berth-nx\x2drust.slice`) and every project slice
//! is a direct child of `<slice>.slice`. The configuration key stays the plain project name.
//!
//! Limits are applied at run time through `SetUnitProperties` (`systemctl set-property
//! --runtime`), only for values that differ from what the slices' cgroup files show, so the
//! usual command costs a few file reads, and a changed configuration takes effect on the next
//! command. A value that is not configured is set back to systemd's default (`infinity`, weight
//! 100), so that removing it from the configuration takes effect too.

mod dbus;

use crate::config::Config;
use dbus::{Bus, Value};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

/// Longest wait for the user manager; past it the command runs without a scope.
const SYSTEMD_TIMEOUT: Duration = Duration::from_secs(5);

/// The command, to be spawned by the caller. Call it when the command may start: it moves the
/// calling process into the command's scope, which the command inherits.
pub fn command(cfg: &Config, project: &str, argv: &[String]) -> Command {
    if let Err(why) = enter_scope(cfg, project, argv) {
        eprintln!("berth: running without a systemd scope: {why}");
    }
    let mut command = Command::new(&argv[0]);
    command.args(&argv[1..]).envs(&cfg.env);
    command
}

fn enter_scope(cfg: &Config, project: &str, argv: &[String]) -> Result<(), String> {
    let parent = format!("{}.slice", cfg.slice);
    let slice = project_slice(&cfg.slice, project);
    let scope = scope_name();
    let mut bus = Bus::connect(&private_socket(), SYSTEMD_TIMEOUT)?;
    let job = bus.start_transient_unit(
        &scope,
        &[
            ("Slice", Value::Str(&slice)),
            ("Description", Value::Str(&description(argv))),
            // A scope whose command was killed (by the OOM killer, say) is failed; without
            // this it would stay listed until reset by hand.
            ("CollectMode", Value::Str("inactive-or-failed")),
            ("PIDs", Value::U32s(&[std::process::id()])),
        ],
    )?;
    let result = bus.wait_for_job(&job)?;
    if result != "done" {
        return Err(format!("systemd could not start {scope} (job {result})"));
    }
    let problems = apply_limits(&mut bus, cfg, project, &parent, &slice, &scope);
    if !problems.is_empty() {
        eprintln!("berth: slice limits not applied: {}", problems.join("; "));
    }
    Ok(())
}

/// `<slice>-<project>.slice`, the project escaped as by `systemd-escape`.
fn project_slice(slice: &str, project: &str) -> String {
    let mut name = format!("{slice}-");
    for (i, b) in project.bytes().enumerate() {
        if b.is_ascii_alphanumeric() || b == b':' || b == b'_' || (b == b'.' && i > 0) {
            name.push(b as char);
        } else {
            name.push_str(&format!("\\x{b:02x}"));
        }
    }
    name.push_str(".slice");
    name
}

/// Unique even when a scope of an earlier berth with the same pid is still alive because its
/// command left processes behind.
fn scope_name() -> String {
    let micros = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_micros());
    format!("berth-{}-{micros}.scope", std::process::id())
}

fn description(argv: &[String]) -> String {
    let mut text = format!("berth: {}", argv.join(" "));
    if text.len() > 200 {
        let mut end = 200;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        text.truncate(end);
    }
    text
}

fn private_socket() -> PathBuf {
    let runtime = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(format!("/run/user/{}", unsafe { libc::geteuid() })));
    runtime.join("systemd/private")
}

/// Brings the slices' properties in line with the configuration; returns what went wrong.
fn apply_limits(
    bus: &mut Bus,
    cfg: &Config,
    project: &str,
    parent: &str,
    slice: &str,
    scope: &str,
) -> Vec<String> {
    let own = cfg.project.get(project);
    let default = cfg.project.get("default");
    let weight = own
        .and_then(|p| p.cpu_weight)
        .or_else(|| default.and_then(|p| p.cpu_weight))
        .unwrap_or(100);
    let (high_key, high) = match (
        own.and_then(|p| p.memory_high.as_deref()),
        default.and_then(|p| p.memory_high.as_deref()),
    ) {
        (Some(high), _) => (format!("project.{project}.memory_high"), high),
        (None, Some(high)) => ("project.default.memory_high".into(), high),
        (None, None) => (String::new(), ""),
    };

    let mut problems = Vec::new();
    let mut limit = |key: &str, text: &str| match parse_limit(text) {
        Some(limit) => Some(limit),
        None => {
            problems.push(format!("{key} = {text:?} is not a size"));
            None
        }
    };
    let high = limit(&high_key, high);
    let parent_high = limit("memory_high", &cfg.memory_high);
    let parent_max = limit("memory_max", &cfg.memory_max);

    // Unknown directories (cgroup not where expected) make every value count as different.
    let (slice_dir, parent_dir) = match slice_dirs(parent, slice, scope) {
        Some((s, p)) => (Some(s), Some(p)),
        None => (None, None),
    };
    let file = |dir: &Option<PathBuf>, name: &str| dir.as_ref().map(|d| d.join(name));

    let mut wanted = Vec::new();
    if cgroup_weight(file(&slice_dir, "cpu.weight")) != Some(u64::from(weight)) {
        wanted.push(("CPUWeight", Value::U64(weight.into())));
    }
    if let Some(high) = high
        && !cgroup_limit_is(file(&slice_dir, "memory.high"), high)
    {
        wanted.push(("MemoryHigh", Value::U64(high.bytes())));
    }
    if !wanted.is_empty()
        && let Err(e) = bus.set_unit_properties(slice, &wanted)
    {
        problems.push(e);
    }

    let mut wanted = Vec::new();
    if let Some(high) = parent_high
        && !cgroup_limit_is(file(&parent_dir, "memory.high"), high)
    {
        wanted.push(("MemoryHigh", Value::U64(high.bytes())));
    }
    if let Some(max) = parent_max
        && !cgroup_limit_is(file(&parent_dir, "memory.max"), max)
    {
        wanted.push(("MemoryMax", Value::U64(max.bytes())));
    }
    if !wanted.is_empty()
        && let Err(e) = bus.set_unit_properties(parent, &wanted)
    {
        problems.push(e);
    }
    problems
}

/// The cgroup directories of the project slice and the parent slice, read from where this
/// process now is.
fn slice_dirs(parent: &str, slice: &str, scope: &str) -> Option<(PathBuf, PathBuf)> {
    let text = std::fs::read_to_string("/proc/self/cgroup").ok()?;
    let path = text.lines().find_map(|l| l.strip_prefix("0::"))?;
    let scope_dir = Path::new("/sys/fs/cgroup").join(path.trim_start_matches('/'));
    let slice_dir = scope_dir.parent()?;
    let parent_dir = slice_dir.parent()?;
    let named = |dir: &Path, name: &str| dir.file_name().is_some_and(|n| n == name);
    (named(&scope_dir, scope) && named(slice_dir, slice) && named(parent_dir, parent))
        .then(|| (slice_dir.to_path_buf(), parent_dir.to_path_buf()))
}

/// `cpu.weight`; a missing file means the cpu controller is off there, which acts as the
/// default weight 100.
fn cgroup_weight(file: Option<PathBuf>) -> Option<u64> {
    match std::fs::read_to_string(file?) {
        Ok(text) => text.trim().parse().ok(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some(100),
        Err(_) => None,
    }
}

/// Whether `memory.high` or `memory.max` holds `want`; a missing file means no limit.
fn cgroup_limit_is(file: Option<PathBuf>, want: Limit) -> bool {
    let Some(file) = file else { return false };
    let text = match std::fs::read_to_string(file) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => "max".into(),
        Err(_) => return false,
    };
    match (text.trim(), want) {
        ("max", Limit::Max) => true,
        // The kernel keeps whole pages.
        (actual, Limit::Bytes(n)) => actual.parse::<u64>().ok() == Some(n - n % page_size()),
        _ => false,
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Limit {
    Max,
    Bytes(u64),
}

impl Limit {
    /// As systemd's D-Bus properties take it: `u64::MAX` is `infinity`.
    fn bytes(self) -> u64 {
        match self {
            Limit::Max => u64::MAX,
            Limit::Bytes(n) => n,
        }
    }
}

/// A memory limit in systemd syntax: empty or `infinity`, bytes with an optional K, M, G, T, P
/// or E suffix (base 1024, fractions allowed), or a percentage of physical memory.
fn parse_limit(text: &str) -> Option<Limit> {
    let text = text.trim();
    if text.is_empty() || text == "infinity" {
        return Some(Limit::Max);
    }
    if let Some(percent) = text.strip_suffix('%') {
        let total = physical_memory()?;
        let scaled = decimal(percent.trim(), u128::from(total))? / 100;
        return (scaled <= u128::from(total)).then_some(Limit::Bytes(scaled as u64));
    }
    let (number, unit) = match text.find(|c: char| !(c.is_ascii_digit() || c == '.')) {
        Some(i) => (&text[..i], text[i..].trim()),
        None => (text, ""),
    };
    let shift = match unit.to_ascii_uppercase().as_str() {
        "" | "B" => 0,
        "K" => 10,
        "M" => 20,
        "G" => 30,
        "T" => 40,
        "P" => 50,
        "E" => 60,
        _ => return None,
    };
    let bytes = decimal(number, 1u128 << shift)?;
    u64::try_from(bytes)
        .ok()
        .filter(|&b| b < u64::MAX)
        .map(Limit::Bytes)
}

/// `number` (digits with an optional fraction) times `scale`, rounded down.
fn decimal(number: &str, scale: u128) -> Option<u128> {
    let (whole, fraction) = number.split_once('.').unwrap_or((number, ""));
    if whole.is_empty() && fraction.is_empty() || fraction.len() > 18 {
        return None;
    }
    let digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    if !digits(whole) || !digits(fraction) {
        return None;
    }
    let whole: u128 = if whole.is_empty() {
        0
    } else {
        whole.parse().ok()?
    };
    let fraction_value: u128 = if fraction.is_empty() {
        0
    } else {
        fraction.parse().ok()?
    };
    let denominator = 10u128.pow(fraction.len() as u32);
    whole
        .checked_mul(scale)?
        .checked_add(fraction_value.checked_mul(scale)? / denominator)
}

fn page_size() -> u64 {
    match unsafe { libc::sysconf(libc::_SC_PAGESIZE) } {
        n if n > 0 => n as u64,
        _ => 4096,
    }
}

fn physical_memory() -> Option<u64> {
    let pages = unsafe { libc::sysconf(libc::_SC_PHYS_PAGES) };
    (pages > 0).then(|| pages as u64 * page_size())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_slices_are_children_of_the_parent() {
        assert_eq!(project_slice("berth", "mara"), "berth-mara.slice");
        assert_eq!(project_slice("berth", "nx-rust"), r"berth-nx\x2drust.slice");
        assert_eq!(project_slice("berth", "a.b_c:d"), "berth-a.b_c:d.slice");
        assert_eq!(project_slice("berth", ".hidden"), r"berth-\x2ehidden.slice");
        assert_eq!(
            project_slice("berth", "a b/ü"),
            r"berth-a\x20b\x2f\xc3\xbc.slice"
        );
    }

    #[test]
    fn limits_parse_like_systemd() {
        assert_eq!(parse_limit(""), Some(Limit::Max));
        assert_eq!(parse_limit("infinity"), Some(Limit::Max));
        assert_eq!(parse_limit("4096"), Some(Limit::Bytes(4096)));
        assert_eq!(parse_limit("10G"), Some(Limit::Bytes(10 << 30)));
        assert_eq!(parse_limit("512M"), Some(Limit::Bytes(512 << 20)));
        assert_eq!(parse_limit("1.5K"), Some(Limit::Bytes(1536)));
        assert_eq!(parse_limit("2 g"), Some(Limit::Bytes(2 << 30)));
        let total = physical_memory().unwrap();
        assert_eq!(parse_limit("50%"), Some(Limit::Bytes(total / 2)));
        for bad in ["lots", "10X", "1.2.3G", "-1G", "G", "200%", "99999999E"] {
            assert_eq!(parse_limit(bad), None, "{bad}");
        }
    }

    #[test]
    fn long_descriptions_are_cut_on_a_character_boundary() {
        let text = description(&["ä".repeat(150)]);
        assert!(text.len() <= 200 && text.starts_with("berth: ä"));
    }
}

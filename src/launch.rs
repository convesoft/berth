//! Builds the process of a top-level heavy command and puts it into a transient systemd user
//! scope inside its project's slice.
//!
//! How the scope is made: `berth` moves *itself* into a new scope and only then spawns the
//! command, which inherits the cgroup on fork. This is what `systemd-run --user --scope` does
//! before it execs: a `StartTransientUnit` call to the user manager with `PIDs=[berth's pid]`,
//! made here through `busctl` on the user bus (see `busctl.rs`). The call returns before the
//! move is done (the process shows up in the scope a few milliseconds later), so berth then
//! waits until `/proc/self/cgroup` names the scope, which is the proof that the move happened.
//! Every failure (`busctl` missing, the bus unreachable, the request refused, no answer, no move
//! within a second) happens before the command exists, so `berth` says why in one line and
//! spawns the command where it is. The command therefore runs exactly once, and a systemd
//! failure can never be mistaken for the command's exit status. A move that arrives after berth
//! gave up takes only berth, not the command, which has already started. The command is an
//! ordinary child of `berth`: it keeps the process group, session, controlling terminal, stdio,
//! working directory and environment, and `run.rs` waits for it and sees its exit status or
//! signal directly.
//!
//! Placement: T3 Code runs its agents under `app-t3code-agents.slice`, below a CPU weight of 10
//! and memory ceilings that keep the desktop responsive. A command moved to a top-level slice
//! would escape them, so when berth starts inside a slice listed in `nest_under` its parent
//! slice is a child of that slice (`app-t3code-agents-berth.slice`); otherwise it is the
//! top-level `berth.slice`. berth sets properties only on its own slices, never on the slice it
//! nests under.
//!
//! Slice names: a dash in a slice name is a hierarchy separator, so the project name is escaped
//! as `systemd-escape` does (`nx-rust` becomes `berth-nx\x2drust.slice`) and every project slice
//! is a direct child of the parent slice. The configuration key stays the plain project name.
//!
//! Limits are applied at run time through `SetUnitProperties` (`systemctl set-property
//! --runtime`), only for values that differ from what the slices' cgroup files show, so the
//! usual command starts a single `busctl`, and a changed configuration takes effect on the next
//! command. A value that is not configured is set back to systemd's default (`infinity`, weight
//! 100), so that removing it from the configuration takes effect too.

pub(crate) mod busctl;

use crate::config::Config;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

/// Longest wait for an answer of the user manager; past it the command runs without a scope.
const SYSTEMD_TIMEOUT: Duration = Duration::from_secs(5);
/// Longest wait for the move into the new scope once the user manager has accepted it.
const MOVE_TIMEOUT: Duration = Duration::from_secs(1);
/// The move usually shows up within a millisecond of the answer, and one look at
/// `/proc/self/cgroup` costs microseconds.
const MOVE_POLL: Duration = Duration::from_micros(250);

// @mara implements REQ-SCOPE-FAILURE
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
    let parent = parent_slice(cfg, &own_cgroup().unwrap_or_default());
    let slice = project_slice(&parent, project);
    let scope = scope_name();
    let description = description(argv);
    let pid = std::process::id().to_string();
    #[rustfmt::skip]
    let properties = [
        &scope, "fail", "4",
        "Slice", "s", &slice,
        "Description", "s", &description,
        // A scope whose command was killed (by the OOM killer, say) is failed; without this it
        // would stay listed until reset by hand.
        "CollectMode", "s", "inactive-or-failed",
        "PIDs", "au", "1", &pid,
        "0",
    ];
    busctl::call(
        "StartTransientUnit",
        "ssa(sv)a(sa(sv))",
        &properties,
        SYSTEMD_TIMEOUT,
    )?;
    let cgroup = wait_for_move(&scope)?;
    let problems = apply_limits(cfg, project, &parent, &slice, &scope, &cgroup);
    if !problems.is_empty() {
        eprintln!("berth: slice limits not applied: {}", problems.join("; "));
    }
    Ok(())
}

/// This process's cgroup (v2) path, such as `/user.slice/…/app.slice/x.scope`.
pub(crate) fn own_cgroup() -> Option<String> {
    let text = std::fs::read_to_string("/proc/self/cgroup").ok()?;
    text.lines()
        .find_map(|l| l.strip_prefix("0::"))
        .map(String::from)
}

/// The parent slice of all heavy work: `<host>-<slice>.slice` when `cgroup` lies inside a slice
/// `<host>.slice` listed in `nest_under`, else the top-level `<slice>.slice`. Of several listed
/// slices the innermost wins, which lies inside the others. Only the part below the user manager
/// counts: the slices above it belong to the system manager, where the user manager cannot put
/// units.
fn parent_slice(cfg: &Config, cgroup: &str) -> String {
    let components: Vec<&str> = cgroup.split('/').collect();
    let below_manager = match components
        .iter()
        .position(|c| c.starts_with("user@") && c.ends_with(".service"))
    {
        Some(i) => &components[i + 1..],
        None => &components[..],
    };
    let listed = |stem: &str| {
        cfg.nest_under
            .iter()
            .any(|name| name.strip_suffix(".slice").unwrap_or(name) == stem)
    };
    match below_manager
        .iter()
        .rev()
        .filter_map(|c| c.strip_suffix(".slice"))
        .find(|stem| listed(stem))
    {
        Some(host) => format!("{host}-{}.slice", cfg.slice),
        None => format!("{}.slice", cfg.slice),
    }
}

/// `<parent>-<project>.slice`, the project escaped as by `systemd-escape`.
fn project_slice(parent: &str, project: &str) -> String {
    let mut name = format!("{}-", parent.strip_suffix(".slice").unwrap_or(parent));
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

/// Waits until this process is in `scope`; returns its cgroup path.
fn wait_for_move(scope: &str) -> Result<String, String> {
    let deadline = Instant::now() + MOVE_TIMEOUT;
    loop {
        if let Some(cgroup) = own_cgroup()
            && cgroup.rsplit('/').next() == Some(scope)
        {
            return Ok(cgroup);
        }
        if Instant::now() >= deadline {
            return Err(format!(
                "systemd accepted {scope} but did not move berth there within {} s",
                MOVE_TIMEOUT.as_secs()
            ));
        }
        std::thread::sleep(MOVE_POLL);
    }
}

// @mara implements REQ-SLICE-LIMITS
/// Brings the slices' properties in line with the configuration; returns what went wrong.
fn apply_limits(
    cfg: &Config,
    project: &str,
    parent: &str,
    slice: &str,
    scope: &str,
    cgroup: &str,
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
    let (slice_dir, parent_dir) = match slice_dirs(cgroup, parent, slice, scope) {
        Some((s, p)) => (Some(s), Some(p)),
        None => (None, None),
    };
    let file = |dir: &Option<PathBuf>, name: &str| dir.as_ref().map(|d| d.join(name));

    let mut wanted = Vec::new();
    if cgroup_weight(file(&slice_dir, "cpu.weight")) != Some(u64::from(weight)) {
        wanted.push(("CPUWeight", u64::from(weight)));
    }
    if let Some(high) = high
        && !cgroup_limit_is(file(&slice_dir, "memory.high"), high)
    {
        wanted.push(("MemoryHigh", high.bytes()));
    }
    if let Err(e) = set_properties(slice, &wanted) {
        problems.push(e);
    }

    let mut wanted = Vec::new();
    if let Some(high) = parent_high
        && !cgroup_limit_is(file(&parent_dir, "memory.high"), high)
    {
        wanted.push(("MemoryHigh", high.bytes()));
    }
    if let Some(max) = parent_max
        && !cgroup_limit_is(file(&parent_dir, "memory.max"), max)
    {
        wanted.push(("MemoryMax", max.bytes()));
    }
    if let Err(e) = set_properties(parent, &wanted) {
        problems.push(e);
    }
    problems
}

/// Sets integer properties of a unit until the user manager restarts; nothing to set starts
/// nothing.
fn set_properties(unit: &str, properties: &[(&str, u64)]) -> Result<(), String> {
    if properties.is_empty() {
        return Ok(());
    }
    let count = properties.len().to_string();
    let values: Vec<String> = properties.iter().map(|(_, v)| v.to_string()).collect();
    let mut args = vec![unit, "true", &count];
    for ((name, _), value) in properties.iter().zip(&values) {
        args.extend([*name, "t", value]);
    }
    busctl::call("SetUnitProperties", "sba(sv)", &args, SYSTEMD_TIMEOUT)
}

/// The cgroup directories of the project slice and the parent slice, from the cgroup path of
/// this process in its scope.
fn slice_dirs(cgroup: &str, parent: &str, slice: &str, scope: &str) -> Option<(PathBuf, PathBuf)> {
    let scope_dir = Path::new("/sys/fs/cgroup").join(cgroup.trim_start_matches('/'));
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
pub(crate) enum Limit {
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
pub(crate) fn parse_limit(text: &str) -> Option<Limit> {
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

pub(crate) fn physical_memory() -> Option<u64> {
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
    fn project_slices_nest_with_their_parent() {
        assert_eq!(
            project_slice("app-t3code-agents-berth.slice", "nx-rust"),
            r"app-t3code-agents-berth-nx\x2drust.slice"
        );
    }

    #[test]
    fn parent_slice_nests_under_a_listed_slice() {
        let cfg = Config::default();
        let manager = "/user.slice/user-1000.slice/user@1000.service";
        let agent = format!(
            "{manager}/app.slice/app-t3code.slice/app-t3code-agents.slice/\
             app-t3code-agents-3e6a353c30ad.slice/t3code-claude-ccec507b.scope"
        );
        assert_eq!(parent_slice(&cfg, &agent), "app-t3code-agents-berth.slice");
        // A berth inside a berth scope finds the same parent.
        let inner = format!(
            "{manager}/app.slice/app-t3code.slice/app-t3code-agents.slice/\
             app-t3code-agents-berth.slice/app-t3code-agents-berth-x.slice/berth-1-2.scope"
        );
        assert_eq!(parent_slice(&cfg, &inner), "app-t3code-agents-berth.slice");
        let terminal = format!("{manager}/app.slice/app-foot.slice/foot-1.scope");
        assert_eq!(parent_slice(&cfg, &terminal), "berth.slice");
        assert_eq!(parent_slice(&cfg, ""), "berth.slice");

        let off = Config {
            nest_under: Vec::new(),
            ..Config::default()
        };
        assert_eq!(parent_slice(&off, &agent), "berth.slice");

        // The innermost listed slice wins; a name may omit `.slice`.
        let both = Config {
            nest_under: vec!["app.slice".into(), "app-t3code".into()],
            slice: "b".into(),
            ..Config::default()
        };
        assert_eq!(parent_slice(&both, &agent), "app-t3code-b.slice");
        assert_eq!(parent_slice(&both, &terminal), "app-b.slice");

        // Slices of the system manager, above the user manager, do not count.
        let system = Config {
            nest_under: vec!["user.slice".into()],
            ..Config::default()
        };
        assert_eq!(parent_slice(&system, &agent), "berth.slice");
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

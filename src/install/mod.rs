//! `berth install` and `berth uninstall`: put berth into the user-level configuration of this
//! machine (the binary, the configuration file, the Claude Code and Codex hooks) and take it out
//! again. Each run prints its plan first, with a diff for every file it changes; `--dry-run`
//! stops there. README.md, "Installing", describes the steps.

mod codex;
mod diff;
mod edit;

use crate::config;
use codex::{AppServer, Hook};
use serde_json::{Value, json};
use std::fs;
use std::io::{ErrorKind, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};

const USAGE: &str = "\
usage: berth install [--dry-run] [--bin-dir DIR] [--config-dir DIR] [--config FILE]
                     [--claude-dir DIR] [--codex-home DIR] [--no-claude] [--no-codex]
       berth uninstall [--dry-run] [--bin-dir DIR] [--config-dir DIR]
                       [--claude-dir DIR] [--codex-home DIR] [--no-claude] [--no-codex]";

/// Output that cannot be written (a closed pipe) is dropped: it must not stop a run halfway.
macro_rules! out {
    ($($arg:tt)*) => {{
        let _ = writeln!(std::io::stdout(), $($arg)*);
    }};
}

macro_rules! err {
    ($($arg:tt)*) => {{
        let _ = writeln!(std::io::stderr(), $($arg)*);
    }};
}

/// Exit status when a step could not be done, so the installation or removal is incomplete.
const INCOMPLETE: u8 = 1;
const USAGE_ERROR: u8 = 2;

/// Found in every berth executable from this version on, so that `install` replaces and
/// `uninstall` removes only a berth, never another program that happens to be called `berth`.
const SIGNATURE: &[u8] = b"berth-executable-signature-1";

struct Options {
    dry_run: bool,
    bin_dir: PathBuf,
    config_file: PathBuf,
    config: Option<PathBuf>,
    claude_dir: PathBuf,
    codex_home: PathBuf,
    claude: bool,
    codex: bool,
}

enum Parsed {
    Run(Options),
    Help,
}

pub fn install(args: &[String]) -> ExitCode {
    let o = match options(args, true) {
        Ok(o) => o,
        Err(code) => return code,
    };
    let scratch = match Scratch::new() {
        Ok(s) => s,
        Err(e) => {
            err!("berth: {e}");
            return ExitCode::from(INCOMPLETE);
        }
    };
    let mut run = Run::default();
    if o.dry_run {
        out!("berth install --dry-run: the plan; nothing is changed");
    } else {
        out!("berth install: the plan");
    }
    let bin = o.bin_dir.join("berth");
    let binary = plan_binary(&bin, &mut run);
    let config = plan_config(&o, &mut run);
    let hooks_allowed = binary.is_some();
    if !hooks_allowed && (o.claude || o.codex) {
        run.problem(
            "hooks",
            "skipped: they would name a berth that is not installed".into(),
        );
    }
    let claude = match (o.claude, hooks_allowed) {
        (false, _) => skip("claude", "--no-claude"),
        (true, false) => None,
        (true, true) => plan_hook_file(
            "claude",
            &o.claude_dir.join("settings.json"),
            "claude",
            &hook_command(&bin, "claude"),
            &mut run,
        )
        .inspect(FileChange::show),
    };
    let codex = match (o.codex, hooks_allowed) {
        (false, _) => skip("codex", "--no-codex"),
        (true, false) => None,
        (true, true) => plan_codex(&o, &bin, &scratch, &mut run),
    };
    if o.dry_run {
        return run.finish(
            "dry run: nothing was changed",
            "dry run: nothing was changed; the installation would be incomplete",
        );
    }
    out!("applying:");
    let binary_ready = binary.is_some_and(|b| b.apply(&mut run));
    if let Some(c) = config {
        c.apply(&mut run);
    }
    if !binary_ready {
        if claude.is_some() || codex.is_some() {
            run.problem(
                "hooks",
                "not installed, because the binary is not in place".into(),
            );
        }
        return run.finish("berth is installed", "the installation is incomplete");
    }
    let mut harnesses = Vec::new();
    if claude.is_some_and(|c| c.apply(&mut run)) {
        harnesses.push("claude");
    }
    if codex.is_some_and(|c| apply_codex(c, &o, &scratch, &mut run)) {
        harnesses.push("codex");
    }
    out!("checks:");
    checks(&o, &bin, &harnesses, &scratch, &mut run);
    if harnesses.contains(&"claude") {
        say(
            "note",
            "",
            "running Claude Code sessions use the hook from their next command on",
        );
    }
    if harnesses.contains(&"codex") {
        say(
            "note",
            "",
            "a running Codex app server (T3 Code's) uses the hook in threads started or \
             resumed from now on; threads it already has open run without it until it restarts",
        );
    }
    run.finish("berth is installed", "the installation is incomplete")
}

pub fn uninstall(args: &[String]) -> ExitCode {
    let o = match options(args, false) {
        Ok(o) => o,
        Err(code) => return code,
    };
    let mut run = Run::default();
    if o.dry_run {
        out!("berth uninstall --dry-run: the plan; nothing is changed");
    } else {
        out!("berth uninstall: the plan");
    }
    let mut changes: Vec<FileChange> = Vec::new();
    if o.claude {
        let settings = o.claude_dir.join("settings.json");
        changes.extend(plan_unhook("claude", &settings, "claude", &mut run).map(|c| c.0));
        changes.iter().for_each(FileChange::show);
    } else {
        skip::<()>("claude", "--no-claude");
    }
    if o.codex {
        changes.extend(plan_codex_removal(&o, &mut run));
    } else {
        skip::<()>("codex", "--no-codex");
    }
    let binary = plan_binary_removal(&o.bin_dir.join("berth"), &mut run);
    say(
        "config",
        "keep",
        format!(
            "{} (uninstall leaves the configuration and the caches in place)",
            o.config_file.display()
        ),
    );
    if o.dry_run {
        return run.finish(
            "dry run: nothing was changed",
            "dry run: nothing was changed; some parts could not be removed",
        );
    }
    out!("applying:");
    for change in changes {
        change.apply(&mut run);
    }
    if let Some(binary) = binary {
        // A hook that is still there would name a missing program in every shell command.
        if run.problems == 0 {
            binary.apply(&mut run);
        } else {
            run.problem(
                "binary",
                format!(
                    "{} kept, because a hook may still name it",
                    binary.path.display()
                ),
            );
        }
    }
    run.finish(
        "berth is uninstalled; the backups (*.berth-backup-*) stay beside their files",
        "the removal is incomplete",
    )
}

fn options(args: &[String], install: bool) -> Result<Options, ExitCode> {
    match parse(args, install) {
        Ok(Parsed::Run(o)) => Ok(o),
        Ok(Parsed::Help) => {
            out!("{USAGE}");
            Err(ExitCode::SUCCESS)
        }
        Err(e) => {
            err!("berth: {e}\n{USAGE}");
            Err(ExitCode::from(USAGE_ERROR))
        }
    }
}

fn parse(args: &[String], install: bool) -> Result<Parsed, String> {
    let (mut dry_run, mut claude, mut codex) = (false, true, true);
    let (mut bin, mut config_dir, mut config, mut claude_dir, mut codex_home) =
        (None, None, None, None, None);
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        let (name, inline) = match arg.split_once('=') {
            Some((n, v)) if n.starts_with("--") => (n, Some(v)),
            _ => (arg.as_str(), None),
        };
        let slot: &mut Option<PathBuf> = match name {
            "-h" | "--help" => return Ok(Parsed::Help),
            "--dry-run" | "--no-claude" | "--no-codex" => {
                if inline.is_some() {
                    return Err(format!("{name} takes no value"));
                }
                match name {
                    "--dry-run" => dry_run = true,
                    "--no-claude" => claude = false,
                    _ => codex = false,
                }
                continue;
            }
            "--bin-dir" => &mut bin,
            "--config-dir" => &mut config_dir,
            "--config" if install => &mut config,
            "--claude-dir" => &mut claude_dir,
            "--codex-home" => &mut codex_home,
            _ => return Err(format!("unknown argument `{arg}`")),
        };
        let value = match inline {
            Some(v) => v.to_string(),
            None => it.next().cloned().unwrap_or_default(),
        };
        if value.is_empty() {
            return Err(format!("{name} needs a value"));
        }
        *slot = Some(PathBuf::from(value));
    }
    let home = env_path("HOME");
    let default = |var: &str, under_home: &str, option: &str| {
        env_path(var)
            .or_else(|| home.as_ref().map(|h| h.join(under_home)))
            .ok_or_else(|| format!("HOME is not set; pass {option}"))
    };
    let bin_dir = bin.map_or_else(|| default("", ".local/bin", "--bin-dir"), Ok)?;
    let config_dir =
        config_dir.map_or_else(|| default("XDG_CONFIG_HOME", ".config", "--config-dir"), Ok)?;
    let claude_dir = claude_dir.map_or_else(
        || default("CLAUDE_CONFIG_DIR", ".claude", "--claude-dir"),
        Ok,
    )?;
    let codex_home =
        codex_home.map_or_else(|| default("CODEX_HOME", ".codex", "--codex-home"), Ok)?;
    let abs = |p: PathBuf| std::path::absolute(&p).map_err(|e| format!("{}: {e}", p.display()));
    Ok(Parsed::Run(Options {
        dry_run,
        bin_dir: abs(bin_dir)?,
        config_file: abs(config_dir)?.join("berth").join("config.toml"),
        config: config.map(abs).transpose()?,
        claude_dir: abs(claude_dir)?,
        codex_home: abs(codex_home)?,
        claude,
        codex,
    }))
}

fn env_path(var: &str) -> Option<PathBuf> {
    if var.is_empty() {
        return None;
    }
    std::env::var_os(var)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

/// What the run reported as not done; any entry makes the exit status `INCOMPLETE`.
#[derive(Default)]
struct Run {
    problems: usize,
}

impl Run {
    fn problem(&mut self, label: &str, text: String) {
        err!("berth: {label}: {text}");
        self.problems += 1;
    }

    fn finish(self, success: &str, failure: &str) -> ExitCode {
        if self.problems == 0 {
            out!("{success}");
            ExitCode::SUCCESS
        } else {
            err!("berth: {failure} (see the messages above)");
            ExitCode::from(INCOMPLETE)
        }
    }
}

fn say(label: &str, verb: &str, text: impl std::fmt::Display) {
    out!("{label:<7} {verb:<8} {text}");
}

fn skip<T>(label: &str, why: &str) -> Option<T> {
    say(label, "skip", why);
    None
}

/// One file a run creates, changes or removes, with the content the plan was made from.
struct FileChange {
    label: &'static str,
    path: PathBuf,
    old: Option<Vec<u8>>,
    new: Option<Vec<u8>>,
    mode: u32,
    /// A text file: the plan shows a diff, and a backup is written before it changes.
    text: bool,
    note: String,
}

impl FileChange {
    fn new(
        label: &'static str,
        path: PathBuf,
        old: Option<Vec<u8>>,
        new: Option<Vec<u8>>,
        new_file_mode: u32,
    ) -> FileChange {
        let mode = fs::metadata(&path).map_or(new_file_mode, |m| m.permissions().mode() & 0o7777);
        FileChange {
            label,
            path,
            old,
            new,
            mode,
            text: true,
            note: String::new(),
        }
    }

    fn changes(&self) -> bool {
        self.old != self.new
    }

    fn verb(&self) -> &'static str {
        match (&self.old, &self.new) {
            (None, Some(_)) => "create",
            (Some(_), None) => "remove",
            _ if self.changes() => "change",
            _ => "keep",
        }
    }

    fn show(&self) {
        let mut note = self.note.clone();
        if self.text && self.old.is_some() && self.changes() {
            note.push_str(if note.is_empty() { "" } else { "; " });
            note.push_str("a backup is written first");
        }
        let note = if note.is_empty() {
            String::new()
        } else {
            format!(" ({note})")
        };
        say(
            self.label,
            self.verb(),
            format!("{}{note}", self.path.display()),
        );
        if self.text && self.changes() {
            let name = self.path.display().to_string();
            let text = |b: &Option<Vec<u8>>| {
                String::from_utf8_lossy(b.as_deref().unwrap_or(&[])).into_owned()
            };
            let from = if self.old.is_some() {
                name.as_str()
            } else {
                "/dev/null"
            };
            let to = if self.new.is_some() {
                name.as_str()
            } else {
                "/dev/null"
            };
            let diff = diff::unified(&text(&self.old), &text(&self.new), from, to);
            let _ = std::io::stdout().write_all(diff.as_bytes());
        }
    }

    /// Writes the change; false (after reporting why) when it could not.
    fn apply(&self, run: &mut Run) -> bool {
        if !self.changes() {
            return true;
        }
        match self.write() {
            Ok(backup) => {
                if let Some(b) = backup {
                    say(self.label, "backup", b.display());
                }
                let done = if self.new.is_some() {
                    "wrote"
                } else {
                    "removed"
                };
                say(self.label, done, self.path.display());
                true
            }
            Err(e) => {
                run.problem(self.label, format!("{}: {e}", self.path.display()));
                false
            }
        }
    }

    fn write(&self) -> Result<Option<PathBuf>, String> {
        if read(&self.path)? != self.old {
            return Err("changed since the plan was made; run berth again".into());
        }
        let backup = match &self.old {
            Some(old) if self.text => Some(write_backup(&self.path, old, self.mode)?),
            _ => None,
        };
        match &self.new {
            Some(data) => write_atomic(&self.path, data, self.mode)?,
            None => fs::remove_file(&self.path).map_err(|e| e.to_string())?,
        }
        Ok(backup)
    }
}

fn read(path: &Path) -> Result<Option<Vec<u8>>, String> {
    match fs::read(path) {
        Ok(data) => Ok(Some(data)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.to_string()),
    }
}

fn read_text(path: &Path) -> Result<Option<String>, String> {
    read(path)?
        .map(|data| String::from_utf8(data).map_err(|_| "not UTF-8 text".to_string()))
        .transpose()
}

/// A configuration file that is a symbolic link (into a dotfiles repository, say) is changed
/// where it points, so that the link stays.
fn real_path(path: &Path) -> PathBuf {
    match fs::symlink_metadata(path) {
        Ok(m) if m.file_type().is_symlink() => fs::canonicalize(path).unwrap_or(path.into()),
        _ => path.into(),
    }
}

/// Writes a temporary file in the same directory and renames it over `path`, so that a reader
/// (a harness reloading its settings, a berth starting from this path) sees the old file or the
/// new one, never a part.
fn write_atomic(path: &Path, data: &[u8], mode: u32) -> Result<(), String> {
    let dir = path.parent().ok_or("no parent directory")?;
    let name = path.file_name().ok_or("no file name")?.to_string_lossy();
    fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    let tmp = dir.join(format!(".{name}.berth-tmp-{}", std::process::id()));
    let _ = fs::remove_file(&tmp);
    let result = (|| {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(mode)
            .open(&tmp)?;
        file.write_all(data)?;
        file.set_permissions(fs::Permissions::from_mode(mode))?;
        file.sync_all()?;
        fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result.map_err(|e| e.to_string())
}

fn write_backup(path: &Path, data: &[u8], mode: u32) -> Result<PathBuf, String> {
    let name = path.file_name().ok_or("no file name")?.to_string_lossy();
    let stamp = utc_stamp(std::time::SystemTime::now());
    for n in 0..1000 {
        let suffix = if n == 0 {
            String::new()
        } else {
            format!("-{n}")
        };
        let backup = path.with_file_name(format!("{name}.berth-backup-{stamp}{suffix}"));
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(mode)
            .open(&backup)
        {
            Ok(mut file) => {
                file.write_all(data)
                    .and_then(|()| file.sync_all())
                    .map_err(|e| format!("cannot write the backup {}: {e}", backup.display()))?;
                return Ok(backup);
            }
            Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(format!("cannot write the backup {}: {e}", backup.display())),
        }
    }
    Err("cannot find a free name for the backup".into())
}

/// `20261115T113000Z`: the time in UTC, for backup names that sort by time.
fn utc_stamp(time: std::time::SystemTime) -> String {
    let secs = time
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let (days, rem) = ((secs / 86_400) as i64, secs % 86_400);
    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}{month:02}{day:02}T{:02}{:02}{:02}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

fn looks_like_berth(data: &[u8]) -> bool {
    // black_box keeps the signature in the executable as one piece of data, where a comparison
    // with a constant could otherwise be compiled into immediate operands.
    let signature = std::hint::black_box(SIGNATURE);
    data.windows(signature.len()).any(|w| w == signature)
}

fn plan_binary(bin: &Path, run: &mut Run) -> Option<FileChange> {
    let exe = match std::env::current_exe() {
        Ok(exe) => exe,
        Err(e) => {
            run.problem("binary", format!("cannot find the running executable: {e}"));
            return None;
        }
    };
    let data = match fs::read(&exe) {
        Ok(data) => data,
        Err(e) => {
            run.problem("binary", format!("{}: {e}", exe.display()));
            return None;
        }
    };
    let old = match read(bin) {
        Ok(old) => old,
        Err(e) => {
            run.problem("binary", format!("{}: {e}", bin.display()));
            return None;
        }
    };
    if old
        .as_ref()
        .is_some_and(|old| *old != data && !looks_like_berth(old))
    {
        run.problem(
            "binary",
            format!(
                "{} exists and is not berth; it is left alone (remove it, or pass --bin-dir)",
                bin.display()
            ),
        );
        return None;
    }
    let identical = old.as_ref() == Some(&data);
    let mut change = FileChange::new("binary", bin.into(), old, Some(data), 0o755);
    change.mode = 0o755;
    change.text = false;
    change.note = if identical {
        format!("identical to {}", exe.display())
    } else {
        format!("copy of {}", exe.display())
    };
    change.show();
    Some(change)
}

fn plan_binary_removal(bin: &Path, run: &mut Run) -> Option<FileChange> {
    match read(bin) {
        Ok(Some(old)) if looks_like_berth(&old) => {
            let mut change = FileChange::new("binary", bin.into(), Some(old), None, 0o755);
            change.text = false;
            change.show();
            Some(change)
        }
        Ok(Some(_)) => {
            say(
                "binary",
                "keep",
                format!("{} (not berth; left alone)", bin.display()),
            );
            None
        }
        Ok(None) => {
            say("binary", "absent", bin.display());
            None
        }
        Err(e) => {
            run.problem("binary", format!("{}: {e}", bin.display()));
            None
        }
    }
}

fn plan_config(o: &Options, run: &mut Run) -> Option<FileChange> {
    let path = real_path(&o.config_file);
    let invalid = |text: &str| {
        toml::from_str::<config::Config>(text)
            .err()
            .map(|e| e.message().to_string())
    };
    match read_text(&path) {
        Err(e) => {
            run.problem("config", format!("{}: {e}", path.display()));
            None
        }
        Ok(Some(text)) => {
            let mut note = "exists; install never overwrites it".to_string();
            if o.config.is_some() {
                note.push_str("; --config is not copied");
            }
            say("config", "keep", format!("{} ({note})", path.display()));
            if let Some(e) = invalid(&text) {
                err!(
                    "berth: warning: {} is not a valid berth configuration ({e}); until it is \
                     fixed, the hook passes every command unchanged",
                    path.display()
                );
            }
            None
        }
        Ok(None) => {
            let Some(src) = &o.config else {
                say(
                    "config",
                    "none",
                    format!(
                        "{} (no file: the defaults apply; --config FILE creates it)",
                        path.display()
                    ),
                );
                return None;
            };
            let text = match read_text(src) {
                Ok(Some(text)) => text,
                Ok(None) => {
                    run.problem("config", format!("{}: no such file", src.display()));
                    return None;
                }
                Err(e) => {
                    run.problem("config", format!("{}: {e}", src.display()));
                    return None;
                }
            };
            if let Some(e) = invalid(&text) {
                run.problem(
                    "config",
                    format!("{} is not a valid berth configuration: {e}", src.display()),
                );
                return None;
            }
            let mut change = FileChange::new("config", path, None, Some(text.into_bytes()), 0o644);
            change.note = format!("from {}", src.display());
            change.show();
            Some(change)
        }
    }
}

/// The hook command a harness runs: the installed berth by its absolute path, so that the hook
/// works whatever the harness's PATH holds.
fn hook_command(bin: &Path, harness: &str) -> String {
    let path = bin.to_string_lossy();
    let plain = path
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || "/._-+:@%,=".contains(c));
    let quoted = if plain {
        path.into_owned()
    } else {
        format!("'{}'", path.replace('\'', "'\\''"))
    };
    format!("{quoted} hook {harness}")
}

fn plan_hook_file(
    label: &'static str,
    file: &Path,
    harness: &str,
    command: &str,
    run: &mut Run,
) -> Option<FileChange> {
    let path = real_path(file);
    let old = match read_text(&path) {
        Ok(old) => old,
        Err(e) => {
            run.problem(label, format!("{}: {e}; left unchanged", path.display()));
            return None;
        }
    };
    match edit::add_hook(old.as_deref(), harness, command) {
        Ok(new) => Some(FileChange::new(
            label,
            path,
            old.map(String::into_bytes),
            Some(new.into_bytes()),
            0o600,
        )),
        Err(e) => {
            run.problem(label, format!("{}: {e}; left unchanged", path.display()));
            None
        }
    }
}

fn plan_unhook(
    label: &'static str,
    file: &Path,
    harness: &str,
    run: &mut Run,
) -> Option<(FileChange, edit::Removed)> {
    let path = real_path(file);
    let old = match read_text(&path) {
        Ok(Some(old)) => old,
        Ok(None) => {
            say(label, "absent", path.display());
            return None;
        }
        Err(e) => {
            run.problem(label, format!("{}: {e}; left unchanged", path.display()));
            return None;
        }
    };
    match edit::remove_hook(&old, harness) {
        Ok(Some(removed)) => {
            let new = removed.text.clone().into_bytes();
            let change = FileChange::new(label, path, Some(old.into_bytes()), Some(new), 0o600);
            Some((change, removed))
        }
        Ok(None) => {
            say(
                label,
                "keep",
                format!("{} (no berth hook in it)", path.display()),
            );
            None
        }
        Err(e) => {
            run.problem(label, format!("{}: {e}; left unchanged", path.display()));
            None
        }
    }
}

struct CodexPlan {
    hooks: FileChange,
    config: FileChange,
    trust: Vec<(String, String)>,
    command: String,
}

/// The Codex step needs the hash Codex computes for the new hook. The plan asks a Codex app
/// server in a scratch `CODEX_HOME` that holds the planned `hooks.json` (the hash does not depend
/// on where the file lies), so that the dry run can show the trust entry too.
fn plan_codex(o: &Options, bin: &Path, scratch: &Scratch, run: &mut Run) -> Option<CodexPlan> {
    let command = hook_command(bin, "codex");
    let hooks = plan_hook_file(
        "codex",
        &o.codex_home.join("hooks.json"),
        "codex",
        &command,
        run,
    )?;
    let planned = hooks.new.as_deref().unwrap_or_default();
    let trust = match planned_trust(o, scratch, planned, &command) {
        Ok(trust) => trust,
        Err(e) => {
            run.problem(
                "codex",
                format!(
                    "{e}. The Codex step is skipped: a Codex hook runs only with a trust entry \
                     whose hash only Codex computes"
                ),
            );
            return None;
        }
    };
    let config = match trust_change(o, &trust) {
        Ok(config) => config,
        Err(e) => {
            run.problem("codex", format!("{e}; the Codex step is skipped"));
            return None;
        }
    };
    hooks.show();
    config.show();
    Some(CodexPlan {
        hooks,
        config,
        trust,
        command,
    })
}

fn planned_trust(
    o: &Options,
    scratch: &Scratch,
    hooks_json: &[u8],
    command: &str,
) -> Result<Vec<(String, String)>, String> {
    let home = scratch.dir("codex-home")?;
    let file = home.join("hooks.json");
    fs::write(&file, hooks_json).map_err(|e| format!("{}: {e}", file.display()))?;
    let cwd = scratch.dir("cwd")?;
    let hooks = AppServer::start(&home, &cwd)?.hooks(&cwd)?;
    let ours = our_hooks(&hooks, command, &file);
    if ours.is_empty() {
        return Err("Codex does not list the planned hook".into());
    }
    let real = o.codex_home.join("hooks.json");
    ours.iter()
        .map(|h| {
            let position = h
                .key
                .strip_prefix(h.source_path.as_str())
                .and_then(|rest| rest.strip_prefix(':'))
                .ok_or_else(|| format!("Codex reports an unexpected hook key `{}`", h.key))?;
            Ok((format!("{}:{position}", real.display()), h.hash.clone()))
        })
        .collect()
}

fn our_hooks(hooks: &[Hook], command: &str, file: &Path) -> Vec<Hook> {
    hooks
        .iter()
        .filter(|h| {
            h.source == "user"
                && h.event == "preToolUse"
                && h.command == command
                && same_file(&h.source_path, file)
        })
        .cloned()
        .collect()
}

fn same_file(a: &str, b: &Path) -> bool {
    Path::new(a) == b
        || matches!((fs::canonicalize(a), fs::canonicalize(b)), (Ok(x), Ok(y)) if x == y)
}

fn trust_change(o: &Options, trust: &[(String, String)]) -> Result<FileChange, String> {
    let path = real_path(&o.codex_home.join("config.toml"));
    let old = read_text(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut text = old.clone().unwrap_or_default();
    for (key, hash) in trust {
        text = edit::set_trust(&text, key, hash).map_err(|e| format!("{}: {e}", path.display()))?;
    }
    let mut change = FileChange::new(
        "codex",
        path,
        old.map(String::into_bytes),
        Some(text.into_bytes()),
        0o600,
    );
    change.note = format!(
        "trust for {}",
        trust
            .iter()
            .map(|t| t.0.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    );
    Ok(change)
}

/// Writes `hooks.json`, asks the Codex app server of the real `CODEX_HOME` for the key and hash
/// of the hook, writes the trust entry, and asks again to confirm that Codex trusts it.
fn apply_codex(plan: CodexPlan, o: &Options, scratch: &Scratch, run: &mut Run) -> bool {
    if !plan.hooks.apply(run) {
        return false;
    }
    let file = o.codex_home.join("hooks.json");
    let untrusted = "hooks.json names berth, but Codex does not trust the hook yet; run `berth \
                     install` again";
    let cwd = match scratch.dir("cwd") {
        Ok(cwd) => cwd,
        Err(e) => {
            run.problem("codex", format!("{e}; {untrusted}"));
            return false;
        }
    };
    let mut server = match AppServer::start(&o.codex_home, &cwd) {
        Ok(server) => server,
        Err(e) => {
            run.problem("codex", format!("{e}; {untrusted}"));
            return false;
        }
    };
    let ours = match server.hooks(&cwd) {
        Ok(hooks) => our_hooks(&hooks, &plan.command, &file),
        Err(e) => {
            run.problem("codex", format!("{e}; {untrusted}"));
            return false;
        }
    };
    let trust: Vec<(String, String)> = ours
        .iter()
        .map(|h| (h.key.clone(), h.hash.clone()))
        .collect();
    if trust.is_empty() {
        run.problem(
            "codex",
            format!("Codex does not list the hook; {untrusted}"),
        );
        return false;
    }
    let config = if trust == plan.trust {
        plan.config
    } else {
        say(
            "codex",
            "note",
            "Codex reports another key or hash than planned; using Codex's",
        );
        match trust_change(o, &trust) {
            Ok(config) => {
                config.show();
                config
            }
            Err(e) => {
                run.problem("codex", format!("{e}; {untrusted}"));
                return false;
            }
        }
    };
    if !config.apply(run) {
        return false;
    }
    let confirmed = match server.hooks(&cwd) {
        Ok(hooks) => our_hooks(&hooks, &plan.command, &file),
        Err(e) => {
            run.problem("codex", format!("cannot confirm the trust: {e}"));
            return false;
        }
    };
    let mut ok = !confirmed.is_empty();
    for h in &confirmed {
        if h.trust == "trusted" && h.enabled {
            say(
                "codex",
                "trusted",
                format!("{} (Codex: trustStatus trusted)", h.key),
            );
        } else {
            ok = false;
            run.problem(
                "codex",
                format!(
                    "Codex reports {} as {}{}",
                    h.key,
                    h.trust,
                    if h.enabled { "" } else { " and disabled" }
                ),
            );
        }
    }
    ok
}

fn plan_codex_removal(o: &Options, run: &mut Run) -> Vec<FileChange> {
    let file = o.codex_home.join("hooks.json");
    let Some((change, removed)) = plan_unhook("codex", &file, "codex", run) else {
        return Vec::new();
    };
    change.show();
    let mut changes = vec![change];
    let path = real_path(&o.codex_home.join("config.toml"));
    match read_text(&path) {
        Ok(Some(old)) => {
            let is_ours = |p: &str| same_file(p, &file);
            match edit::rekey_trust(&old, &is_ours, &removed) {
                Ok(new) => {
                    let change = FileChange::new(
                        "codex",
                        path,
                        Some(old.into_bytes()),
                        Some(new.into_bytes()),
                        0o600,
                    );
                    change.show();
                    changes.push(change);
                }
                Err(e) => run.problem(
                    "codex",
                    format!(
                        "{}: {e}; remove the trust entry of berth's hook by hand",
                        path.display()
                    ),
                ),
            }
        }
        Ok(None) => {}
        Err(e) => run.problem("codex", format!("{}: {e}", path.display())),
    }
    changes
}

fn checks(o: &Options, bin: &Path, harnesses: &[&str], scratch: &Scratch, run: &mut Run) {
    let expected = format!("berth {}", env!("CARGO_PKG_VERSION"));
    match Command::new(bin).arg("--version").output() {
        Ok(out)
            if out.status.success() && String::from_utf8_lossy(&out.stdout).trim() == expected =>
        {
            say(
                "check",
                "ok",
                format!("{} --version: {expected}", bin.display()),
            );
        }
        Ok(out) => run.problem(
            "check",
            format!(
                "{} --version printed `{}`, not `{expected}`",
                bin.display(),
                String::from_utf8_lossy(&out.stdout).trim()
            ),
        ),
        Err(e) => run.problem("check", format!("{} does not run: {e}", bin.display())),
    }
    let path: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect())
        .unwrap_or_default();
    let bin_dir = &o.bin_dir;
    if path
        .iter()
        .any(|d| same_file(&d.to_string_lossy(), bin_dir))
    {
        say("check", "ok", format!("{} is on PATH", bin_dir.display()));
        let first = path
            .iter()
            .filter(|d| d.is_absolute())
            .map(|d| d.join("berth"))
            .find(|p| {
                fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
            });
        if let Some(first) = first.filter(|f| !same_file(&f.to_string_lossy(), bin)) {
            err!(
                "berth: warning: `berth` on PATH is {}, not {}; the hooks name the installed \
                 one by its path, but `berth status` typed in a shell runs the other",
                first.display(),
                bin.display()
            );
        }
    } else {
        err!(
            "berth: warning: {} is not on PATH; the hooks do not need it (they name berth by \
             its path), but `berth status` typed in a shell does",
            bin_dir.display()
        );
    }
    for harness in harnesses {
        match check_hook(bin, harness, &o.config_file, scratch) {
            Ok(rewritten) => say(
                "check",
                "ok",
                format!("berth hook {harness}: `cargo build` becomes `{rewritten}`"),
            ),
            Err(e) => run.problem("check", format!("berth hook {harness}: {e}")),
        }
    }
}

/// Pipes a `PreToolUse` event for `cargo build` into the installed hook, with the configuration
/// it will use and a scratch runtime directory, and returns the rewritten command.
fn check_hook(
    bin: &Path,
    harness: &str,
    config_file: &Path,
    scratch: &Scratch,
) -> Result<String, String> {
    let cwd = scratch.dir("cwd")?;
    let event = json!({
        "session_id": "berth-install-check",
        "transcript_path": "/dev/null",
        "cwd": cwd.to_string_lossy(),
        "permission_mode": "default",
        "hook_event_name": "PreToolUse",
        "tool_name": "Bash",
        "tool_input": {"command": "cargo build"},
    });
    let mut child = Command::new(bin)
        .args(["hook", harness])
        .env("BERTH_CONFIG", config_file)
        .env("BERTH_RUNTIME_DIR", scratch.0.join("runtime"))
        .current_dir(&cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("does not start: {e}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(event.to_string().as_bytes());
    }
    let out = child
        .wait_with_output()
        .map_err(|e| format!("did not finish: {e}"))?;
    let answer: Value = serde_json::from_slice(&out.stdout)
        .map_err(|_| "no rewrite (the hook printed no answer)".to_string())?;
    let output = &answer["hookSpecificOutput"];
    let command = output["updatedInput"]["command"]
        .as_str()
        .filter(|c| c.ends_with(" cargo build") && c.contains("berth"))
        .ok_or_else(|| format!("unexpected answer {answer}"))?;
    if harness == "codex" && output["permissionDecision"] != "allow" {
        return Err(format!("unexpected answer {answer}"));
    }
    Ok(command.to_string())
}

/// A private temporary directory for the run, removed at the end.
struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Result<Scratch, String> {
        let base = std::env::temp_dir();
        for n in 0..100 {
            let dir = base.join(format!("berth-install-{}-{n}", std::process::id()));
            match fs::DirBuilder::new().mode(0o700).create(&dir) {
                Ok(()) => return Ok(Scratch(dir)),
                Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(format!("cannot create {}: {e}", dir.display())),
            }
        }
        Err(format!("cannot create a directory in {}", base.display()))
    }

    fn dir(&self, name: &str) -> Result<PathBuf, String> {
        let dir = self.0.join(name);
        fs::create_dir_all(&dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
        Ok(dir)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, UNIX_EPOCH};

    #[test]
    fn backup_stamps_are_utc() {
        assert_eq!(utc_stamp(UNIX_EPOCH), "19700101T000000Z");
        let t = UNIX_EPOCH + Duration::from_secs(1_794_742_352);
        assert_eq!(utc_stamp(t), "20261115T113232Z");
        let leap = UNIX_EPOCH + Duration::from_secs(951_782_400);
        assert_eq!(utc_stamp(leap), "20000229T000000Z");
    }

    #[test]
    fn hook_commands_quote_odd_paths() {
        assert_eq!(
            hook_command(Path::new("/h/.local/bin/berth"), "claude"),
            "/h/.local/bin/berth hook claude"
        );
        assert_eq!(
            hook_command(Path::new("/my bin/berth"), "codex"),
            "'/my bin/berth' hook codex"
        );
        assert!(edit::is_berth_hook(
            &hook_command(Path::new("/my bin/berth"), "codex"),
            "codex"
        ));
    }

    #[test]
    fn this_executable_carries_the_signature() {
        assert!(!looks_like_berth(b"#!/bin/sh\necho berth\n"));
        let mut data = b"xx".to_vec();
        data.extend_from_slice(SIGNATURE);
        assert!(looks_like_berth(&data));
    }

    #[test]
    fn options_have_defaults_and_reject_unknown_ones() {
        let args = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let Ok(Parsed::Run(o)) = parse(
            &args(&[
                "--bin-dir=/b",
                "--config-dir",
                "/c",
                "--claude-dir",
                "/cl",
                "--codex-home",
                "/cx",
                "--no-codex",
                "--dry-run",
            ]),
            true,
        ) else {
            panic!("parse failed");
        };
        assert_eq!(o.bin_dir, Path::new("/b"));
        assert_eq!(o.config_file, Path::new("/c/berth/config.toml"));
        assert!(o.dry_run && o.claude && !o.codex);
        assert!(parse(&args(&["--config", "x"]), false).is_err());
        assert!(parse(&args(&["--bin-dir"]), true).is_err());
        assert!(parse(&args(&["--dry-run=1"]), true).is_err());
        assert!(parse(&args(&["cargo"]), true).is_err());
        assert!(matches!(parse(&args(&["--help"]), true), Ok(Parsed::Help)));
    }
}

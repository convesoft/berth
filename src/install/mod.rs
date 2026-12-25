//! Installation, sync, diagnosis and removal of the local binary and agent registrations.
//! Each operation that writes files prints its plan first. See README.md, "Installing".

mod antigravity;
mod codex;
mod diff;
mod edit;

use crate::config;
use crate::ui::{Format, Tone, clean, style};
use codex::{AppServer, Hook};
use serde_json::{Value, json};
use std::fs;
use std::io::{ErrorKind, IsTerminal, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};

// @mara implements REQ-CLI-OUTPUT
fn help(name: &str, action: Action) -> String {
    let (description, flags, examples) = match action {
        Action::Setup => (
            "Install or update Berth and its agent hooks.",
            "--dry-run                  Preview changes with file diffs
  --plain                    Print plain text and skip prompts
  --config FILE              Copy settings if no config exists
  --suggested-config         Save hardware settings if no config exists
  --agy-profiles POLICY      Choose symlink, separate, auto or skip for T3 profiles
                             auto links missing or broken profiles and updates existing files",
            format!(
                "berth {name} --dry-run\n  berth {name} --plain --suggested-config --agy-profiles=auto"
            ),
        ),
        Action::Uninstall => (
            "Remove Berth and its registrations.",
            "--dry-run                  Preview removal with file diffs
  --plain                    Print plain text",
            "berth uninstall --dry-run\n  berth uninstall".into(),
        ),
        Action::Doctor => (
            "Check settings, hooks and resources without changing them.",
            "--plain                    Print plain text
  --json                     Print a machine-readable report",
            "berth doctor\n  berth doctor --json".into(),
        ),
    };
    format!(
        "Usage
  berth {name} [options]

{description}

Options
  {flags}

Paths and agents
  --bin-dir DIR              Installation directory
  --config-dir DIR           Directory containing berth/config.toml
  --claude-dir DIR           Claude Code settings directory
  --codex-home DIR           Codex home
  --gemini-dir DIR           Antigravity home
  --t3-dir DIR               T3 Code home
  --no-claude | --no-codex | --no-antigravity   Skip an agent

Examples
  {examples}"
    )
}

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

mod diagnose;
mod menu;
pub use diagnose::doctor;

/// Exit status when a step could not be done, so the installation or removal is incomplete.
const INCOMPLETE: u8 = 1;
const USAGE_ERROR: u8 = 2;

/// Found in every berth executable from this version on, so that `install` replaces and
/// `uninstall` removes only a berth, never another program that happens to be called `berth`.
const SIGNATURE: &[u8] = b"berth-executable-signature-1";

#[derive(Clone, Copy, PartialEq)]
enum Profiles {
    Auto,
    Ask,
    Symlink,
    Separate,
    Skip,
}

#[derive(Clone, Copy, PartialEq)]
enum Action {
    Setup,
    Uninstall,
    Doctor,
}

enum ConfigSource {
    Ask,
    Suggested,
    File(PathBuf),
}

struct Options {
    format: Format,
    profiles: Profiles,
    dry_run: bool,
    bin_dir: PathBuf,
    config_file: PathBuf,
    config: ConfigSource,
    claude_dir: PathBuf,
    codex_home: PathBuf,
    /// Antigravity's own configuration directory, as `agy --gemini-dir` takes it.
    gemini_dir: PathBuf,
    /// T3 Code's home, whose Antigravity profiles are configuration directories of their own.
    t3_dir: PathBuf,
    claude: bool,
    codex: bool,
    antigravity: bool,
}

impl Options {
    fn interactive(&self) -> bool {
        !self.dry_run
            && self.format == Format::Terminal
            && std::io::stdin().is_terminal()
            && std::io::stderr().is_terminal()
    }
}

enum Parsed {
    Run(Options),
    Help(Format),
}

pub fn install(args: &[String]) -> ExitCode {
    setup("install", args)
}

pub fn sync(args: &[String]) -> ExitCode {
    setup("sync", args)
}

// @mara implements REQ-DRY-RUN
// @mara implements REQ-HOOK-SETUP
fn setup(action: &str, args: &[String]) -> ExitCode {
    let o = match options(action, args, Action::Setup) {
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
    let mut run = Run::start(&o, action);
    let bin = o.bin_dir.join("berth");
    let binary = plan_binary(&bin, &mut run);
    let config = match plan_config(&o, &mut run) {
        Ok(config) => config,
        Err(code) => return code,
    };
    let hooks_allowed = binary.is_some();
    if !hooks_allowed && (o.claude || o.codex || o.antigravity) {
        run.problem(
            "hooks",
            "skipped: they would name a berth that is not installed".into(),
        );
    }
    let claude = match (o.claude, hooks_allowed) {
        (false, _) => run.skip("claude", "--no-claude"),
        (true, false) => None,
        (true, true) => {
            let command = hook_command(&bin, "claude");
            plan_hook_file(
                "claude",
                &o.claude_dir.join("settings.json"),
                |old| edit::add_hook(old, "claude", &command),
                &mut run,
            )
            .inspect(|c| c.show(&run))
        }
    };
    let codex = match (o.codex, hooks_allowed) {
        (false, _) => run.skip("codex", "--no-codex"),
        (true, false) => None,
        (true, true) => plan_codex(&o, &bin, &scratch, &mut run),
    };
    let antigravity = if o.antigravity && hooks_allowed {
        match antigravity::plan(&o, &bin, &mut run) {
            Ok(plan) => plan,
            Err(code) => return code,
        }
    } else {
        if !o.antigravity {
            run.skip::<()>("antigravity", "--no-antigravity");
        }
        antigravity::Plan::default()
    };
    if o.dry_run {
        return run.finish(
            "dry run: nothing was changed",
            "dry run: nothing was changed; the installation would be incomplete",
        );
    }
    run.section("Results", "applying:");
    let binary_ready = binary.is_some_and(|b| b.apply(&mut run));
    if let Some(c) = config {
        c.apply(&mut run);
    }
    if !binary_ready {
        if claude.is_some() || codex.is_some() || !antigravity.is_empty() {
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
    if antigravity.apply(&mut run) {
        harnesses.push("antigravity");
    }
    if !run.terminal {
        out!("checks:");
    }
    checks(&o, &bin, &harnesses, &scratch, &mut run);
    if harnesses.contains(&"claude") {
        run.say(
            "note",
            "",
            if run.terminal {
                "Claude Code uses the hook on the next command."
            } else {
                "running Claude Code sessions use the hook from their next command on"
            },
        );
    }
    if harnesses.contains(&"codex") {
        run.say(
            "note",
            "",
            if run.terminal {
                "Codex uses the hook in new or resumed threads.\nRestart its app server for already open threads."
            } else {
                "a running Codex app server (T3 Code's) uses the hook in threads started or \
             resumed from now on; threads it already has open run without it until it restarts"
            },
        );
    }
    if harnesses.contains(&"antigravity") {
        run.say("note", "", if run.terminal {
            "Antigravity uses the hook at the next prompt.\nNew conversations also get the explanation.\nRun berth sync after creating a T3 profile."
        } else {
            ANTIGRAVITY_NOTE
        });
    }
    run.finish("berth is installed", "the installation is incomplete")
}

// @mara implements REQ-DRY-RUN
// @mara implements REQ-HOOK-SETUP
pub fn uninstall(args: &[String]) -> ExitCode {
    let o = match options("uninstall", args, Action::Uninstall) {
        Ok(o) => o,
        Err(code) => return code,
    };
    let mut run = Run::start(&o, "uninstall");
    let mut changes: Vec<FileChange> = Vec::new();
    if o.claude {
        let settings = o.claude_dir.join("settings.json");
        let remove = |old: &str| edit::remove_hook(old, "claude").map(|r| r.map(|r| r.text));
        changes
            .extend(plan_unhook("claude", &settings, remove, &mut run).inspect(|c| c.show(&run)));
    } else {
        run.skip::<()>("claude", "--no-claude");
    }
    if o.codex {
        changes.extend(plan_codex_removal(&o, &mut run));
    } else {
        run.skip::<()>("codex", "--no-codex");
    }
    if o.antigravity {
        for file in run.targets(&o, false) {
            let change = plan_unhook(
                "antigravity",
                &file,
                edit::remove_antigravity_hook,
                &mut run,
            );
            changes.extend(change.inspect(|c| c.show(&run)));
        }
    } else {
        run.skip::<()>("antigravity", "--no-antigravity");
    }
    let binary = plan_binary_removal(&o.bin_dir.join("berth"), &mut run);
    run.say(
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
    if !run.terminal || !changes.is_empty() || binary.is_some() {
        run.section("Results", "applying:");
    }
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

fn options(name: &str, args: &[String], action: Action) -> Result<Options, ExitCode> {
    match parse(args, action) {
        Ok(Parsed::Run(o)) => Ok(o),
        Ok(Parsed::Help(format)) => {
            crate::ui::print_help(&help(name, action), format == Format::Terminal);
            Err(ExitCode::SUCCESS)
        }
        Err(e) => {
            let example = match action {
                Action::Doctor => "--plain",
                Action::Setup => "--dry-run --suggested-config --agy-profiles=auto",
                Action::Uninstall => "--dry-run",
            };
            err!("berth: {e}\n  berth {name} {example}\nRun berth {name} --help for options.");
            Err(ExitCode::from(USAGE_ERROR))
        }
    }
}

fn parse(args: &[String], action: Action) -> Result<Parsed, String> {
    let (mut dry_run, mut claude, mut codex, mut antigravity) = (false, true, true, true);
    let (mut bin, mut config_dir, mut config, mut claude_dir, mut codex_home) =
        (None, None, None, None, None);
    let (mut gemini_dir, mut t3_dir) = (None, None);
    let mut profiles = Profiles::Ask;
    let mut suggested = false;
    let mut format = None;
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        let (name, inline) = match arg.split_once('=') {
            Some((n, v)) if n.starts_with("--") => (n, Some(v)),
            _ => (arg.as_str(), None),
        };
        let slot: &mut Option<PathBuf> = match name {
            "-h" | "--help" => {
                let format = format.unwrap_or_else(|| {
                    if it.any(|a| a == "--plain") {
                        Format::Plain
                    } else {
                        Format::auto()
                    }
                });
                return Ok(Parsed::Help(format));
            }
            "--plain" | "--json" if inline.is_none() => {
                if name == "--json" && action != Action::Doctor {
                    return Err("--json is only available for doctor, status and explain".into());
                }
                if format.is_some() {
                    return Err("choose one of --plain or --json".into());
                }
                format = Format::flag(name);
                continue;
            }
            "--dry-run" | "--no-claude" | "--no-codex" | "--no-antigravity" => {
                if inline.is_some() {
                    return Err(format!("{name} takes no value"));
                }
                match name {
                    "--dry-run" if action == Action::Doctor => {
                        return Err("--dry-run is not used with doctor".into());
                    }
                    "--dry-run" => dry_run = true,
                    "--no-claude" => claude = false,
                    "--no-codex" => codex = false,
                    _ => antigravity = false,
                }
                continue;
            }
            "--suggested-config" if action == Action::Setup => {
                if inline.is_some() {
                    return Err("--suggested-config takes no value".into());
                }
                suggested = true;
                continue;
            }
            "--agy-profiles" if action == Action::Setup => {
                profiles = match inline.or_else(|| it.next().map(String::as_str)) {
                    Some("symlink") => Profiles::Symlink,
                    Some("separate") => Profiles::Separate,
                    Some("auto") => Profiles::Auto,
                    Some("skip") => Profiles::Skip,
                    _ => return Err("--agy-profiles needs symlink, separate, auto or skip".into()),
                };
                continue;
            }
            "--bin-dir" => &mut bin,
            "--config-dir" => &mut config_dir,
            "--config" if action == Action::Setup => &mut config,
            "--claude-dir" => &mut claude_dir,
            "--codex-home" => &mut codex_home,
            "--gemini-dir" => &mut gemini_dir,
            "--t3-dir" => &mut t3_dir,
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
    if suggested && config.is_some() {
        return Err("choose one of --config or --suggested-config".into());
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
    let gemini_dir =
        gemini_dir.map_or_else(|| default("GEMINI_HOME", ".gemini", "--gemini-dir"), Ok)?;
    let t3_dir = t3_dir.map_or_else(|| default("T3CODE_HOME", ".t3", "--t3-dir"), Ok)?;
    let abs = |p: PathBuf| std::path::absolute(&p).map_err(|e| format!("{}: {e}", p.display()));
    Ok(Parsed::Run(Options {
        format: format.unwrap_or_else(Format::auto),
        profiles,
        dry_run,
        bin_dir: abs(bin_dir)?,
        config_file: abs(config_dir)?.join("berth").join("config.toml"),
        config: match config {
            Some(path) => ConfigSource::File(abs(path)?),
            None if suggested => ConfigSource::Suggested,
            None => ConfigSource::Ask,
        },
        claude_dir: abs(claude_dir)?,
        codex_home: abs(codex_home)?,
        gemini_dir: abs(gemini_dir)?,
        t3_dir: abs(t3_dir)?,
        claude,
        codex,
        antigravity,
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

struct Run {
    terminal: bool,
    diff: bool,
    problems: usize,
}

fn brief(text: &str) -> String {
    if let Ok(home) = std::env::var("HOME")
        && home.starts_with('/')
        && let Some(suffix) = text.strip_prefix(&home)
        && suffix.starts_with('/')
    {
        return format!("~{suffix}");
    }
    text.to_owned()
}

fn display_name(label: &str) -> &str {
    match label {
        "claude" => "Claude Code",
        "codex" => "Codex",
        "antigravity" => "Antigravity",
        _ => label,
    }
}

impl Run {
    fn start(o: &Options, action: &str) -> Self {
        let terminal = o.format == Format::Terminal;
        let preview = if o.dry_run { " --dry-run" } else { "" };
        let note = if o.dry_run {
            "; nothing is changed"
        } else {
            ""
        };
        let run = Self {
            terminal,
            diff: o.dry_run || !terminal,
            problems: 0,
        };
        run.section(
            &format!("berth {action}{preview}   Plan"),
            &format!("berth {action}{preview}: the plan{note}"),
        );
        run
    }

    fn section(&self, title: &str, plain: &str) {
        if self.terminal {
            out!("\n{}", style(Tone::Bold, title));
        } else {
            out!("{plain}");
        }
    }

    fn say(&self, label: &str, verb: &str, text: impl std::fmt::Display) {
        if !self.terminal {
            out!("{label:<7} {verb:<8} {text}");
            return;
        }
        let tone = match verb {
            "ok" | "linked" | "trusted" | "wrote" | "removed" => Tone::Good,
            "pending" | "remove" => Tone::Warn,
            "skip" | "keep" | "absent" | "none" | "" => Tone::Dim,
            _ => Tone::Accent,
        };
        let label = display_name(label);
        let value = text.to_string();
        let mut lines = value.lines();
        let first = clean(brief(lines.next().unwrap_or_default()));
        if label == "check" && verb == "ok" {
            out!("  {} {first}", style(Tone::Good, "✓"));
        } else if label == "note" {
            out!("  {first}");
        } else {
            out!(
                "  {label:<12} {}  {first}",
                style(tone, format_args!("{verb:<9}"))
            );
        }
        for line in lines {
            out!("    {}", clean(line));
        }
    }

    fn skip<T>(&self, label: &str, why: &str) -> Option<T> {
        self.say(label, "skip", why);
        None
    }

    fn targets(&mut self, o: &Options, install: bool) -> Vec<PathBuf> {
        antigravity_targets(o, install, |verb, text| {
            if verb == "error" {
                self.problem("antigravity", text);
            } else {
                self.say("antigravity", verb, text);
            }
        })
    }

    fn problem(&mut self, label: &str, text: String) {
        if self.terminal && std::io::stderr().is_terminal() {
            err!("berth: {}: {}", style(Tone::Bad, label), clean(text));
        } else {
            err!("berth: {label}: {text}");
        }
        self.problems += 1;
    }

    fn finish(self, success: &str, failure: &str) -> ExitCode {
        if self.problems == 0 {
            if self.terminal {
                out!("\n{}", style(Tone::Good, format_args!("✓ {success}")));
            } else {
                out!("{success}");
            }
            ExitCode::SUCCESS
        } else {
            err!("berth: {failure} (see the messages above)");
            ExitCode::from(INCOMPLETE)
        }
    }
}

/// One file a run creates, changes or removes, with the content the plan was made from.
struct FileChange {
    label: &'static str,
    path: PathBuf,
    old: Option<Vec<u8>>,
    new: Option<Vec<u8>>,
    mode: u32,
    repair_mode: bool,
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
            repair_mode: false,
            text: true,
            note: String::new(),
        }
    }

    fn changes(&self) -> bool {
        self.repair_mode || self.old != self.new
    }

    fn verb(&self) -> &'static str {
        match (&self.old, &self.new) {
            (None, Some(_)) => "create",
            (Some(_), None) => "remove",
            _ if self.changes() => "change",
            _ => "keep",
        }
    }

    fn show(&self, run: &Run) {
        let mut note = if run.terminal && !self.text && !self.repair_mode {
            String::new()
        } else {
            self.note.clone()
        };
        if self.text && self.old.is_some() && self.changes() {
            note.push_str(if note.is_empty() { "" } else { "; " });
            note.push_str("a backup is written first");
        }
        let note = if note.is_empty() {
            String::new()
        } else {
            format!(" ({note})")
        };
        run.say(
            self.label,
            self.verb(),
            format!("{}{note}", self.path.display()),
        );
        if run.diff && self.text && self.changes() {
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
            if run.terminal {
                for line in diff.lines() {
                    let tone = match line.as_bytes().first() {
                        Some(b'+') => Tone::Good,
                        Some(b'-') => Tone::Bad,
                        Some(b'@') => Tone::Accent,
                        _ => Tone::Dim,
                    };
                    out!("    {}", style(tone, line));
                }
            } else {
                let _ = std::io::stdout().write_all(diff.as_bytes());
            }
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
                    run.say(self.label, "backup", b.display());
                }
                let done = if self.new.is_some() {
                    "wrote"
                } else {
                    "removed"
                };
                run.say(self.label, done, self.path.display());
                true
            }
            Err(e) => {
                run.problem(self.label, format!("{}: {e}", self.path.display()));
                false
            }
        }
    }

    // @mara implements REQ-HOOK-SETUP
    /// Leaves a file alone that changed since the plan was made, such as settings an agent saved
    /// while setup waited at a prompt.
    fn write(&self) -> Result<Option<PathBuf>, String> {
        if (self.old.is_none() && self.path.is_symlink()) || read(&self.path)? != self.old {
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
        Err(e) if e.kind() == ErrorKind::NotFound && path.is_symlink() => {
            Err("broken symlink".into())
        }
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
    change.repair_mode = change.mode & 0o111 == 0;
    change.mode = 0o755;
    change.text = false;
    change.note = if identical && change.repair_mode {
        "restore execute permission".into()
    } else if identical {
        format!("identical to {}", exe.display())
    } else {
        format!("copy of {}", exe.display())
    };
    change.show(run);
    Some(change)
}

fn plan_binary_removal(bin: &Path, run: &mut Run) -> Option<FileChange> {
    match read(bin) {
        Ok(Some(old)) if looks_like_berth(&old) => {
            let mut change = FileChange::new("binary", bin.into(), Some(old), None, 0o755);
            change.text = false;
            change.show(run);
            Some(change)
        }
        Ok(Some(_)) => {
            run.say(
                "binary",
                "keep",
                format!("{} (not berth; left alone)", bin.display()),
            );
            None
        }
        Ok(None) => {
            run.say("binary", "absent", bin.display());
            None
        }
        Err(e) => {
            run.problem("binary", format!("{}: {e}", bin.display()));
            None
        }
    }
}

// @mara implements REQ-SETUP-MENU
fn plan_config(o: &Options, run: &mut Run) -> Result<Option<FileChange>, ExitCode> {
    let path = real_path(&o.config_file);
    let invalid = |text: &str| {
        toml::from_str::<config::Config>(text)
            .err()
            .map(|e| e.message().to_string())
    };
    Ok(match read_text(&path) {
        Err(e) => {
            run.problem("config", format!("{}: {e}", path.display()));
            None
        }
        Ok(Some(text)) => {
            let note = match (run.terminal, &o.config) {
                (true, ConfigSource::Ask) => "",
                (true, ConfigSource::File(_)) => " (--config ignored)",
                (true, ConfigSource::Suggested) => " (--suggested-config ignored)",
                (false, ConfigSource::Ask) => " (exists; install never overwrites it)",
                (false, ConfigSource::File(_)) => {
                    " (exists; install never overwrites it; --config is not copied)"
                }
                (false, ConfigSource::Suggested) => {
                    " (exists; install never overwrites it; --suggested-config is not written)"
                }
            };
            run.say("config", "keep", format!("{}{note}", path.display()));
            if let Some(e) = invalid(&text) {
                run.problem(
                    "config",
                    format!(
                        "{} is not a valid berth configuration ({e}). The hook passes commands unchanged until it is fixed",
                        path.display()
                    ),
                );
            }
            None
        }
        Ok(None) => {
            let ConfigSource::File(src) = &o.config else {
                if matches!(o.config, ConfigSource::Suggested) {
                    let text = crate::sizing::suggest();
                    let mut change =
                        FileChange::new("config", path, None, Some(text.into_bytes()), 0o644);
                    change.note = "suggested hardware settings".into();
                    change.show(run);
                    return Ok(Some(change));
                }
                if o.dry_run || o.interactive() {
                    let text = crate::sizing::suggest();
                    run.say("config", "suggest", format!("{}\n{text}", path.display()));
                    if !o.dry_run
                        && menu::choose(
                            "Save these suggested settings?",
                            &[("Yes, save settings", true), ("No, use defaults", false)],
                        )?
                    {
                        let change =
                            FileChange::new("config", path, None, Some(text.into_bytes()), 0o644);
                        change.show(run);
                        return Ok(Some(change));
                    }
                }
                run.say(
                    "config",
                    "none",
                    format!("{} (no file, using defaults)", path.display()),
                );
                return Ok(None);
            };
            let text = match read_text(src) {
                Ok(Some(text)) => text,
                Ok(None) => {
                    run.problem("config", format!("{}: no such file", src.display()));
                    return Ok(None);
                }
                Err(e) => {
                    run.problem("config", format!("{}: {e}", src.display()));
                    return Ok(None);
                }
            };
            if let Some(e) = invalid(&text) {
                run.problem(
                    "config",
                    format!("{} is not a valid berth configuration: {e}", src.display()),
                );
                return Ok(None);
            }
            let mut change = FileChange::new("config", path, None, Some(text.into_bytes()), 0o644);
            change.note = format!("from {}", src.display());
            change.show(run);
            Some(change)
        }
    })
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

/// Plans the change `edit` makes to a JSON hook file, from its old text (`None`: no file yet).
fn plan_hook_file(
    label: &'static str,
    file: &Path,
    edit: impl FnOnce(Option<&str>) -> Result<String, String>,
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
    match edit(old.as_deref()) {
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

/// Plans the removal of berth's hook from a JSON hook file: `remove` gives the new text, or
/// `None` when there is no berth hook in it.
fn plan_unhook(
    label: &'static str,
    file: &Path,
    remove: impl FnOnce(&str) -> Result<Option<String>, String>,
    run: &mut Run,
) -> Option<FileChange> {
    let path = real_path(file);
    let old = match read_text(&path) {
        Ok(Some(old)) => old,
        Ok(None) => {
            run.say(label, "absent", path.display());
            return None;
        }
        Err(e) => {
            run.problem(label, format!("{}: {e}; left unchanged", path.display()));
            return None;
        }
    };
    match remove(&old) {
        Ok(Some(new)) => Some(FileChange::new(
            label,
            path,
            Some(old.into_bytes()),
            Some(new.into_bytes()),
            0o600,
        )),
        Ok(None) => {
            run.say(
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
        |old| edit::add_hook(old, "codex", &command),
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
    hooks.show(run);
    config.show(run);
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
        run.say(
            "codex",
            "note",
            "Codex reports another key or hash than planned; using Codex's",
        );
        match trust_change(o, &trust) {
            Ok(config) => {
                config.show(run);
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
            run.say(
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
    let mut removed = edit::Removed::default();
    let remove = |old: &str| {
        Ok(edit::remove_hook(old, "codex")?.map(|r| {
            removed = r;
            removed.text.clone()
        }))
    };
    let Some(change) = plan_unhook("codex", &file, remove, run) else {
        return Vec::new();
    };
    change.show(run);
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
                    change.show(run);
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

/// The `hooks.json` files Antigravity reads. `agy` reads only `<gemini dir>/config/hooks.json`:
/// that of its own directory when started by hand, that of a T3 Code profile when T3 Code starts
/// it with `--gemini-dir <profile>`. T3 Code makes a new profile when its provider settings
/// change, so the profiles are looked up on every run. A missing main directory is created
/// only when a profile needs a link to it.
fn antigravity_targets(
    o: &Options,
    install: bool,
    mut report: impl FnMut(&str, String),
) -> Vec<PathBuf> {
    let mut files = Vec::new();
    if !install || o.gemini_dir.is_dir() {
        files.push(o.gemini_dir.join("config").join("hooks.json"));
    }
    let profiles = o.t3_dir.join("userdata/providers/antigravity");
    let mut none = || {
        report(
            "none",
            format!("{} (no T3 Code profile)", profiles.display()),
        )
    };
    match fs::read_dir(&profiles) {
        Ok(entries) => {
            let mut found: Vec<PathBuf> = entries
                .flatten()
                .map(|entry| entry.path().join("config"))
                .filter(|config| config.is_dir())
                .map(|config| config.join("hooks.json"))
                .collect();
            found.sort();
            if found.is_empty() {
                none();
            }
            files.extend(found);
        }
        Err(e) if e.kind() == ErrorKind::NotFound => none(),
        Err(e) => report("error", format!("{}: {e}", profiles.display())),
    }
    if files.is_empty() {
        report(
            "skip",
            format!("{} (no such directory)", o.gemini_dir.display()),
        );
    }
    // A gemini directory that is itself a T3 Code profile, or a link to one, is one file.
    let mut seen = Vec::new();
    files.retain(|file| {
        let id = identity(file);
        let first = !seen.contains(&id);
        seen.push(id);
        first
    });
    files
}

/// The file a path leads to, also when the file does not exist yet but its directory does.
fn identity(path: &Path) -> PathBuf {
    if let Ok(real) = fs::canonicalize(path) {
        return real;
    }
    match (path.parent().map(fs::canonicalize), path.file_name()) {
        (Some(Ok(dir)), Some(name)) => dir.join(name),
        _ => path.into(),
    }
}

const ANTIGRAVITY_NOTE: &str = "a running agy (T3 Code's) rewrites commands from its next \
prompt on; conversations started from now on also get the explanation. A T3 Code profile created \
later (when its Antigravity settings change) needs `berth sync`";

fn checks(o: &Options, bin: &Path, harnesses: &[&str], scratch: &Scratch, run: &mut Run) {
    let expected = format!("berth {}", env!("CARGO_PKG_VERSION"));
    match Command::new(bin).arg("--version").output() {
        Ok(out)
            if out.status.success() && String::from_utf8_lossy(&out.stdout).trim() == expected =>
        {
            run.say(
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
    match check_path(bin) {
        Ok(warning) => {
            if let Some(message) = warning {
                err!("berth: warning: {message}");
            }
            run.say("check", "ok", format!("{} is on PATH", o.bin_dir.display()));
        }
        Err(e) => err!("berth: warning: {e}"),
    }
    for harness in harnesses {
        match check_hook(bin, harness, scratch) {
            Ok(_) if run.terminal => {
                let check = if *harness == "antigravity" {
                    "command rewrite and session start"
                } else {
                    "command rewrite"
                };
                run.say(
                    "check",
                    "ok",
                    format!("{} · {check}", display_name(harness)),
                );
            }
            Ok(result) => run.say("check", "ok", format!("berth hook {harness}: {result}")),
            Err(e) => run.problem("check", format!("berth hook {harness}: {e}")),
        }
    }
}

fn check_path(bin: &Path) -> Result<Option<String>, String> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let mut first = None;
    for candidate in std::env::split_paths(&path).map(|d| d.join("berth")) {
        if same_file(&candidate.to_string_lossy(), bin) {
            // npm exec prepends its temporary launcher to PATH for this process only.
            return Ok(first.map(|p| format!("PATH selects {p} but hooks use {}", bin.display())));
        }
        if first.is_none()
            && !candidate.ends_with("node_modules/.bin/berth")
            && fs::metadata(&candidate)
                .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        {
            first = Some(candidate.display().to_string());
        }
    }
    Err(format!("{} is not on PATH", bin.display()))
}

/// A fresh installation can have no rules at all. Exercise the hook protocol with a known
/// rule in the scratch directory, independently of the user's command patterns.
fn check_hook(bin: &Path, harness: &str, scratch: &Scratch) -> Result<String, String> {
    let config_file = scratch.0.join("probe.toml");
    fs::write(&config_file, "shared = [\"cargo build\"]\n").map_err(|e| e.to_string())?;
    let cwd = scratch.dir("cwd")?;
    let cwd_text = cwd.to_string_lossy();
    let silent = "no rewrite (the hook printed no answer)";
    let hook = |event: Value| run_hook(bin, harness, &config_file, scratch, &cwd, &event);
    let became = |command: &str| format!("`cargo build` becomes `{command}`");
    let rewritten = |command: &Value| {
        command
            .as_str()
            .filter(|c| c.ends_with(" cargo build") && c.contains("berth"))
            .map(str::to_string)
    };
    if harness == "antigravity" {
        let answer = hook(json!({
            "hookEventName": "PreToolUse",
            "conversationId": "berth-install-check",
            "cwd": cwd_text,
            "workspacePaths": [cwd_text],
            "toolCall": {"id": "check", "name": "run_command",
                         "args": {"CommandLine": "cargo build"}},
        }))?
        .ok_or(silent)?;
        let command = rewritten(&answer["overwrite"]["CommandLine"])
            .filter(|_| answer["decision"] == "ask")
            .ok_or_else(|| format!("unexpected answer {answer}"))?;
        let answer = hook(json!({
            "hookEventName": "SessionStart",
            "conversationId": "berth-install-check",
            "cwd": cwd_text,
            "workspacePaths": [cwd_text],
        }))?
        .ok_or("the hook printed nothing for SessionStart")?;
        answer["injectSteps"][0]["systemMessage"]["systemMessage"]
            .as_str()
            .filter(|text| text.contains("berth"))
            .ok_or_else(|| format!("unexpected answer to SessionStart {answer}"))?;
        return Ok(format!(
            "{} (decision ask); SessionStart injects the explanation",
            became(&command)
        ));
    }
    let answer = hook(json!({
        "session_id": "berth-install-check",
        "transcript_path": "/dev/null",
        "cwd": cwd_text,
        "permission_mode": "default",
        "hook_event_name": "PreToolUse",
        "tool_name": "Bash",
        "tool_input": {"command": "cargo build"},
    }))?
    .ok_or(silent)?;
    let output = &answer["hookSpecificOutput"];
    let command = rewritten(&output["updatedInput"]["command"])
        .ok_or_else(|| format!("unexpected answer {answer}"))?;
    if harness == "codex" && output["permissionDecision"] != "allow" {
        return Err(format!("unexpected answer {answer}"));
    }
    Ok(became(&command))
}

/// Runs `<bin> hook <harness>` on one event and returns its answer; `None` when it printed none.
fn run_hook(
    bin: &Path,
    harness: &str,
    config_file: &Path,
    scratch: &Scratch,
    cwd: &Path,
    event: &Value,
) -> Result<Option<Value>, String> {
    let mut child = Command::new(bin)
        .args(["hook", harness])
        .env("BERTH_CONFIG", config_file)
        .env("BERTH_RUNTIME_DIR", scratch.0.join("runtime"))
        .current_dir(cwd)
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
    Ok(serde_json::from_slice(&out.stdout).ok())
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
                "--gemini-dir",
                "/g",
                "--t3-dir=/t",
                "--suggested-config",
                "--agy-profiles=auto",
                "--no-codex",
                "--no-antigravity",
                "--dry-run",
            ]),
            Action::Setup,
        ) else {
            panic!("parse failed");
        };
        assert_eq!(o.bin_dir, Path::new("/b"));
        assert_eq!(o.config_file, Path::new("/c/berth/config.toml"));
        assert_eq!(o.gemini_dir, Path::new("/g"));
        assert_eq!(o.t3_dir, Path::new("/t"));
        assert!(matches!(o.config, ConfigSource::Suggested));
        assert!(o.profiles == Profiles::Auto);
        assert!(
            parse(
                &args(&["--config", "x", "--suggested-config"]),
                Action::Setup
            )
            .is_err()
        );
        assert!(parse(&args(&["--suggested-config=yes"]), Action::Setup).is_err());
        assert!(parse(&args(&["--dry-run"]), Action::Doctor).is_err());
        assert!(o.dry_run && o.claude && !o.codex && !o.antigravity);
        assert!(parse(&args(&["--config", "x"]), Action::Uninstall).is_err());
        assert!(parse(&args(&["--bin-dir"]), Action::Setup).is_err());
        assert!(parse(&args(&["--dry-run=1"]), Action::Setup).is_err());
        assert!(parse(&args(&["cargo"]), Action::Setup).is_err());
        assert!(matches!(
            parse(&args(&["--help"]), Action::Setup),
            Ok(Parsed::Help(_))
        ));
    }
}

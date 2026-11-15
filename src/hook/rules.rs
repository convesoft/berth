//! What runs in a simple command: the wrappers in front of the program (`timeout`, `env`,
//! `npx`, `bash -c`, ...), and the built-in list of heavy and light commands (README.md,
//! "What is heavy").

use super::pattern::basename;
use super::shell::Word;
use std::ops::BitOrAssign;

/// The flags of `berth` that the hook adds (README.md, "Hook").
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Flags {
    pub exclusive: bool,
    pub no_cache: bool,
}

impl Flags {
    pub fn any(self) -> bool {
        self.exclusive || self.no_cache
    }

    /// The flags of `self` that `given` lacks.
    pub fn without(self, given: Flags) -> Flags {
        Flags {
            exclusive: self.exclusive && !given.exclusive,
            no_cache: self.no_cache && !given.no_cache,
        }
    }

    /// The flags as `berth` takes them, each after a space.
    pub fn text(self) -> &'static str {
        match (self.exclusive, self.no_cache) {
            (true, true) => " --exclusive --no-cache",
            (true, false) => " --exclusive",
            (false, true) => " --no-cache",
            (false, false) => "",
        }
    }
}

impl BitOrAssign for Flags {
    fn bitor_assign(&mut self, other: Flags) {
        self.exclusive |= other.exclusive;
        self.no_cache |= other.no_cache;
    }
}

/// `berth`'s own subcommands, as `src/main.rs` dispatches them: `berth status` runs the
/// subcommand, so a program of that name runs as `berth -- status`.
pub const SUBCOMMANDS: &[&str] = &["hook", "status", "install", "uninstall"];

pub fn is_subcommand(word: &str) -> bool {
    SUBCOMMANDS.contains(&word)
}

/// The wrapper chain of one simple command.
#[derive(Debug, Default)]
pub struct Chain {
    /// Index of the word in front of which the prefix goes.
    pub insert: usize,
    /// Indices of the words that are programs: the first program and each program a wrapper
    /// starts. Patterns and the built-in list are matched from each of them.
    pub positions: Vec<usize>,
    /// `BERTH_BYPASS=1` is assigned for the command.
    pub bypass: bool,
    /// `BERTH_NO_CACHE=1` is assigned in front of the command, so a prefix inserted after the
    /// assignments runs with it, as if given `--no-cache`.
    pub no_cache: bool,
    /// `env` assigns `BERTH_NO_CACHE=1` for what it runs, which a `berth` further on sees.
    env_no_cache: bool,
    /// Nothing runs (no words, or `command -v`).
    pub empty: bool,
    pub berth: Option<Berth>,
    /// Scripts that a shell or wrapper runs: `bash -c '...'`, `npx -c '...'`, `env -S '...'`.
    pub scripts: Vec<String>,
    /// A program that runs its arguments as a command: `xargs`, `find -exec`, `parallel`, `eval`.
    pub runs: Option<Runs>,
    /// A shell that reads its script from stdin (`bash`, `sh -s`).
    pub reads_stdin: bool,
}

/// `berth` is already in the chain.
#[derive(Debug, Clone, Copy)]
pub struct Berth {
    /// What it already has: `-x`/`--exclusive`, and `--no-cache` or `BERTH_NO_CACHE=1` in its
    /// environment.
    pub flags: Flags,
    /// The last of `berth` and its flags, the word after which a missing flag goes.
    pub last: usize,
    /// First word of what berth runs.
    pub below: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Runner {
    Xargs,
    Find,
    Parallel,
    Eval,
}

#[derive(Debug, Clone, Copy)]
pub struct Runs {
    pub runner: Runner,
    /// Words of the inner command.
    pub start: usize,
    pub end: usize,
}

const SHELLS: &[&str] = &["bash", "sh", "zsh", "dash", "ksh", "mksh", "ash"];

fn lit(words: &[Word], i: usize) -> Option<&str> {
    words.get(i).filter(|w| w.literal).map(|w| w.text.as_str())
}

fn is_option(word: &str) -> bool {
    word.len() > 1 && word.starts_with('-')
}

/// Skips the options of a wrapper (`values` take a separate value) and then `positional`
/// operands; returns the index of the program it runs.
fn after_options(words: &[Word], from: usize, values: &[&str], positional: usize) -> Option<usize> {
    let mut i = from;
    loop {
        // Options are written literally; a word with an expansion is an operand.
        let word = words.get(i)?;
        let w = word.text.as_str();
        if word.literal && w == "--" {
            i += 1;
            break;
        }
        if !(word.literal && is_option(w)) {
            break;
        }
        i += if values.contains(&w) { 2 } else { 1 };
    }
    i += positional;
    (i < words.len()).then_some(i)
}

pub fn chain(words: &[Word], self_path: Option<&str>) -> Chain {
    let mut c = Chain::default();
    let mut i = 0;
    while i < words.len() && words[i].assign {
        match words[i].text.as_str() {
            "BERTH_BYPASS=1" => c.bypass = true,
            "BERTH_NO_CACHE=1" => c.no_cache = true,
            _ => {}
        }
        i += 1;
    }
    // Shell builtins that run their arguments: the prefix goes after them, since `berth exec`
    // or `berth command` would look for a program of that name.
    loop {
        match lit(words, i) {
            Some("command") => {
                i += 1;
                loop {
                    match lit(words, i) {
                        Some("-p") => i += 1,
                        Some("--") => {
                            i += 1;
                            break;
                        }
                        Some(o) if is_option(o) => {
                            // `command -v` and `-V` only look the program up.
                            c.empty = true;
                            return c;
                        }
                        _ => break,
                    }
                }
            }
            Some("exec") => {
                i += 1;
                loop {
                    match lit(words, i) {
                        Some("-c" | "-l" | "-cl" | "-lc") => i += 1,
                        Some("-a") => i += 2,
                        Some("--") => {
                            i += 1;
                            break;
                        }
                        _ => break,
                    }
                }
            }
            Some("noglob" | "nocorrect") => i += 1,
            _ => break,
        }
    }
    if i >= words.len() {
        c.empty = true;
        return c;
    }
    c.insert = i;
    let mut j = i;
    while let Some(word) = lit(words, j) {
        c.positions.push(j);
        let name = basename(word);
        if name == "berth" || Some(word) == self_path {
            // `berth status` and the like run berth's own subcommands, which are not heavy; a
            // flag added in front would turn the subcommand into a program of that name.
            if lit(words, j + 1).is_some_and(is_subcommand) {
                c.empty = true;
                return c;
            }
            let mut flags = Flags {
                exclusive: false,
                no_cache: c.no_cache || c.env_no_cache,
            };
            let mut last = j;
            let mut k = j + 1;
            loop {
                match lit(words, k) {
                    Some("-x" | "--exclusive") => flags.exclusive = true,
                    Some("--no-cache") => flags.no_cache = true,
                    Some("--") => {
                        k += 1;
                        break;
                    }
                    _ => break,
                }
                last = k;
                k += 1;
            }
            c.berth = Some(Berth {
                flags,
                last,
                below: k,
            });
            break;
        }
        let next = match name {
            "timeout" => after_options(words, j + 1, &["-s", "--signal", "-k", "--kill-after"], 1),
            "env" => env(words, j + 1, &mut c),
            "nice" => after_options(words, j + 1, &["-n", "--adjustment"], 0),
            "ionice" => after_options(words, j + 1, &["-c", "--class", "-n", "--classdata"], 0)
                .filter(|_| {
                    !(j + 1..words.len()).any(|k| matches!(lit(words, k), Some("-p" | "--pid")))
                }),
            "nohup" | "setsid" => after_options(words, j + 1, &[], 0),
            "stdbuf" => after_options(
                words,
                j + 1,
                &["-i", "-o", "-e", "--input", "--output", "--error"],
                0,
            ),
            "taskset" => after_options(words, j + 1, &[], 1).filter(|_| {
                !(j + 1..words.len()).any(|k| matches!(lit(words, k), Some("-p" | "--pid")))
            }),
            "time" => after_options(words, j + 1, &["-f", "--format", "-o", "--output"], 0),
            "npx" | "pnpx" | "bunx" => npx(words, j + 1, &mut c),
            "pnpm" | "yarn" | "bun" | "npm" => runner(name, words, j + 1),
            "mise" => match lit(words, j + 1) {
                Some("exec" | "x") => (j + 2..words.len())
                    .find(|&k| lit(words, k) == Some("--"))
                    .map(|k| k + 1),
                _ => None,
            },
            "xargs" => {
                let start = after_options(
                    words,
                    j + 1,
                    &["-n", "-L", "-P", "-I", "-d", "-E", "-s", "-a"],
                    0,
                );
                if let Some(start) = start {
                    c.runs = Some(Runs {
                        runner: Runner::Xargs,
                        start,
                        end: words.len(),
                    });
                }
                None
            }
            "parallel" => {
                let start = after_options(
                    words,
                    j + 1,
                    &[
                        "-j", "-P", "-S", "-a", "-d", "-n", "-N", "-L", "-C", "-I", "--jobs",
                    ],
                    0,
                );
                if let Some(start) = start {
                    let end = (start..words.len())
                        .find(|&k| lit(words, k).is_some_and(|w| w.starts_with(":::")))
                        .unwrap_or(words.len());
                    c.runs = Some(Runs {
                        runner: Runner::Parallel,
                        start,
                        end,
                    });
                }
                None
            }
            "find" => {
                let exec = (j + 1..words.len()).find(|&k| {
                    matches!(lit(words, k), Some("-exec" | "-execdir" | "-ok" | "-okdir"))
                });
                if let Some(k) = exec {
                    let end = (k + 1..words.len())
                        .find(|&e| matches!(lit(words, e), Some(";" | "+")))
                        .unwrap_or(words.len());
                    if k + 1 < end {
                        c.runs = Some(Runs {
                            runner: Runner::Find,
                            start: k + 1,
                            end,
                        });
                    }
                }
                None
            }
            "eval" => {
                c.runs = Some(Runs {
                    runner: Runner::Eval,
                    start: j + 1,
                    end: words.len(),
                });
                None
            }
            shell if SHELLS.contains(&shell) => shell_args(words, j + 1, &mut c),
            _ => None,
        };
        match next {
            Some(k) if k < words.len() && k > j => j = k,
            _ => break,
        }
    }
    c
}

fn env(words: &[Word], from: usize, c: &mut Chain) -> Option<usize> {
    let mut k = from;
    loop {
        let word = words.get(k)?;
        if !word.literal {
            break;
        }
        let w = word.text.as_str();
        match w {
            "-i" | "--ignore-environment" | "-0" | "--null" | "-v" | "--debug" | "-" => k += 1,
            "-u" | "--unset" | "-C" | "--chdir" => k += 2,
            "-S" | "--split-string" => {
                if let Some(script) = words.get(k + 1) {
                    c.scripts.push(script.text.clone());
                }
                return None;
            }
            "--" => {
                k += 1;
                break;
            }
            _ if w.starts_with("--split-string=") => {
                c.scripts.push(w["--split-string=".len()..].to_string());
                return None;
            }
            _ if is_option(w) => k += 1,
            _ => break,
        }
    }
    while let Some(w) = words.get(k) {
        let assignment = w
            .text
            .split_once('=')
            .is_some_and(|(name, _)| is_name(name));
        if !assignment {
            break;
        }
        match w.text.as_str() {
            "BERTH_BYPASS=1" => c.bypass = true,
            "BERTH_NO_CACHE=1" => c.env_no_cache = true,
            _ => {}
        }
        k += 1;
    }
    Some(k)
}

fn is_name(s: &str) -> bool {
    let mut chars = s.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn npx(words: &[Word], from: usize, c: &mut Chain) -> Option<usize> {
    let mut k = from;
    loop {
        let w = lit(words, k)?;
        match w {
            "-p" | "--package" => k += 2,
            "-c" | "--call" => {
                if let Some(script) = words.get(k + 1) {
                    c.scripts.push(script.text.clone());
                }
                return None;
            }
            "--" => return Some(k + 1),
            _ if is_option(w) => k += 1,
            _ => return Some(k),
        }
    }
}

const PNPM_VALUES: &[&str] = &[
    "--filter",
    "-F",
    "--filter-prod",
    "-C",
    "--dir",
    "--workspace-concurrency",
    "--reporter",
    "--loglevel",
    "--changed-files-ignore-pattern",
    "--test-pattern",
    "--resume-from",
];
const NPM_VALUES: &[&str] = &["-w", "--workspace", "--prefix", "--loglevel"];
const YARN_VALUES: &[&str] = &["--cwd"];
const BUN_VALUES: &[&str] = &["--filter", "-F", "--cwd", "--elide-lines"];

/// The program a package manager runs: after `exec`/`dlx`/`x`, or the script or binary name of
/// `pnpm <name>`, `pnpm run <name>` and the like, which may name a tool such as `nx`.
fn runner(name: &str, words: &[Word], from: usize) -> Option<usize> {
    let texts: Vec<&str> = words[from..].iter().map(|w| w.text.as_str()).collect();
    let values = match name {
        "pnpm" => PNPM_VALUES,
        "npm" => NPM_VALUES,
        "yarn" => YARN_VALUES,
        _ => BUN_VALUES,
    };
    let sub = subcommand(&texts, values)?;
    let wrapper = match name {
        "pnpm" => matches!(texts[sub], "exec" | "dlx"),
        "npm" => matches!(texts[sub], "exec" | "x"),
        "yarn" => matches!(texts[sub], "exec" | "dlx"),
        _ => texts[sub] == "x",
    };
    if wrapper {
        let mut values = values.to_vec();
        values.extend(["--package", "-p"]);
        return subcommand(&texts[sub + 1..], &values).map(|i| from + sub + 1 + i);
    }
    if name == "npm" {
        return None;
    }
    if matches!(texts[sub], "run" | "run-script") {
        return subcommand(&texts[sub + 1..], values).map(|i| from + sub + 1 + i);
    }
    let builtins = match name {
        "pnpm" => PNPM_BUILTIN,
        "yarn" => YARN_BUILTIN,
        _ => BUN_BUILTIN,
    };
    if builtins.contains(&texts[sub]) || matches!(texts[sub], "test" | "t" | "tst") {
        return None;
    }
    Some(from + sub)
}

fn shell_args(words: &[Word], from: usize, c: &mut Chain) -> Option<usize> {
    let mut k = from;
    let mut command = false;
    let mut stdin = false;
    while let Some(w) = lit(words, k) {
        if w == "--" || w == "-" {
            k += 1;
            break;
        }
        if let Some(long) = w.strip_prefix("--") {
            k += if matches!(long, "rcfile" | "init-file") {
                2
            } else {
                1
            };
            continue;
        }
        if w.len() > 1 && (w.starts_with('-') || w.starts_with('+')) {
            let flags = &w[1..];
            if w.starts_with('-') {
                command |= flags.contains('c');
                stdin |= flags.contains('s');
            }
            k += if flags.ends_with('o') || flags.ends_with('O') {
                2
            } else {
                1
            };
            continue;
        }
        break;
    }
    if command {
        if let Some(script) = words.get(k) {
            c.scripts.push(script.text.clone());
        }
        return None;
    }
    if stdin || k >= words.len() {
        c.reads_stdin = true;
        return None;
    }
    // `bash script.sh`: the script is the program, so that patterns such as
    // `scripts/verify.sh` match it.
    Some(k)
}

/// The first operand: not an option (`-x`, `--x`, `+toolchain`) or the value of one of
/// `values`; after `--`, the next word.
pub fn subcommand(args: &[&str], values: &[&str]) -> Option<usize> {
    let mut i = 0;
    while let Some(a) = args.get(i) {
        if *a == "--" {
            return (i + 1 < args.len()).then_some(i + 1);
        }
        if a.len() > 1 && (a.starts_with('-') || a.starts_with('+')) {
            i += if values.contains(a) { 2 } else { 1 };
            continue;
        }
        return Some(i);
    }
    None
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Class {
    Heavy,
    Light,
    Unknown,
}

const CARGO_HEAVY: &[&str] = &[
    "build",
    "b",
    "check",
    "c",
    "test",
    "t",
    "run",
    "r",
    "bench",
    "doc",
    "d",
    "clippy",
    "fix",
    "rustc",
    "rustdoc",
    "install",
    "package",
    "publish",
    "nextest",
    "llvm-cov",
    "tarpaulin",
    "miri",
    "mutants",
    "fuzz",
    "hack",
    "udeps",
    "affected",
    "xtask",
    "zigbuild",
    "careful",
    "semver-checks",
];

/// Scripts that start a server or a watcher: they run for as long as the session and must not
/// hold a slot.
const DEV: &[&str] = &["dev", "start", "serve", "preview", "watch", "storybook"];

const PNPM_BUILTIN: &[&str] = &[
    "add",
    "install",
    "i",
    "update",
    "up",
    "upgrade",
    "remove",
    "rm",
    "uninstall",
    "un",
    "link",
    "ln",
    "unlink",
    "import",
    "rebuild",
    "rb",
    "prune",
    "fetch",
    "patch",
    "patch-commit",
    "patch-remove",
    "audit",
    "list",
    "ls",
    "ll",
    "la",
    "outdated",
    "why",
    "licenses",
    "store",
    "root",
    "bin",
    "config",
    "c",
    "get",
    "set",
    "init",
    "create",
    "env",
    "setup",
    "server",
    "publish",
    "pack",
    "deploy",
    "approve-builds",
    "ignored-builds",
    "self-update",
    "view",
    "info",
    "show",
    "v",
    "cache",
    "doctor",
    "login",
    "logout",
    "adduser",
    "whoami",
    "owner",
    "dist-tag",
    "search",
    "s",
    "sbom",
    "docs",
    "home",
    "repo",
    "bugs",
    "ping",
    "version",
    "help",
    "completion",
    "dedupe",
    "cat-file",
    "cat-index",
    "find-hash",
    "exec",
    "dlx",
];

const YARN_BUILTIN: &[&str] = &[
    "add",
    "install",
    "remove",
    "up",
    "upgrade",
    "upgrade-interactive",
    "info",
    "why",
    "list",
    "config",
    "init",
    "link",
    "unlink",
    "cache",
    "set",
    "plugin",
    "constraints",
    "dedupe",
    "npm",
    "pack",
    "patch",
    "patch-commit",
    "rebuild",
    "version",
    "bin",
    "outdated",
    "audit",
    "global",
    "licenses",
    "login",
    "logout",
    "owner",
    "publish",
    "tag",
    "team",
    "import",
    "autoclean",
    "check",
    "help",
    "node",
    "explain",
    "stage",
    "search",
    "create",
    "exec",
    "dlx",
];

const BUN_BUILTIN: &[&str] = &[
    "install",
    "i",
    "add",
    "a",
    "remove",
    "rm",
    "update",
    "link",
    "unlink",
    "pm",
    "init",
    "create",
    "c",
    "upgrade",
    "outdated",
    "publish",
    "patch",
    "patch-commit",
    "why",
    "info",
    "audit",
    "repl",
    "completions",
    "help",
    "exec",
    "x",
];

const NX_LIGHT: &[&str] = &[
    "show",
    "graph",
    "dep-graph",
    "reset",
    "clear-cache",
    "daemon",
    "report",
    "list",
    "g",
    "generate",
    "migrate",
    "init",
    "add",
    "connect",
    "connect-to-nx-cloud",
    "view-logs",
    "format",
    "format:check",
    "format:write",
    "sync",
    "sync:check",
    "watch",
    "release",
    "repair",
    "import",
    "login",
    "logout",
    "mcp",
    "configure-ai-agents",
    "completion",
    "register",
    "activate-powerpack",
];

const TURBO_LIGHT: &[&str] = &[
    "daemon",
    "prune",
    "login",
    "logout",
    "link",
    "unlink",
    "ls",
    "info",
    "gen",
    "generate",
    "query",
    "telemetry",
    "bin",
    "completion",
    "scan",
    "boundaries",
    "devtools",
    "watch",
];

fn dev(name: &str) -> bool {
    DEV.iter()
        .any(|d| name == *d || name.strip_prefix(d).is_some_and(|r| r.starts_with(':')))
}

/// Arguments that only ask for help or the version, before any `--`.
pub fn asks_for_help(args: &[&str]) -> bool {
    args.iter()
        .take_while(|a| **a != "--")
        .any(|a| matches!(*a, "--help" | "-h" | "--version" | "-V"))
}

/// The built-in list, for a program and its arguments (`words[0]` is the program).
pub fn builtin(words: &[&str]) -> Class {
    use Class::*;
    let Some((program, args)) = words.split_first() else {
        return Unknown;
    };
    let options = match args.iter().position(|a| *a == "--") {
        Some(i) => &args[..i],
        None => args,
    };
    let has = |names: &[&str]| options.iter().any(|a| names.contains(a));
    if asks_for_help(args) {
        return Light;
    }
    let sub = |values: &[&str]| subcommand(args, values).map(|i| (i, args[i]));
    let heavy_if = |heavy: bool| if heavy { Heavy } else { Unknown };
    match basename(program) {
        "cargo" | "cross" => match sub(&["-C", "--config", "-Z", "--color", "--manifest-path"]) {
            Some((_, "help")) => Light,
            Some((_, s)) => heavy_if(CARGO_HEAVY.contains(&s)),
            None => Unknown,
        },
        "pnpm" => package_manager(args, PNPM_VALUES, PNPM_BUILTIN, &["-v"]),
        "yarn" => {
            if has(&["-v"]) {
                return Light;
            }
            match sub(YARN_VALUES) {
                Some((i, "workspace")) => match args.get(i + 2..) {
                    Some(rest) if !rest.is_empty() => {
                        let mut inner = vec!["yarn"];
                        inner.extend_from_slice(rest);
                        builtin(&inner)
                    }
                    _ => Unknown,
                },
                Some((i, "workspaces")) => heavy_if(args.get(i + 1) == Some(&"foreach")),
                _ => package_manager(args, YARN_VALUES, YARN_BUILTIN, &[]),
            }
        }
        "npm" => {
            if has(&["-v"]) {
                return Light;
            }
            match sub(NPM_VALUES) {
                Some((
                    _,
                    "test" | "t" | "tst" | "install-test" | "it" | "install-ci-test" | "cit",
                )) => Heavy,
                Some((i, "run" | "run-script" | "rum" | "urn")) => {
                    script(&args[i + 1..], NPM_VALUES)
                }
                Some((_, "start")) => Light,
                _ => Unknown,
            }
        }
        "bun" => {
            if has(&["-v", "--revision"]) {
                return Light;
            }
            match sub(BUN_VALUES) {
                Some((_, "test" | "build")) => Heavy,
                Some((i, "run")) => match subcommand(&args[i + 1..], BUN_VALUES) {
                    Some(j) => bun_script(args[i + 1 + j]),
                    None => Unknown,
                },
                Some((_, s)) if BUN_BUILTIN.contains(&s) => Unknown,
                Some((_, s)) => bun_script(s),
                None => Unknown,
            }
        }
        "nx" => match sub(&[]) {
            Some((_, s)) if NX_LIGHT.contains(&s) || dev(s) => Light,
            Some((i, "run")) => {
                let target = args.get(i + 1).and_then(|t| t.split(':').nth(1));
                if target.is_some_and(dev) {
                    Light
                } else {
                    Heavy
                }
            }
            Some(_) => Heavy,
            None => Unknown,
        },
        "turbo" => match sub(&[]) {
            Some((_, s)) if TURBO_LIGHT.contains(&s) => Unknown,
            Some((i, "run")) => script(&args[i + 1..], &[]),
            Some((_, s)) if dev(s) => Light,
            Some(_) => Heavy,
            None => Unknown,
        },
        "make" | "gmake" => {
            let dry = has(&[
                "-n",
                "--dry-run",
                "--just-print",
                "--recon",
                "-q",
                "--question",
                "-p",
                "--print-data-base",
                "-v",
            ]);
            if dry
                || sub(&["-C", "-f", "--file", "-I", "-o", "-W"]).is_some_and(|(_, t)| t == "help")
            {
                Light
            } else {
                Heavy
            }
        }
        "ninja" => {
            if has(&["-n", "-t"]) {
                Light
            } else {
                Heavy
            }
        }
        "cmake" => heavy_if(has(&["--build"])),
        "ctest" | "eslint" => Heavy,
        "tsc" | "vue-tsc" | "tsgo" => {
            if has(&["-w", "--watch", "--init", "-v"]) {
                Light
            } else {
                Heavy
            }
        }
        "jest" => {
            if has(&["--watch", "--watchAll", "--listTests"]) {
                Light
            } else {
                Heavy
            }
        }
        "vitest" => {
            if matches!(sub(&[]), Some((_, "watch" | "dev"))) || has(&["-w", "--watch"]) {
                Light
            } else {
                Heavy
            }
        }
        "mocha" | "ava" | "tsup" | "rollup" => {
            if has(&["-w", "--watch"]) {
                Light
            } else {
                Heavy
            }
        }
        "webpack" => {
            if has(&["-w", "--watch"]) || matches!(sub(&[]), Some((_, "serve" | "watch"))) {
                Light
            } else {
                Heavy
            }
        }
        "vite" => match sub(&[]) {
            Some((_, "build" | "optimize")) => Heavy,
            _ => Light,
        },
        "next" => match sub(&[]) {
            Some((_, "build" | "lint")) => Heavy,
            Some((_, "dev" | "start")) => Light,
            _ => Unknown,
        },
        "ng" => match sub(&[]) {
            Some((_, "build" | "b" | "test" | "t" | "lint" | "e2e" | "extract-i18n")) => Heavy,
            Some((_, "serve" | "s")) => Light,
            _ => Unknown,
        },
        "playwright" => heavy_if(matches!(sub(&[]), Some((_, "test")))),
        "cypress" => heavy_if(matches!(sub(&[]), Some((_, "run")))),
        "lerna" => heavy_if(matches!(sub(&[]), Some((_, "run" | "exec")))),
        "wasm-pack" => heavy_if(matches!(sub(&[]), Some((_, "build" | "test")))),
        "maturin" => heavy_if(matches!(sub(&[]), Some((_, "build" | "develop")))),
        // Fast tools that a package manager may run by name (`pnpm prettier`).
        "prettier" | "oxfmt" | "biome" | "oxlint" | "dprint" => Light,
        _ => Unknown,
    }
}

/// pnpm and yarn: `test` and scripts are heavy, built-in commands are not, dev servers are light.
fn package_manager(args: &[&str], values: &[&str], builtins: &[&str], version: &[&str]) -> Class {
    if args.iter().any(|a| version.contains(a)) {
        return Class::Light;
    }
    match subcommand(args, values) {
        None => Class::Unknown,
        Some(i) => match args[i] {
            "test" | "t" | "tst" | "install-test" | "it" => Class::Heavy,
            "run" | "run-script" => script(&args[i + 1..], values),
            s if builtins.contains(&s) => Class::Unknown,
            s if dev(s) => Class::Light,
            _ => Class::Heavy,
        },
    }
}

/// The script name after `run`: heavy unless it starts a server or watcher.
fn script(args: &[&str], values: &[&str]) -> Class {
    match subcommand(args, values) {
        Some(i) if dev(args[i]) => Class::Light,
        Some(_) => Class::Heavy,
        None => Class::Unknown,
    }
}

/// `bun <name>` runs a script, or a file when the name looks like a path.
fn bun_script(name: &str) -> Class {
    if dev(name) {
        Class::Light
    } else if name.contains('/') || name.contains('.') {
        Class::Unknown
    } else {
        Class::Heavy
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn class(command: &str) -> Class {
        let words: Vec<&str> = command.split_whitespace().collect();
        builtin(&words)
    }

    #[test]
    fn cargo() {
        for heavy in [
            "cargo build",
            "cargo b",
            "cargo +nightly test -p x",
            "cargo -C dir check",
            "cargo --locked clippy --all-targets -- -D warnings",
            "cargo run -- --help",
            "cargo nextest run",
            "cargo llvm-cov --html",
            "cargo bench",
            "cargo doc --no-deps",
            "cargo install --path .",
            "cross build --target x",
            "/home/me/.cargo/bin/cargo test",
        ] {
            assert_eq!(class(heavy), Class::Heavy, "{heavy}");
        }
        for light in [
            "cargo --version",
            "cargo -V",
            "cargo build --help",
            "cargo help build",
        ] {
            assert_eq!(class(light), Class::Light, "{light}");
        }
        for unknown in [
            "cargo",
            "cargo fmt",
            "cargo fmt -- --check",
            "cargo metadata --format-version 1",
            "cargo tree -p x",
            "cargo add serde -F derive",
            "cargo update",
            "cargo clean",
            "cargo test-something",
        ] {
            assert_eq!(class(unknown), Class::Unknown, "{unknown}");
        }
    }

    #[test]
    fn node() {
        for heavy in [
            "pnpm test",
            "pnpm build",
            "pnpm lint",
            "pnpm run typecheck",
            "pnpm -r test",
            "pnpm --filter app test",
            "pnpm --filter=app build",
            "pnpm nx test app",
            "pnpm tsc --noEmit",
            "npm test",
            "npm run build",
            "npm -w app run test",
            "yarn test",
            "yarn build",
            "yarn run lint",
            "yarn workspace app test",
            "yarn workspaces foreach -A run build",
            "bun test",
            "bun run build",
            "bun build ./index.ts",
            "nx test app",
            "nx run app:build",
            "nx run-many -t build test",
            "nx affected -t lint",
            "nx e2e app-e2e",
            "jest",
            "vitest run",
            "vitest",
            "tsc --noEmit",
            "vue-tsc --noEmit",
            "eslint .",
            "turbo run build",
            "turbo build",
            "vite build",
            "next build",
            "playwright test",
            "webpack",
            "./node_modules/.bin/nx test app",
        ] {
            assert_eq!(class(heavy), Class::Heavy, "{heavy}");
        }
        for light in [
            "pnpm dev",
            "pnpm start",
            "pnpm run dev",
            "pnpm run dev:web",
            "pnpm --version",
            "pnpm -v",
            "npm start",
            "npm run dev",
            "yarn dev",
            "bun run dev",
            "nx show projects",
            "nx graph",
            "nx reset",
            "nx format:check --all",
            "nx serve app",
            "nx run app:serve",
            "nx g @nx/js:lib x",
            "vitest watch",
            "vitest --watch",
            "jest --watch",
            "tsc --watch",
            "vite",
            "vite preview",
            "prettier --check .",
        ] {
            assert_eq!(class(light), Class::Light, "{light}");
        }
        for unknown in [
            "pnpm install",
            "pnpm i",
            "pnpm add -D x",
            "pnpm --filter app add x",
            "pnpm exec tsc",
            "pnpm",
            "pnpm run",
            "npm install",
            "npm ci",
            "npm exec tsc",
            "yarn",
            "yarn install",
            "yarn add x",
            "bun install",
            "bun index.ts",
            "nx",
            "turbo prune app",
            "playwright install",
        ] {
            assert_eq!(class(unknown), Class::Unknown, "{unknown}");
        }
    }

    #[test]
    fn make_and_others() {
        assert_eq!(class("make"), Class::Heavy);
        assert_eq!(class("make -j8 test"), Class::Heavy);
        assert_eq!(class("make -C dir all"), Class::Heavy);
        assert_eq!(class("make -n"), Class::Light);
        assert_eq!(class("make help"), Class::Light);
        assert_eq!(class("ninja -C build"), Class::Heavy);
        assert_eq!(class("cmake --build build"), Class::Heavy);
        assert_eq!(class("cmake -S . -B build"), Class::Unknown);
        assert_eq!(class("git status"), Class::Unknown);
        assert_eq!(class("ls -la"), Class::Unknown);
    }

    fn words(command: &str) -> Vec<Word> {
        super::super::shell::parse(command)
            .unwrap()
            .simples
            .remove(0)
            .words
    }

    fn programs(command: &str) -> Vec<String> {
        let w = words(command);
        chain(&w, None)
            .positions
            .iter()
            .map(|&i| w[i].text.clone())
            .collect()
    }

    #[test]
    fn wrappers() {
        assert_eq!(programs("timeout 600 cargo test"), ["timeout", "cargo"]);
        assert_eq!(programs("timeout $T cargo test"), ["timeout", "cargo"]);
        assert_eq!(programs("env A=$(pwd) cargo test"), ["env", "cargo"]);
        assert_eq!(
            programs("timeout -k 5 -s KILL 10m cargo test"),
            ["timeout", "cargo"]
        );
        assert_eq!(programs("env -u X A=1 B=2 cargo test"), ["env", "cargo"]);
        assert_eq!(
            programs("nice -n 10 ionice -c3 cargo build"),
            ["nice", "ionice", "cargo"]
        );
        assert_eq!(
            programs("nohup stdbuf -oL cargo build"),
            ["nohup", "stdbuf", "cargo"]
        );
        assert_eq!(
            programs("/usr/bin/time -v cargo build"),
            ["/usr/bin/time", "cargo"]
        );
        assert_eq!(programs("npx -y jest"), ["npx", "jest"]);
        assert_eq!(programs("pnpm --filter a exec tsc -b"), ["pnpm", "tsc"]);
        assert_eq!(programs("pnpm dlx vitest"), ["pnpm", "vitest"]);
        assert_eq!(programs("pnpm nx show projects"), ["pnpm", "nx"]);
        assert_eq!(programs("pnpm run nx test"), ["pnpm", "nx"]);
        assert_eq!(programs("npm exec -- tsc"), ["npm", "tsc"]);
        assert_eq!(programs("npm run build"), ["npm"]);
        assert_eq!(programs("bunx tsc"), ["bunx", "tsc"]);
        assert_eq!(programs("mise exec node@22 -- pnpm test"), ["mise", "pnpm"]);
        assert_eq!(
            programs("bash scripts/verify.sh full"),
            ["bash", "scripts/verify.sh"]
        );
        assert_eq!(programs("$CARGO test"), Vec::<String>::new());
        let w = words("A=1 command cargo test");
        let c = chain(&w, None);
        assert_eq!(c.insert, 2);
        let w = words("exec -a x cargo test");
        assert_eq!(chain(&w, None).insert, 3);
        assert!(chain(&words("command -v cargo"), None).empty);
    }

    #[test]
    fn scripts_and_runners() {
        let c = chain(&words("bash -lc 'cd x && cargo test'"), None);
        assert_eq!(c.scripts, ["cd x && cargo test"]);
        let c = chain(&words("sh -e -c \"cargo test\" arg0"), None);
        assert_eq!(c.scripts, ["cargo test"]);
        assert!(chain(&words("bash -s"), None).reads_stdin);
        assert!(chain(&words("bash"), None).reads_stdin);
        let c = chain(&words("xargs -n1 -I{} cargo test -p {}"), None);
        let runs = c.runs.unwrap();
        assert_eq!((runs.runner, runs.start), (Runner::Xargs, 3));
        let c = chain(
            &words("find . -name Cargo.toml -execdir cargo test \\;"),
            None,
        );
        let runs = c.runs.unwrap();
        assert_eq!((runs.runner, runs.start, runs.end), (Runner::Find, 5, 7));
        let c = chain(&words("timeout 5 berth -x -- cargo test"), Some("/x/berth"));
        let b = c.berth.unwrap();
        assert_eq!((b.last, b.below), (3, 5));
        assert_eq!(
            b.flags,
            Flags {
                exclusive: true,
                no_cache: false
            }
        );
        let b = chain(&words("berth --no-cache cargo test"), None)
            .berth
            .unwrap();
        assert_eq!(
            (b.flags.exclusive, b.flags.no_cache, b.last),
            (false, true, 1)
        );
        let given = |command: &str| chain(&words(command), None).berth.map(|b| b.flags.no_cache);
        assert_eq!(given("BERTH_NO_CACHE=1 berth cargo test"), Some(true));
        assert_eq!(given("env BERTH_NO_CACHE=1 berth cargo test"), Some(true));
        assert_eq!(given("berth env BERTH_NO_CACHE=1 cargo test"), Some(false));
        assert_eq!(given("BERTH_NO_CACHE=0 berth cargo test"), Some(false));
        assert!(chain(&words("BERTH_NO_CACHE=1 cargo test"), None).no_cache);
        assert!(!chain(&words("env BERTH_NO_CACHE=1 cargo test"), None).no_cache);
        // berth's own subcommands run nothing heavy; `--` makes the word a program.
        assert!(chain(&words("berth status"), None).empty);
        assert!(chain(&words("/x/berth hook claude"), Some("/x/berth")).empty);
        let b = chain(&words("berth -- status"), None).berth.unwrap();
        assert_eq!((b.last, b.below), (0, 2));
        assert!(chain(&words("berth -x status"), None).berth.is_some());
        let c = chain(&words("/opt/b/run cargo test"), Some("/opt/b/run"));
        assert!(c.berth.is_some());
        assert!(chain(&words("BERTH_BYPASS=1 cargo test"), None).bypass);
        assert!(chain(&words("env BERTH_BYPASS=1 cargo test"), None).bypass);
        assert!(!chain(&words("BERTH_BYPASS=0 cargo test"), None).bypass);
    }
}

//! Decides what the hook does with a command string: let it pass, rewrite it with the prefix in
//! front of each heavy simple command, or refuse it and show the prefixed form.

use super::pattern::Pattern;
use super::rules::{self, Chain, Class, Flags, Runner};
use super::shell::{self, Construct, Place, Script, Simple, Word};
use crate::config::Config;
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::path::{Component, Path, PathBuf};

/// The configured patterns, compiled once per event.
pub struct Patterns {
    light: Vec<Pattern>,
    heavy: Vec<Pattern>,
    projects: BTreeMap<String, ProjectPatterns>,
    /// Some project table has patterns, so the project of a directory matters.
    per_project: bool,
}

#[derive(Default)]
struct ProjectPatterns {
    heavy: Vec<Pattern>,
    exclusive: Vec<Pattern>,
    no_cache: Vec<Pattern>,
}

fn compile(list: &[String]) -> Vec<Pattern> {
    list.iter().filter_map(|p| Pattern::parse(p)).collect()
}

impl Patterns {
    pub fn new(cfg: &Config) -> Patterns {
        let projects: BTreeMap<String, ProjectPatterns> = cfg
            .project
            .iter()
            .map(|(name, p)| {
                let patterns = ProjectPatterns {
                    heavy: compile(&p.heavy),
                    exclusive: compile(&p.exclusive),
                    no_cache: compile(&p.no_cache),
                };
                (name.clone(), patterns)
            })
            .collect();
        Patterns {
            light: compile(&cfg.light),
            heavy: compile(&cfg.heavy),
            per_project: projects
                .values()
                .any(|p| !p.heavy.is_empty() || !p.exclusive.is_empty() || !p.no_cache.is_empty()),
            projects,
        }
    }

    /// The table of the project, else `[project.default]`.
    fn project(&self, name: &str) -> Option<&ProjectPatterns> {
        self.projects
            .get(name)
            .or_else(|| self.projects.get("default"))
    }
}

pub struct Context<'a> {
    pub patterns: &'a Patterns,
    /// The working directory of the event.
    pub cwd: PathBuf,
    pub home: Option<PathBuf>,
    /// The project of a directory (`project::of_dir` outside tests).
    pub project_of: &'a dyn Fn(&Path) -> String,
    /// The prefix to insert, quoted for the shell: `berth` or the path of this executable.
    pub prefix: String,
    /// The path of this executable, also recognised as an existing prefix.
    pub self_path: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    Pass,
    Rewrite {
        command: String,
        /// The hook added `--exclusive` somewhere.
        exclusive: bool,
        /// The hook added `--no-cache` somewhere.
        no_cache: bool,
        /// A rewritten command is under the `time` keyword, which now also times the wait.
        time: bool,
    },
    Refuse {
        reason: String,
    },
}

pub fn analyze(cx: &Context, command: &str) -> Decision {
    let a = Analyzer {
        cx,
        projects: RefCell::new(HashMap::new()),
    };
    let script = match shell::parse(command) {
        Ok(script) => script,
        Err(_) => {
            return match a.crude(command, &cx.cwd) {
                None => Decision::Pass,
                Some(found) => Decision::Refuse {
                    reason: a.unparsed_reason(&found),
                },
            };
        }
    };
    let mut plan = Plan::default();
    for s in &script.simples {
        let dir = a.resolve(&cx.cwd, &s.dir);
        let verdict = a.verdict(&s.words, s.time, &dir, 0);
        plan.add(&cx.prefix, verdict, s.place, s.time);
    }
    for heredoc in &script.heredocs {
        if !a.feeds_shell(&script, heredoc.owner) {
            continue;
        }
        let dir = a.resolve(&cx.cwd, &script.simples[heredoc.owner].dir);
        let (start, end) = heredoc.body;
        match shell::parse_range(command, start, end) {
            Ok(body) => {
                for s in &body.simples {
                    let verdict = a.verdict(&s.words, s.time, &a.resolve(&dir, &s.dir), 1);
                    plan.add(
                        &cx.prefix,
                        verdict,
                        Place::Closed(Construct::HereDocument),
                        false,
                    );
                }
            }
            Err(_) => {
                if let Some(found) = a.crude(&command[start..end], &dir) {
                    plan.why.push(Why::Construct(Construct::HereDocument));
                    plan.crude = Some(found);
                }
            }
        }
    }
    if !plan.why.is_empty() {
        return Decision::Refuse {
            reason: a.refusal_reason(command, &plan),
        };
    }
    if plan.edits.is_empty() {
        return Decision::Pass;
    }
    Decision::Rewrite {
        command: apply(command, &plan.edits),
        exclusive: plan.flags.exclusive,
        no_cache: plan.flags.no_cache,
        time: plan.time,
    }
}

/// Bounds the recursion through `bash -c` and here-documents.
const MAX_DEPTH: usize = 8;

enum Verdict {
    Pass,
    /// Insert the prefix with these flags.
    Heavy {
        at: Insert,
        flags: Flags,
    },
    /// An existing prefix lacks these flags; they go after the word that ends at `at`.
    Upgrade {
        at: usize,
        flags: Flags,
    },
    /// A heavy command in the arguments of `xargs` and the like; `at` is where the prefix goes in
    /// front of that program, if it is a program.
    Runs {
        at: Option<Insert>,
        runner: Runner,
        flags: Flags,
    },
}

/// Where the prefix goes.
#[derive(Clone, Copy)]
struct Insert {
    offset: usize,
    /// The word there is named like a `berth` subcommand, so the prefix ends with `--`.
    dashdash: bool,
}

enum Kind {
    Cheap,
    Heavy { flags: Flags },
    Runs { runner: Runner, flags: Flags },
}

#[derive(Default, Clone, Copy)]
struct Found {
    heavy: bool,
    flags: Flags,
}

/// A heavy program seen in words that the parser could not read.
struct Crude {
    flags: Flags,
    words: Vec<String>,
}

#[derive(Clone, Copy)]
enum Why {
    Construct(Construct),
    Runner(Runner),
}

#[derive(Default)]
struct Plan {
    edits: Vec<(usize, String)>,
    why: Vec<Why>,
    flags: Flags,
    time: bool,
    /// The edits cannot show the fix (`eval`).
    no_example: bool,
    crude: Option<Crude>,
}

fn prefix_text(prefix: &str, flags: Flags, dashdash: bool) -> String {
    let dashdash = if dashdash { " --" } else { "" };
    format!("{prefix}{}{dashdash} ", flags.text())
}

impl Plan {
    fn add(&mut self, prefix: &str, verdict: Verdict, place: Place, time: bool) {
        match verdict {
            Verdict::Pass => return,
            Verdict::Heavy { at, flags } => {
                self.edits
                    .push((at.offset, prefix_text(prefix, flags, at.dashdash)));
                self.flags |= flags;
                self.time |= time;
            }
            Verdict::Upgrade { at, flags } => {
                self.edits.push((at, flags.text().into()));
                self.flags |= flags;
            }
            Verdict::Runs { at, runner, flags } => {
                match at {
                    Some(at) => self
                        .edits
                        .push((at.offset, prefix_text(prefix, flags, at.dashdash))),
                    None => self.no_example = true,
                }
                self.flags |= flags;
                self.why.push(Why::Runner(runner));
                return;
            }
        }
        if let Place::Closed(construct) = place {
            self.why.push(Why::Construct(construct));
        }
    }
}

fn apply(command: &str, edits: &[(usize, String)]) -> String {
    let mut edits: Vec<&(usize, String)> = edits.iter().collect();
    edits.sort_by_key(|(at, _)| *at);
    let mut out = String::with_capacity(command.len() + 16 * edits.len());
    let mut last = 0;
    for (at, text) in edits {
        let at = (*at).clamp(last, command.len());
        if !command.is_char_boundary(at) {
            continue;
        }
        out.push_str(&command[last..at]);
        out.push_str(text);
        last = at;
    }
    out.push_str(&command[last..]);
    out
}

struct Analyzer<'a> {
    cx: &'a Context<'a>,
    projects: RefCell<HashMap<PathBuf, String>>,
}

impl Analyzer<'_> {
    fn project(&self, dir: &Path) -> Option<&ProjectPatterns> {
        let patterns = self.cx.patterns;
        if !patterns.per_project {
            return None;
        }
        let name = self
            .projects
            .borrow_mut()
            .entry(dir.to_path_buf())
            .or_insert_with(|| (self.cx.project_of)(dir))
            .clone();
        patterns.project(&name)
    }

    /// The directory after the `cd` commands in front of a command, from `base`.
    fn resolve(&self, base: &Path, dir: &shell::Dir) -> PathBuf {
        let mut path = base.to_path_buf();
        if dir.lost {
            return path;
        }
        for cd in &dir.cds {
            let home = self.cx.home.as_deref();
            match (cd.as_str(), home) {
                ("~", Some(home)) => path = home.to_path_buf(),
                (cd, Some(home)) if cd.starts_with("~/") => path = home.join(&cd[2..]),
                (cd, _) if cd.starts_with('~') => return base.to_path_buf(),
                (cd, _) => path.push(cd),
            }
        }
        normalize(&path)
    }

    /// `timed`: under the `time` keyword, which patterns may name as if it were a program.
    fn verdict(&self, words: &[Word], timed: bool, dir: &Path, depth: usize) -> Verdict {
        let self_path = self.cx.self_path.as_deref();
        let chain = rules::chain(words, self_path);
        if chain.bypass || chain.empty {
            return Verdict::Pass;
        }
        if let Some(berth) = chain.berth {
            if berth.flags.exclusive && berth.flags.no_cache {
                return Verdict::Pass;
            }
            let below = words.get(berth.below..).unwrap_or(&[]);
            let inner = rules::chain(below, self_path);
            let wanted = match self.classify(below, &inner, false, dir, depth) {
                Kind::Cheap => Flags::default(),
                Kind::Heavy { flags } | Kind::Runs { flags, .. } => flags,
            };
            let missing = wanted.without(berth.flags);
            return if missing.any() {
                Verdict::Upgrade {
                    at: words[berth.last].end,
                    flags: missing,
                }
            } else {
                Verdict::Pass
            };
        }
        let word = &words[chain.insert];
        let at = Insert {
            offset: word.start,
            dashdash: rules::is_subcommand(&word.text),
        };
        let given = Flags {
            exclusive: false,
            no_cache: chain.no_cache,
        };
        match self.classify(words, &chain, timed, dir, depth) {
            Kind::Cheap => Verdict::Pass,
            Kind::Heavy { flags } => Verdict::Heavy {
                at,
                flags: flags.without(given),
            },
            Kind::Runs { runner, flags } => Verdict::Runs {
                at: (runner != Runner::Eval).then_some(at),
                runner,
                flags: flags.without(given),
            },
        }
    }

    /// Help and version requests and `light` first, then the project's `exclusive` and
    /// `no_cache`, then `heavy`, then the built-in list, then what a wrapper runs as a script or
    /// command.
    fn classify(
        &self,
        words: &[Word],
        chain: &Chain,
        timed: bool,
        dir: &Path,
        depth: usize,
    ) -> Kind {
        if chain.empty || chain.bypass || chain.berth.is_some() {
            return Kind::Cheap;
        }
        let texts: Vec<&str> = words.iter().map(|w| w.text.as_str()).collect();
        let timed: Option<Vec<&str>> = timed.then(|| {
            std::iter::once("time")
                .chain(texts[chain.insert..].iter().copied())
                .collect()
        });
        let at = |patterns: &[Pattern]| {
            patterns.iter().any(|pattern| {
                chain
                    .positions
                    .iter()
                    .any(|&p| pattern.matches(&texts[p..]))
                    || timed.as_deref().is_some_and(|t| pattern.matches(t))
            })
        };
        let help = chain
            .positions
            .iter()
            .any(|&p| rules::asks_for_help(&texts[p + 1..]));
        if help || at(&self.cx.patterns.light) {
            return Kind::Cheap;
        }
        let project = self.project(dir);
        let mut flags = Flags {
            exclusive: project.is_some_and(|p| at(&p.exclusive)),
            no_cache: project.is_some_and(|p| at(&p.no_cache)),
        };
        let mut heavy =
            flags.any() || at(&self.cx.patterns.heavy) || project.is_some_and(|p| at(&p.heavy));
        if !heavy {
            let classes: Vec<Class> = chain
                .positions
                .iter()
                .map(|&p| rules::builtin(&texts[p..]))
                .collect();
            heavy = classes.contains(&Class::Heavy) && !classes.contains(&Class::Light);
        }
        if depth < MAX_DEPTH {
            for script in &chain.scripts {
                let found = self.scan(script, dir, depth + 1);
                heavy |= found.heavy;
                flags |= found.flags;
            }
            if let Some(runs) = chain.runs {
                let inner = words.get(runs.start..runs.end).unwrap_or(&[]);
                let found = match runs.runner {
                    Runner::Eval => {
                        let text: Vec<&str> = inner.iter().map(|w| w.text.as_str()).collect();
                        self.scan(&text.join(" "), dir, depth + 1)
                    }
                    _ => self.found(self.verdict(inner, false, dir, depth + 1)),
                };
                if found.heavy {
                    return Kind::Runs {
                        runner: runs.runner,
                        flags: found.flags,
                    };
                }
            }
        }
        if heavy {
            Kind::Heavy { flags }
        } else {
            Kind::Cheap
        }
    }

    fn found(&self, verdict: Verdict) -> Found {
        match verdict {
            Verdict::Pass => Found::default(),
            Verdict::Heavy { flags, .. }
            | Verdict::Runs { flags, .. }
            | Verdict::Upgrade { flags, .. } => Found { heavy: true, flags },
        }
    }

    /// Whether a script that a wrapper runs starts something heavy, wherever it sits in it.
    fn scan(&self, text: &str, dir: &Path, depth: usize) -> Found {
        match shell::parse(text) {
            Ok(script) => self.scan_script(text, &script, dir, depth),
            Err(_) => self
                .crude(text, dir)
                .map_or_else(Found::default, |c| Found {
                    heavy: true,
                    flags: c.flags,
                }),
        }
    }

    fn scan_script(&self, text: &str, script: &Script, dir: &Path, depth: usize) -> Found {
        let mut all = Found::default();
        let mut merge = |found: Found| {
            all.heavy |= found.heavy;
            all.flags |= found.flags;
        };
        for s in &script.simples {
            let dir = self.resolve(dir, &s.dir);
            merge(self.found(self.verdict(&s.words, s.time, &dir, depth)));
        }
        if depth < MAX_DEPTH {
            for heredoc in &script.heredocs {
                if self.feeds_shell(script, heredoc.owner) {
                    let owner_dir = self.resolve(dir, &script.simples[heredoc.owner].dir);
                    let (start, end) = heredoc.body;
                    merge(match shell::parse_range(text, start, end) {
                        Ok(body) => self.scan_script(text, &body, &owner_dir, depth + 1),
                        Err(_) => self.scan(&text[start..end], &owner_dir, depth + 1),
                    });
                }
            }
        }
        all
    }

    /// A here-document is a script when its command, or a later one in the same pipeline, is a
    /// shell that reads stdin and is not already under `berth`.
    fn feeds_shell(&self, script: &Script, owner: usize) -> bool {
        let reads = |s: &Simple| {
            let chain = rules::chain(&s.words, self.cx.self_path.as_deref());
            chain.reads_stdin && !chain.bypass
        };
        let Some(o) = script.simples.get(owner) else {
            return false;
        };
        reads(o)
            || script
                .simples
                .iter()
                .any(|s| s.pipeline == o.pipeline && s.stage > o.stage && reads(s))
    }

    /// Looks for a heavy program among the bare words of text the parser could not read.
    fn crude(&self, text: &str, dir: &Path) -> Option<Crude> {
        let tokens: Vec<String> = text
            .split(|c: char| c.is_whitespace() || ";&|()<>`".contains(c))
            .map(|t| {
                t.chars()
                    .filter(|c| !"'\"\\".contains(*c))
                    .collect::<String>()
            })
            .filter(|t| !t.is_empty())
            .collect();
        let words: Vec<&str> = tokens.iter().map(String::as_str).collect();
        let project = self.project(dir);
        (0..words.len()).find_map(|k| {
            let words = &words[k..];
            let any = |patterns: &[Pattern]| patterns.iter().any(|p| p.matches(words));
            if any(&self.cx.patterns.light) || rules::asks_for_help(&words[1..]) {
                return None;
            }
            let flags = Flags {
                exclusive: project.is_some_and(|p| any(&p.exclusive)),
                no_cache: project.is_some_and(|p| any(&p.no_cache)),
            };
            let heavy = flags.any()
                || any(&self.cx.patterns.heavy)
                || project.is_some_and(|p| any(&p.heavy))
                || rules::builtin(words) == Class::Heavy;
            heavy.then(|| Crude {
                flags,
                words: words.iter().take(2).map(|w| w.to_string()).collect(),
            })
        })
    }

    fn example(&self, crude: &Crude) -> String {
        let dashdash = crude.words.first().is_some_and(|w| rules::is_subcommand(w));
        format!(
            "{}{} …",
            prefix_text(&self.cx.prefix, crude.flags, dashdash),
            crude.words.join(" ")
        )
    }

    fn unparsed_reason(&self, crude: &Crude) -> String {
        let prefix = &self.cx.prefix;
        format!(
            "berth: this hook cannot parse this command line (check its quoting), and it seems to \
             start a heavy program (`{}`). Heavy commands on this machine run through `{prefix}`, \
             which queues them machine-wide. Run the command again with `{prefix}` in front of the \
             heavy program, for example `{}`.",
            crude.words.join(" "),
            self.example(crude),
        )
    }

    fn refusal_reason(&self, command: &str, plan: &Plan) -> String {
        let prefix = &self.cx.prefix;
        let place = match plan.why[0] {
            Why::Construct(Construct::Substitution) => "inside a command substitution `$(…)`",
            Why::Construct(Construct::Backquote) => "inside a backquoted command substitution",
            Why::Construct(Construct::ProcessSubstitution) => "inside a process substitution",
            Why::Construct(Construct::Loop) => "inside a loop",
            Why::Construct(Construct::If) => "inside an `if` statement",
            Why::Construct(Construct::Case) => "inside a `case` statement",
            Why::Construct(Construct::Function) => "inside a function definition",
            Why::Construct(Construct::HereDocument) => "in a here-document that a shell runs",
            Why::Runner(Runner::Xargs) => "through `xargs`",
            Why::Runner(Runner::Find) => "through `find -exec`",
            Why::Runner(Runner::Parallel) => "through `parallel`",
            Why::Runner(Runner::Eval) => "through `eval`",
        };
        let mut reason = format!(
            "berth: this command runs a heavy program {place}, where this hook does not add the \
             `{prefix}` prefix by itself. Heavy commands on this machine run through `{prefix}`, \
             which queues them machine-wide. Run the command again with `{prefix}` in front of the \
             heavy program"
        );
        match &plan.crude {
            Some(crude) if plan.edits.is_empty() && !plan.no_example => {
                reason.push_str(&format!(", for example `{}`.", self.example(crude)));
            }
            Some(_) => reason.push('.'),
            None if plan.no_example || plan.edits.is_empty() => reason.push('.'),
            None => {
                if plan.why.iter().any(|w| matches!(w, Why::Runner(_))) {
                    reason.push_str(" (or in front of the program that runs it)");
                }
                reason.push_str(", for example:\n");
                reason.push_str(&apply(command, &plan.edits));
                // Codex appends ". Command: <original>"; keep it off the example's line.
                reason.push('\n');
            }
        }
        reason
    }
}

fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push("..");
                }
            }
            other => out.push(other),
        }
    }
    out
}

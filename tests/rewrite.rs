//! Rewritten commands behave in real bash as the originals do. The hook reads each line of a
//! fixed corpus, then bash runs the original and the rewritten line with stand-in programs only.
//! The stand-ins record what ran, and whether the stand-in for `berth` was in front of it.

use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs;
use std::io::Write as _;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const BERTH: &str = env!("CARGO_BIN_EXE_berth");
const CONFIG: &str = r#"shared = ["cargo {build,test}", "make"]"#;
const GENERATED: usize = 240;
const WORKERS: usize = 4;

/// Lines from bug reports, and forms the generator does not make.
const CASES: &[&str] = &[
    "((cargo test) || true)",
    "( (cargo test) || true)",
    "((cargo test); echo done)",
    "((cargo test) && (cargo build))",
    "((cargo test) )",
    "((cargo test) \\\n)",
    "((cargo test) # it's\n)",
    "((cargo test) | cat)",
    "(((cargo test) | cat) | (cat))",
    "((echo ')'); cargo test --exit=3)",
    "bash -c '((cargo test) || true)'",
    "f() ((cargo test) ); f",
    "echo $((cargo test) | cat)",
    "echo \"$((cargo test) | (cat))\"",
    "i=1; ((i++)); echo $i $((1+2)) $(( (1+2)*3 )); cargo test",
    "for ((i=0;i<3;i++)); do echo $i; done; cargo test",
    "for ((i=0;i<2;i++)); do cargo test $i; done",
    "((1+1)) && make",
    "(( $(cargo test | cat >/dev/null; echo 2) > 1 ))",
    "echo $[ $(cargo test >/dev/null) + 1 ]",
    "x=($(cargo test)); echo ${#x[@]}",
    "cat <<EOF\nit's $(cargo test)\nEOF",
    "cat <<'EOF'\nit's $(cargo test)\nEOF",
    "cat <<E\\\nOF\n$(cargo test)\nEOF",
    "cat <<EOF\n${x:-'$(cargo test)'}\nEOF",
    "echo \"${x:-'$(cargo test)'}\"",
    "echo \"${x:-'$(tool '+%Y')'} ${x:-'}\"' $y '}\"'} ${x:-'$y}\"'}\"; cargo test",
    "cat <<EOF\n${x:-'`tool '+%Y'`'}\nEOF\ncargo test",
    "declare -A n; (( n['`']++ )); echo $(( n['`'] + 1 )); cargo test",
    "declare -A n; echo \"${n['`']:-0} ${n['${']+a} ${n['$(cargo test)']:-0}\"; cargo test",
    "declare -A n; echo \"${n[']']:-'$(cargo test)'}\"",
    "x=a; echo \"${x#'$(cargo test)'} ${x//'`'/} ${x%$'\\n'}\"; cargo test",
    "cat <<EOF\n${x/{/y} ${x:-{a}\nEOF\ncargo test",
    "echo ${x:-{a,b}} ${x:-${y:-{}} \"costs 5$\" \"a $' b\"; cargo test",
    "bash <<EOF\ncargo test\nEOF",
    "cat <(cargo test)",
    "cargo test & wait",
    "time -- cargo test",
    "exec cargo test 'a b' >out",
    "eval 'cargo test'",
    "cd sub/deep && cd - >out; cargo test",
    "A=1 berth cargo test && cargo build",
];

/// `record` appends its argument to the trace in one write: shells may flush at each newline, and
/// the stages of a pipeline would then mix their records.
const RECORD: &str = r#"#!/bin/sh
record() {
    while :; do
        case $1 in
        *"
"*) set -- "${1%%"
"*}/${1#*"
"}" ;;
        *) break ;;
        esac
    done
    printf '%s\036' "$1" >>"$STAND_IN_TRACE"
}
"#;

/// Every stand-in reads its input to the end before it writes, so that no writer in a pipeline
/// meets a closed pipe.
const PROGRAM: &str = r#"
name=${0##*/} args= input= code=0
for arg do
    args="$args[$arg]"
    case $arg in --exit=*) code=${arg#--exit=} ;; esac
done
while IFS= read -r line || [ -n "$line" ]; do input="$input$line/"; done
record "${STAND_IN_GUARD:-bare} $name$args in $PWD A=${A-unset} input=$input"
echo "$name$args $input"
echo "$name warns" >&2
exit "$code"
"#;

const WRAPPER: &str = r#"
name=${0##*/} args=
for arg do args="$args[$arg]"; done
record "${STAND_IN_GUARD:-bare} $name$args in $PWD A=${A-unset}"
case $name in
timeout) shift ;;
nice) shift 2 ;;
env) while :; do case $1 in *=*) export "$1"; shift ;; *) break ;; esac; done ;;
esac
exec "$@"
"#;

const GUARD: &str = r#"
while :; do
    case $1 in
    --exclusive | -x | --no-cache) shift ;;
    --) shift; break ;;
    *) break ;;
    esac
done
STAND_IN_GUARD=queued exec "$@"
"#;

/// A small fixed generator (xorshift), so that the corpus is the same everywhere.
struct Lines {
    state: u64,
    files: usize,
    delimiters: usize,
    /// Here-documents that start after the next newline.
    bodies: Vec<String>,
}

impl Lines {
    fn below(&mut self, n: usize) -> usize {
        self.state ^= self.state << 13;
        self.state ^= self.state >> 7;
        self.state ^= self.state << 17;
        (self.state >> 33) as usize % n
    }

    fn one_in(&mut self, n: usize) -> bool {
        self.below(n) == 0
    }

    fn pick<'a>(&mut self, from: &[&'a str]) -> &'a str {
        from[self.below(from.len())]
    }

    fn line(&mut self) -> String {
        self.files = 0;
        let depth = 1 + self.below(2);
        self.list(depth)
    }

    fn newline(&mut self) -> String {
        format!("\n{}", std::mem::take(&mut self.bodies).concat())
    }

    /// Commands and what separates them; here-documents end within the list.
    fn list(&mut self, depth: usize) -> String {
        let mut out = String::new();
        let count = 1 + self.below(3);
        for i in 0..count {
            if i > 0 {
                match self.below(12) {
                    0 => out += &self.newline(),
                    1 => {
                        out += self.pick(&[" # it's ((a note", " # note", "\n# a) note"]);
                        out += &self.newline();
                    }
                    _ => out += self.pick(&["; ", ";", " && ", "&&", " || ", "||"]),
                }
            }
            out += &self.pipeline(depth);
        }
        if !self.bodies.is_empty() {
            out += &self.newline();
        }
        out
    }

    fn pipeline(&mut self, depth: usize) -> String {
        let mut out = String::new();
        if self.one_in(8) {
            out += self.pick(&["! ", "time ", "time -- ", "! time "]);
        }
        out += &self.command(depth);
        if self.one_in(4) {
            for _ in 0..=self.below(2) {
                out += self.pick(&[" | ", "|", " |\n"]);
                if out.ends_with('\n') && !self.bodies.is_empty() {
                    out.pop();
                    out += &self.newline();
                }
                // Only programs that read all of their input: anything else could end first and
                // leave the writer with a closed pipe.
                out += &match self.below(4) {
                    0 => "(cat)".into(),
                    1 => "{ cat -n; }".into(),
                    2 => self.program(0, false),
                    _ => "cat".into(),
                };
            }
        }
        out
    }

    fn command(&mut self, depth: usize) -> String {
        if depth == 0 {
            return self.simple(depth);
        }
        let depth = depth - 1;
        match self.below(16) {
            0..=3 => {
                // Without the blank this opens with `((` when the list starts with a subshell.
                let list = self.list(depth);
                format!("({list}{})", self.pick(&["", "", " ", " \\\n"]))
            }
            4 => {
                let (first, rest) = (self.list(0), self.list(depth));
                let between = self.pick(&["; ", " && ", " || "]);
                format!("(({first}){between}{rest})")
            }
            5 | 6 => {
                let list = self.list(depth);
                let end = if list.ends_with('\n') { "" } else { ";" };
                format!("{{ {list}{end} }}")
            }
            7 => {
                let script = self.nested(depth);
                let script = script.replace('\'', "'\\''");
                format!(
                    "{} '{script}'",
                    self.pick(&["bash -c", "timeout 5 bash -c"])
                )
            }
            8 => {
                let list = self.nested(depth);
                let form = self.pick(&["echo \"$(@)\"", "A=$(@)", "echo $( @ )"]);
                form.replace('@', &list)
            }
            9 => {
                let list = self.list(depth);
                let end = if list.ends_with('\n') { "" } else { ";" };
                let form = self.pick(&[
                    "for i in 1 2; do @ done",
                    "if true; then @ fi",
                    "case x in (x) @; esac",
                ]);
                form.replace('@', &format!("{list}{end}"))
            }
            _ => self.simple(depth),
        }
    }

    /// A list with here-documents of its own.
    fn nested(&mut self, depth: usize) -> String {
        let outer = std::mem::take(&mut self.bodies);
        let list = self.list(depth);
        self.bodies = outer;
        list
    }

    fn simple(&mut self, depth: usize) -> String {
        match self.below(12) {
            0 | 1 => self
                .pick(&[
                    "cd sub",
                    "cd 'sub/deep'",
                    "cd ..",
                    "cd nowhere",
                    "cd \"$PWD/sub\"",
                ])
                .into(),
            2 => self
                .pick(&[
                    "true",
                    "false",
                    "echo cargo test",
                    "echo '(('",
                    "A=3",
                    "((A=2))",
                ])
                .into(),
            3 => self
                .pick(&[
                    "echo $((1+2)) $(( (1+2)*3 ))",
                    "((A++))",
                    "[[ a == b || (c < d) ]]",
                ])
                .into(),
            _ => self.program(depth, true),
        }
    }

    /// Assignments, redirections, wrappers and a program with arguments. `first`: not reading
    /// from a pipe, so that it may take its input from elsewhere.
    fn program(&mut self, depth: usize, first: bool) -> String {
        let mut out = String::new();
        if self.one_in(4) {
            out += self.pick(&["A=1 ", "A='x y' B=2 ", "A=\"$A)\" ", "A= "]);
        }
        if self.one_in(8) {
            out += &format!(">{} ", self.file());
        }
        if self.one_in(4) {
            out += self.pick(&[
                "timeout 5 ",
                "env A=4 ",
                "nice -n 3 ",
                "command ",
                "env A=5 timeout 9 ",
            ]);
        }
        out += self.pick(&[
            "cargo test",
            "cargo build",
            "cargo test",
            "make",
            "car\"go\" test",
            "'cargo' \\\n  build",
            "\\make",
            "cargo fmt",
            "tool",
            "tool",
            "cat",
        ]);
        for _ in 0..self.below(3) {
            out += " ";
            out += self.pick(&[
                "'a b'",
                "\"$A ((\"",
                "$A",
                "\"it's\"",
                "\\(",
                "'))'",
                "x#y",
                "--exit=1",
                "--exit=3",
                "$((2*(1+2)))",
                "${A:-z}",
                "$(tool x)",
                "\"`tool ')'`\"",
                "{a,b}",
                "é",
            ]);
        }
        if first && self.one_in(6) {
            match self.below(4) {
                0 => out += " <in",
                1 => out += " <<< \"a $A\"",
                n => {
                    self.delimiters += 1;
                    let end = format!("E{}", self.delimiters);
                    let (open, body) = if n == 2 {
                        (format!("<<{end}"), "a ( $A \\$(cargo test)")
                    } else {
                        (format!("<<'{end}'"), "$(cargo test) (\ncargo build")
                    };
                    write!(out, " {open}").unwrap();
                    self.bodies.push(format!("{body}\n{end}\n"));
                }
            }
        }
        if self.one_in(5) {
            let file = self.file();
            out += &match self.below(4) {
                0 => format!(" >{file} 2>&1"),
                1 => format!(" 2>>{file}"),
                2 => " 2>&1".into(),
                _ => format!(" > \"{file}\""),
            };
        }
        if depth > 0 && self.one_in(12) {
            write!(out, " \"$({})\"", self.nested(0)).unwrap();
        }
        out
    }

    /// Each file has one writer, so that the stages of a pipeline cannot race.
    fn file(&mut self) -> String {
        self.files += 1;
        format!("f{}", self.files)
    }
}

/// What a line did, as far as an agent or a later command could tell.
#[derive(Debug, PartialEq)]
struct Outcome {
    status: Option<i32>,
    stdout: String,
    files: BTreeMap<PathBuf, String>,
    ran: Vec<String>,
}

enum Answer {
    Pass,
    Rewrite(String),
    Refuse,
}

struct Sandbox {
    root: PathBuf,
}

impl Sandbox {
    fn new(worker: usize) -> Sandbox {
        let name = format!("berth-rewrite-{}-{worker}", std::process::id());
        let root = std::env::temp_dir().join(name);
        fs::create_dir_all(root.join("bin")).unwrap();
        fs::create_dir_all(root.join("path")).unwrap();
        // The hook writes a plain `berth` when that is what PATH finds.
        symlink(BERTH, root.join("path/berth")).unwrap();
        let real = std::env::split_paths(&std::env::var_os("PATH").unwrap())
            .map(|dir| dir.join("bash"))
            .find(|path| path.is_file())
            .expect("bash on PATH");
        symlink(real, root.join("bin/bash")).unwrap();
        for (names, text) in [
            (&["cargo", "make", "tool", "cat"][..], PROGRAM),
            (&["timeout", "nice", "env", "time"][..], WRAPPER),
            (&["berth"][..], GUARD),
        ] {
            for name in names {
                let path = root.join("bin").join(name);
                fs::write(&path, format!("{RECORD}{text}")).unwrap();
                fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
            }
        }
        fs::write(root.join("config.toml"), CONFIG).unwrap();
        Sandbox { root }
    }

    /// Where lines start; `cd ..` stays inside the sandbox.
    fn cwd(&self) -> PathBuf {
        self.root.join("tree/1/2/3/4/5/6/7/8/9")
    }

    fn reset(&self) {
        let _ = fs::remove_dir_all(self.root.join("tree"));
        fs::create_dir_all(self.cwd().join("sub/deep")).unwrap();
        fs::write(self.cwd().join("in"), "one\ntwo\n").unwrap();
        fs::write(self.root.join("trace"), "").unwrap();
    }

    fn hook(&self, line: &str) -> Answer {
        let event = json!({
            "session_id": "s",
            "cwd": self.cwd(),
            "hook_event_name": "PreToolUse",
            "tool_name": "Bash",
            "tool_input": { "command": line },
        });
        let mut child = Command::new(BERTH)
            .args(["hook", "claude"])
            .env("BERTH_CONFIG", self.root.join("config.toml"))
            .env("BERTH_RUNTIME_DIR", self.root.join("runtime"))
            .env("PATH", self.root.join("path"))
            .env("HOME", self.root.join("tree"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(event.to_string().as_bytes()).unwrap();
        drop(stdin);
        let out = child.wait_with_output().unwrap();
        assert!(
            out.status.success() && out.stderr.is_empty(),
            "{line:?}: {out:?}"
        );
        if out.stdout.is_empty() {
            return Answer::Pass;
        }
        let answer: Value = serde_json::from_slice(&out.stdout).unwrap();
        let answer = &answer["hookSpecificOutput"];
        match answer["updatedInput"]["command"].as_str() {
            Some(command) => Answer::Rewrite(command.into()),
            None => {
                assert_eq!(answer["permissionDecision"], "deny", "{line:?}: {answer}");
                Answer::Refuse
            }
        }
    }

    fn bash(&self, args: &[&str]) -> std::process::Output {
        Command::new(self.root.join("bin/bash"))
            .args(["--norc", "--noprofile"])
            .args(args)
            .current_dir(self.cwd())
            .env_clear()
            .env("PATH", self.root.join("bin"))
            .env("HOME", self.root.join("tree"))
            .env("LC_ALL", "C")
            // The `time` keyword then prints nothing.
            .env("TIMEFORMAT", "")
            .env("STAND_IN_TRACE", self.root.join("trace"))
            .stdin(Stdio::null())
            .output()
            .unwrap()
    }

    fn valid(&self, line: &str) -> bool {
        let out = self.bash(&["-n", "-c", line]);
        out.status.success() && out.stderr.is_empty()
    }

    fn run(&self, line: &str) -> Outcome {
        self.reset();
        let out = self.bash(&["-c", line]);
        let trace = fs::read_to_string(self.root.join("trace")).unwrap();
        let mut ran: Vec<String> = trace.split_terminator('\x1e').map(Into::into).collect();
        // The stages of a pipeline and background commands record themselves in any order.
        let lists = line.replace("||", "").replace("&&", "").replace(">&", "");
        if lists.contains(['|', '&']) {
            ran.sort_by(|a, b| unguarded(a).cmp(unguarded(b)));
        }
        let mut files = BTreeMap::new();
        read_files(&self.root.join("tree"), &mut files);
        Outcome {
            status: out.status.code(),
            stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
            files,
            ran,
        }
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn read_files(dir: &Path, files: &mut BTreeMap<PathBuf, String>) {
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            read_files(&path, files);
        } else {
            let text = String::from_utf8_lossy(&fs::read(&path).unwrap()).into_owned();
            files.insert(path, text);
        }
    }
}

/// A trace record without its first word, which says whether `berth` was in front.
fn unguarded(record: &str) -> &str {
    record.split_once(' ').unwrap().1
}

/// The heavy programs that ran without `berth`.
fn bare(outcome: &Outcome) -> Vec<&String> {
    let heavy = ["bare cargo[test]", "bare cargo[build]", "bare make"];
    let is_heavy = |record: &&String| heavy.iter().any(|h| record.starts_with(h));
    outcome.ran.iter().filter(is_heavy).collect()
}

#[derive(Debug, Default)]
struct Tally {
    invalid: Vec<String>,
    passed: usize,
    rewritten: usize,
    refused: usize,
    failures: Vec<String>,
}

fn compare(sandbox: &Sandbox, line: &str, tally: &mut Tally) {
    sandbox.reset();
    if !sandbox.valid(line) {
        tally.invalid.push(line.into());
        return;
    }
    match sandbox.hook(line) {
        Answer::Refuse => tally.refused += 1,
        Answer::Pass => {
            tally.passed += 1;
            let outcome = sandbox.run(line);
            if !bare(&outcome).is_empty() {
                let ran = bare(&outcome);
                tally
                    .failures
                    .push(format!("passed, but ran without berth: {ran:?}\n{line}"));
            }
        }
        Answer::Rewrite(rewritten) => {
            tally.rewritten += 1;
            let mut fail = |what: String| {
                let text = format!("{what}\n--- original\n{line}\n--- rewritten\n{rewritten}");
                tally.failures.push(text);
            };
            if !sandbox.valid(&rewritten) {
                return fail("the rewritten line is not valid bash".into());
            }
            let before = sandbox.run(line);
            let mut after = sandbox.run(&rewritten);
            if !bare(&after).is_empty() {
                fail(format!(
                    "rewritten, but ran without berth: {:?}",
                    bare(&after)
                ));
            }
            for (record, original) in after.ran.iter_mut().zip(&before.ran) {
                if unguarded(record) == unguarded(original) {
                    record.clone_from(original);
                }
            }
            if before != after {
                fail(format!("before: {before:#?}\nafter: {after:#?}"));
            }
        }
    }
}

// @mara verifies REQ-REWRITE
#[test]
fn rewritten_commands_behave_as_the_originals_in_bash() {
    let mut lines: Vec<String> = CASES.iter().map(|s| s.to_string()).collect();
    let mut generator = Lines {
        state: 0x9e37_79b9_7f4a_7c15,
        files: 0,
        delimiters: 0,
        bodies: Vec::new(),
    };
    lines.extend((0..GENERATED).map(|_| generator.line()));
    let lines = &lines;
    let tallies: Vec<Tally> = std::thread::scope(|scope| {
        let workers: Vec<_> = (0..WORKERS)
            .map(|worker| {
                scope.spawn(move || {
                    let sandbox = Sandbox::new(worker);
                    let mut tally = Tally::default();
                    for line in lines.iter().skip(worker).step_by(WORKERS) {
                        compare(&sandbox, line, &mut tally);
                    }
                    tally
                })
            })
            .collect();
        workers.into_iter().map(|w| w.join().unwrap()).collect()
    });
    let mut all = Tally::default();
    for tally in tallies {
        all.invalid.extend(tally.invalid);
        all.passed += tally.passed;
        all.rewritten += tally.rewritten;
        all.refused += tally.refused;
        all.failures.extend(tally.failures);
    }
    let Tally {
        invalid,
        passed,
        rewritten,
        refused,
        failures,
    } = &all;
    let summary = format!(
        "{passed} passed, {rewritten} rewritten, {refused} refused, {} invalid",
        invalid.len()
    );
    println!("{summary}");
    assert!(
        failures.is_empty(),
        "{} of {} lines failed ({summary}):\n\n{}",
        failures.len(),
        lines.len(),
        failures[..failures.len().min(5)].join("\n\n")
    );
    // The corpus still exercises every answer, and bash accepts nearly all of it.
    let skipped = CASES
        .iter()
        .find(|case| invalid.iter().any(|line| line == *case));
    assert_eq!(skipped, None, "not valid bash");
    assert!(
        *passed >= 20 && *rewritten >= 120 && *refused >= 20 && invalid.len() <= 12,
        "{summary}: {invalid:#?}"
    );
}

//! `berth hook <claude|codex|antigravity>`: PreToolUse hook that puts `berth` in front of heavy
//! commands. Claude Code and Codex send their shell tool's command; Antigravity (`agy`) sends its
//! `run_command` tool's command line, and its `SessionStart` event gets the explanation.
//!
//! It reads the event on stdin and answers on stdout. Whatever goes wrong inside (bad JSON,
//! another tool, unreadable configuration), it exits 0 without output, which lets the tool call
//! continue unchanged.

mod analyze;
mod explain;
mod pattern;
mod policy;
mod rules;
mod shell;

use crate::{config, project, ui};
use analyze::{Context, Decision};
use explain::Trace;
use policy::Patterns;
use serde_json::{Value, json};
use std::cell::RefCell;
use std::fs;
use std::io::{Read, Write};
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Harness {
    Claude,
    Codex,
    Antigravity,
}

// @mara implements REQ-HOOK-FAILURE
pub fn main(args: &[String]) -> ExitCode {
    let harness = match args {
        [h] if h == "claude" => Harness::Claude,
        [h] if h == "codex" => Harness::Codex,
        [h] if h == "antigravity" => Harness::Antigravity,
        _ => {
            // Exit 0 even here: exit status 2 from a hook blocks the tool call in Claude Code.
            eprintln!(
                "berth: usage: berth hook <claude|codex|antigravity>\n  berth hook claude < event.json"
            );
            return ExitCode::SUCCESS;
        }
    };
    let mut input = String::new();
    if std::io::stdin().read_to_string(&mut input).is_ok()
        && let Some(answer) = respond(harness, &input)
    {
        let mut stdout = std::io::stdout().lock();
        let _ = writeln!(stdout, "{answer}");
    }
    ExitCode::SUCCESS
}

fn respond(harness: Harness, input: &str) -> Option<Value> {
    let event: Value = serde_json::from_str(input).ok()?;
    if harness == Harness::Antigravity {
        return antigravity(&event);
    }
    if event.get("tool_name")?.as_str()? != "Bash" {
        return None;
    }
    let command = event.get("tool_input")?.get("command")?.as_str()?;
    let cwd = event
        .get("cwd")
        .and_then(Value::as_str)
        .map(PathBuf::from)
        .or_else(|| std::env::current_dir().ok())?;
    let decision = decide(command, cwd)?;
    if decision == Decision::Pass {
        return None;
    }
    let first = first_in_session(event.get("session_id").and_then(Value::as_str));
    render(harness, &event, &decision, &context(&decision, first))
}

/// The analysis with the machine's configuration; `None` when the configuration cannot be loaded.
fn decide(command: &str, cwd: PathBuf) -> Option<Decision> {
    Some(evaluate(command, cwd, &config::load().ok()?, None))
}

// @mara implements REQ-EXPLAIN
fn evaluate(
    command: &str,
    cwd: PathBuf,
    cfg: &config::Config,
    trace: Option<&RefCell<Trace>>,
) -> Decision {
    let patterns = Patterns::new(cfg);
    let self_path = std::env::current_exe()
        .ok()
        .and_then(|p| p.into_os_string().into_string().ok());
    let project_of = |dir: &Path| project::locate(cfg, dir);
    let cx = Context {
        patterns: &patterns,
        cwd,
        home: std::env::var_os("HOME").map(PathBuf::from),
        project_of: &project_of,
        trace,
        prefix: Default::default(),
        self_path,
    };
    analyze::analyze(&cx, command)
}

/// A single shell string works for pipelines and `cd`. With multiple arguments,
/// preserve the word boundaries the caller's shell has already established.
// @mara implements REQ-CLI-OUTPUT
pub fn explain(args: &[String], format: ui::Format) -> ExitCode {
    let args = match args {
        [first, rest @ ..] if first == "--" => rest,
        _ => args,
    };
    let command = match args {
        [] => {
            eprintln!(
                "berth: usage: berth explain [--plain|--json] [--] <command> [args...]\n  berth explain cargo test\n  berth explain --json -- cargo test -- --ignored\nRun berth explain --help for options."
            );
            return ExitCode::from(2);
        }
        [line] => line.clone(),
        _ => args
            .iter()
            .map(|a| shell_quote(a))
            .collect::<Vec<_>>()
            .join(" "),
    };
    let failure = |error: String| {
        if format == ui::Format::Json {
            println!("{}", json!({"error": error}));
        }
        let error = if format == ui::Format::Terminal {
            ui::clean(error)
        } else {
            error
        };
        eprintln!("berth: {error}");
        ExitCode::FAILURE
    };
    let cfg = match config::load() {
        Ok(cfg) => cfg,
        Err(e) => return failure(e),
    };
    let cwd = match std::env::current_dir() {
        Ok(dir) => dir,
        Err(e) => return failure(format!("cannot find working directory: {e}")),
    };
    let trace = RefCell::new(Trace::default());
    let decision = evaluate(&command, cwd, &cfg, Some(&trace));
    trace.into_inner().print(format, &command, decision);
    ExitCode::SUCCESS
}

/// Antigravity's events. Its `PreToolUse` denies the call when the answer is JSON without a
/// `decision`, so every answer to it carries one, and a pass prints nothing.
fn antigravity(event: &Value) -> Option<Value> {
    match event.get("hookEventName")?.as_str()? {
        "PreToolUse" => {
            let call = event.get("toolCall")?;
            if call.get("name")?.as_str()? != "run_command" {
                return None;
            }
            let args = call.get("args")?;
            let command = args.get("CommandLine")?.as_str()?;
            let decision = decide(command, antigravity_cwd(event)?)?;
            render_antigravity(&decision)
        }
        "SessionStart" => {
            config::load().ok()?;
            Some(json!({"injectSteps": [{"systemMessage": {"systemMessage": session_note()}}]}))
        }
        _ => None,
    }
}

/// Where an Antigravity command runs: the tool call's own `Cwd`, else the agent's working
/// directory, else its first workspace. The hook's own working directory is the folder of
/// `hooks.json`, which says nothing about the command.
fn antigravity_cwd(event: &Value) -> Option<PathBuf> {
    fn text(v: Option<&Value>) -> Option<&str> {
        v.and_then(Value::as_str).filter(|s| !s.is_empty())
    }
    let base = text(event.get("cwd")).or_else(|| {
        text(
            event
                .get("workspacePaths")
                .and_then(Value::as_array)
                .and_then(|a| a.first()),
        )
    });
    let own = text(event.get("toolCall")?.get("args")?.get("Cwd"));
    match (own, base) {
        (Some(own), Some(base)) => Some(Path::new(base).join(own)),
        (Some(own), None) => Some(own.into()),
        (None, base) => base.map(PathBuf::from),
    }
}

/// The answer for a decision other than `Pass`. Claude gets `updatedInput` without a permission
/// decision, so that its normal permission flow judges the rewritten command; Codex accepts
/// `updatedInput` only together with `permissionDecision: "allow"`.
fn render(harness: Harness, event: &Value, decision: &Decision, context: &str) -> Option<Value> {
    let mut out = json!({
        "hookEventName": "PreToolUse",
        "additionalContext": context,
    });
    match decision {
        Decision::Pass => return None,
        Decision::Rewrite { command, .. } => {
            let mut input = event.get("tool_input")?.clone();
            input
                .as_object_mut()?
                .insert("command".into(), Value::from(command.as_str()));
            out["updatedInput"] = input;
            if harness == Harness::Codex {
                out["permissionDecision"] = "allow".into();
            }
        }
        Decision::Refuse { reason } => {
            out["permissionDecision"] = "deny".into();
            out["permissionDecisionReason"] = reason.as_str().into();
        }
    }
    Some(json!({ "hookSpecificOutput": out }))
}

/// Antigravity's answer. `ask` keeps its normal permission flow for the rewritten command, as
/// for Claude Code; `allow` would approve it. The model sees neither the rewritten command nor a
/// reason on a rewrite, only that a hook changed `CommandLine`; on a refusal the reason is all
/// it reads, so it carries the short form of what the other harnesses get as context.
fn render_antigravity(decision: &Decision) -> Option<Value> {
    match decision {
        Decision::Pass => None,
        Decision::Rewrite { command, .. } => {
            Some(json!({"decision": "ask", "overwrite": {"CommandLine": command}}))
        }
        Decision::Refuse { reason } => {
            let reason = format!("{}\n\n{WAIT} {RETRY} {BYPASS}", reason.trim_end());
            Some(json!({"decision": "deny", "reason": reason}))
        }
    }
}

// The explanation, sentence by sentence, so that the Antigravity texts share its wording.
const QUEUED: &str = "Commands marked heavy by explicit rules are queued \
machine-wide by `berth`, because several coding agents share this machine.";
const TIMEOUT: &str = "Waiting in the queue counts against the command's timeout, so heavy \
commands need a generous timeout.";
const MEASUREMENTS: &str = "Measurements run alone (`berth --exclusive`), which is why they may \
wait longer.";
const RETRY: &str = "Exit status 75 with `berth: machine busy, retry later` means a measurement \
could not get the machine to itself: wait, then run the same command again with the prefix; do \
not drop the prefix.";
const NO_CACHE: &str = "`berth --no-cache <command>` (or `BERTH_NO_CACHE=1`) runs a command \
without build caches, for when a build must really compile everything.";
const BYPASS: &str = "`BERTH_BYPASS=1` skips the queue, but using it is the user's decision.";
/// Antigravity's `run_command` takes no timeout: it sends a command that outlasts
/// `WaitMsBeforeAsync` to the background, so the wait cannot use a timeout up.
const WAIT: &str = "A heavy command may first wait in the queue: `berth` prints its queue \
position on stderr (`berth: waiting for a slot, position 2 in the queue`), and the wait counts as \
part of the command's run time.";

fn explanation() -> String {
    [QUEUED, TIMEOUT, MEASUREMENTS, RETRY, NO_CACHE, BYPASS].join(" ")
}

/// What an Antigravity agent learns once per conversation, at its start. It never sees the
/// rewritten command, so the text names the notice it does see instead.
fn session_note() -> String {
    [
        "A hook puts `berth` in front of configured heavy commands you run with `run_command`, and \
         `berth --exclusive` in front of measurements.",
        QUEUED,
        "You do not see the rewritten command: when the tool result of a heavy command starts \
         with \"A pre-tool hook changed the arguments of this tool call before it ran. Changed: \
         CommandLine.\", the hook added `berth`.",
        WAIT,
        MEASUREMENTS,
        RETRY,
        NO_CACHE,
        BYPASS,
        "Where it cannot add the prefix safely (a heavy command in a loop or in `$(…)`), the \
         hook refuses the command and says how to run it.",
    ]
    .join(" ")
}

const TIME_NOTE: &str = " `time` now also counts the wait in the queue.";

/// What the agent learns: the explanation on the first rewritten or refused command of a
/// session, one line afterwards. Both say which flags the hook added.
fn context(decision: &Decision, first: bool) -> String {
    let (lead, line) = match decision {
        Decision::Rewrite {
            exclusive: true,
            no_cache: true,
            ..
        } => (
            "A hook put `berth --exclusive --no-cache` in front of this command: the project's \
             configuration marks it as a cold-build timing measurement.",
            "berth: `--exclusive --no-cache` added; this measurement runs without build caches \
             once it can run alone (exit status 75: wait, then run it again unchanged).",
        ),
        Decision::Rewrite {
            exclusive: true, ..
        } => (
            "A hook put `berth --exclusive` in front of this command: the project's configuration \
             marks it as a timing measurement.",
            "berth: `--exclusive` added; this measurement waits until it can run alone (exit status \
             75: wait, then run it again unchanged).",
        ),
        Decision::Rewrite { no_cache: true, .. } => (
            "A hook put `berth --no-cache` in front of this command: the project's configuration \
             marks it as a cold-build measurement.",
            "berth: `--no-cache` added; this cold-build measurement runs without build caches \
             after waiting for a machine-wide slot.",
        ),
        Decision::Rewrite { .. } => (
            "A hook put `berth` in front of the heavy part of this command.",
            "berth: prefix added; the command waits for a machine-wide slot, and the wait counts \
             against its timeout.",
        ),
        _ => (
            "A hook refused this command because it could not add the `berth` prefix safely; the \
             reason shows how to run it.",
            "berth: refused because the prefix could not be added safely; run it as the reason \
             shows.",
        ),
    };
    let mut text = if first {
        format!("{lead} {}", explanation())
    } else {
        line.to_string()
    };
    if matches!(decision, Decision::Rewrite { time: true, .. }) {
        text.push_str(TIME_NOTE);
    }
    text
}

/// True the first time it is called for a session, and whenever it cannot tell: an empty marker
/// file per session in the runtime directory remembers the session.
fn first_in_session(session: Option<&str>) -> bool {
    let Some(session) = session.filter(|s| !s.is_empty()) else {
        return true;
    };
    let Some(dir) = config::runtime_dir() else {
        return true;
    };
    let dir = dir.join("hook-sessions");
    if fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&dir)
        .is_err()
    {
        return true;
    }
    let name: String = session
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '_'
            }
        })
        .take(128)
        .collect();
    match fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(dir.join(format!("s-{name}")))
    {
        Ok(_) => true,
        Err(e) => e.kind() != std::io::ErrorKind::AlreadyExists,
    }
}

/// `berth` when the `berth` found on `PATH` is this executable, else this executable's path, so
/// that the rewritten command runs even where `berth` is not installed.
fn prefix(exe: Option<&str>) -> String {
    let Some(exe) = exe else {
        return "berth".into();
    };
    let on_path = std::env::var_os("PATH").and_then(|paths| {
        std::env::split_paths(&paths)
            .filter(|dir| dir.is_absolute())
            .map(|dir| dir.join("berth"))
            .find(|candidate| is_executable(candidate))
    });
    if let Some(found) = on_path
        && matches!((fs::canonicalize(found), fs::canonicalize(exe)), (Ok(a), Ok(b)) if a == b)
    {
        "berth".into()
    } else {
        shell_quote(exe)
    }
}

fn is_executable(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

fn shell_quote(text: &str) -> String {
    let plain = !text.is_empty()
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "/._-+:@%,=".contains(c));
    if plain {
        text.to_string()
    } else {
        format!("'{}'", text.replace('\'', "'\\''"))
    }
}

#[cfg(test)]
mod tests;

//! `berth hook <claude|codex>`: PreToolUse hook that puts `berth` in front of heavy commands.
//!
//! It reads the event on stdin and answers on stdout. Whatever goes wrong inside (bad JSON,
//! another tool, unreadable configuration), it exits 0 without output, which lets the tool call
//! continue unchanged.

mod analyze;
mod pattern;
mod rules;
mod shell;

use crate::{config, project};
use analyze::{Context, Decision, Patterns};
use serde_json::{Value, json};
use std::fs;
use std::io::{Read, Write};
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Harness {
    Claude,
    Codex,
}

pub fn main(args: &[String]) -> ExitCode {
    let harness = match args {
        [h] if h == "claude" => Harness::Claude,
        [h] if h == "codex" => Harness::Codex,
        _ => {
            // Exit 0 even here: exit status 2 from a hook blocks the tool call in Claude Code.
            eprintln!("berth: usage: berth hook <claude|codex>");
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
    if event.get("tool_name")?.as_str()? != "Bash" {
        return None;
    }
    let command = event.get("tool_input")?.get("command")?.as_str()?;
    let cfg = config::load().ok()?;
    let cwd = event
        .get("cwd")
        .and_then(Value::as_str)
        .map(PathBuf::from)
        .or_else(|| std::env::current_dir().ok())?;
    let patterns = Patterns::new(&cfg);
    let (prefix, self_path) = prefix();
    let project_of = |dir: &Path| project::of_dir(&cfg, dir);
    let cx = Context {
        patterns: &patterns,
        cwd,
        home: std::env::var_os("HOME").map(PathBuf::from),
        project_of: &project_of,
        prefix,
        self_path,
    };
    let decision = analyze::analyze(&cx, command);
    if decision == Decision::Pass {
        return None;
    }
    let first = first_in_session(event.get("session_id").and_then(Value::as_str));
    render(harness, &event, &decision, &context(&decision, first))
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

const EXPLANATION: &str = "Heavy commands (builds, tests, linters, type checkers) are queued \
machine-wide by `berth`, because several coding agents share this machine. Waiting in the queue \
counts against the command's timeout, so heavy commands need a generous timeout. Measurements run \
alone (`berth --exclusive`), which is why they may wait longer. Exit status 75 with `berth: machine \
busy, retry later` means a measurement could not get the machine to itself: wait, then run the same \
command again with the prefix; do not drop the prefix. `berth --no-cache <command>` (or \
`BERTH_NO_CACHE=1`) runs a command without build caches, for when a build must really compile \
everything. `BERTH_BYPASS=1` skips the queue, but using it is the user's decision.";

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
        format!("{lead} {EXPLANATION}")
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
/// that the rewritten command runs even where `berth` is not installed. Also returns the path,
/// which counts as an existing prefix.
fn prefix() -> (String, Option<String>) {
    let exe = std::env::current_exe().ok();
    let exe_text = exe.as_deref().and_then(Path::to_str).map(str::to_string);
    let on_path = std::env::var_os("PATH").and_then(|paths| {
        std::env::split_paths(&paths)
            .filter(|dir| dir.is_absolute())
            .map(|dir| dir.join("berth"))
            .find(|candidate| is_executable(candidate))
    });
    let same = match (on_path, &exe) {
        (Some(found), Some(exe)) => match (fs::canonicalize(found), fs::canonicalize(exe)) {
            (Ok(a), Ok(b)) => a == b,
            _ => false,
        },
        _ => false,
    };
    let emitted = match &exe_text {
        Some(path) if !same => shell_quote(path),
        _ => "berth".to_string(),
    };
    (emitted, exe_text)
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

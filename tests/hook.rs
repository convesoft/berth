//! `berth hook` as the harnesses run it: the real binary, an event on stdin, the answer on
//! stdout. Each test has its own configuration and runtime directory under the temporary
//! directory, so no live state is touched.

use serde_json::{Value, json};
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

const BERTH: &str = env!("CARGO_BIN_EXE_berth");

struct Dir(PathBuf);

impl Dir {
    fn new() -> Dir {
        static N: AtomicUsize = AtomicUsize::new(0);
        let n = N.fetch_add(1, Ordering::SeqCst);
        let path = std::env::temp_dir().join(format!("berth-hook-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        Dir(path)
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct Hook<'a> {
    dir: &'a Dir,
    path: String,
    config: Option<String>,
}

impl<'a> Hook<'a> {
    fn new(dir: &'a Dir) -> Hook<'a> {
        Hook {
            dir,
            // No `berth` on this PATH: the hook must name itself by its path.
            path: "/usr/bin:/bin".into(),
            config: None,
        }
    }

    fn config(mut self, text: &str) -> Self {
        self.config = Some(text.into());
        self
    }

    fn run(&self, args: &[&str], stdin: &str) -> Output {
        let config = self.dir.path("config.toml");
        if let Some(text) = &self.config {
            std::fs::write(&config, text).unwrap();
        }
        let mut child = Command::new(BERTH)
            .arg("hook")
            .args(args)
            .env("BERTH_CONFIG", &config)
            .env("BERTH_RUNTIME_DIR", self.dir.path("runtime"))
            .env("PATH", &self.path)
            .env("HOME", self.dir.path("home"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(stdin.as_bytes())
            .unwrap();
        child.wait_with_output().unwrap()
    }

    /// Runs the hook on a Bash event; None when it printed nothing.
    fn bash(&self, harness: &str, session: &str, cwd: &Path, command: &str) -> Option<Value> {
        let event = json!({
            "session_id": session,
            "transcript_path": "/dev/null",
            "cwd": cwd,
            "permission_mode": "bypassPermissions",
            "hook_event_name": "PreToolUse",
            "tool_name": "Bash",
            "tool_input": {
                "command": command,
                "description": "Run it",
                "timeout": 600000,
                "run_in_background": false,
            },
            "tool_use_id": "toolu_1",
        });
        let out = self.run(&[harness], &event.to_string());
        assert!(out.status.success(), "{out:?}");
        let stdout = String::from_utf8(out.stdout).unwrap();
        if stdout.trim().is_empty() {
            return None;
        }
        Some(serde_json::from_str(&stdout).unwrap())
    }
}

fn output(answer: &Option<Value>) -> &Value {
    &answer.as_ref().expect("an answer")["hookSpecificOutput"]
}

fn exe() -> String {
    std::fs::canonicalize(BERTH)
        .unwrap()
        .to_str()
        .unwrap()
        .to_string()
}

#[test]
fn claude_rewrite_keeps_the_other_fields_and_leaves_permission_alone() {
    let dir = Dir::new();
    let hook = Hook::new(&dir);
    let answer = hook.bash("claude", "c1", &dir.0, "cd x && cargo test 2>&1 | tail");
    let o = output(&answer);
    assert_eq!(o["hookEventName"], "PreToolUse");
    let input = &o["updatedInput"];
    assert_eq!(
        input["command"],
        format!("cd x && {} cargo test 2>&1 | tail", exe())
    );
    assert_eq!(input["description"], "Run it");
    assert_eq!(input["timeout"], 600000);
    assert_eq!(input["run_in_background"], false);
    assert!(o.get("permissionDecision").is_none());
}

#[test]
fn codex_rewrite_allows() {
    let dir = Dir::new();
    let answer = Hook::new(&dir).bash("codex", "x1", &dir.0, "pnpm test");
    let o = output(&answer);
    assert_eq!(o["permissionDecision"], "allow");
    assert_eq!(o["updatedInput"]["command"], format!("{} pnpm test", exe()));
}

#[test]
fn refusal_in_both_formats() {
    let dir = Dir::new();
    let hook = Hook::new(&dir);
    for harness in ["claude", "codex"] {
        let answer = hook.bash(
            harness,
            harness,
            &dir.0,
            "for c in a b; do cargo test -p $c; done",
        );
        let o = output(&answer);
        assert_eq!(o["permissionDecision"], "deny");
        let reason = o["permissionDecisionReason"].as_str().unwrap();
        assert!(
            reason.contains(&format!(
                "for c in a b; do {} cargo test -p $c; done",
                exe()
            )),
            "{reason}"
        );
        assert!(o.get("updatedInput").is_none());
        assert!(o["additionalContext"].as_str().unwrap().contains("refused"));
    }
}

#[test]
fn cheap_commands_and_other_tools_pass_silently() {
    let dir = Dir::new();
    let hook = Hook::new(&dir);
    for command in [
        "cargo fmt",
        "git status",
        "pnpm install",
        "cargo --version",
        "ls",
    ] {
        assert!(
            hook.bash("claude", "c", &dir.0, command).is_none(),
            "{command}"
        );
    }
    let other = json!({"session_id": "c", "cwd": "/", "tool_name": "Read",
                       "tool_input": {"file_path": "/etc/hostname"}});
    for input in [
        other.to_string(),
        "not json".to_string(),
        json!({"tool_name": "Bash", "tool_input": {"command": ["cargo", "test"]}}).to_string(),
        json!({"tool_name": "Bash"}).to_string(),
        String::new(),
    ] {
        let out = hook.run(&["claude"], &input);
        assert!(out.status.success());
        assert!(out.stdout.is_empty(), "{input}: {out:?}");
    }
}

#[test]
fn bad_configuration_or_arguments_change_nothing() {
    let dir = Dir::new();
    let hook = Hook::new(&dir).config("slots = \"four\"\n");
    assert!(hook.bash("claude", "c", &dir.0, "cargo test").is_none());
    let hook = Hook::new(&dir).config("heavy = [");
    assert!(hook.bash("codex", "c", &dir.0, "cargo test").is_none());
    for args in [&["cursor"][..], &[][..], &["claude", "extra"][..]] {
        let out = Hook::new(&dir).run(args, "{}");
        assert!(out.status.success(), "{args:?}");
        assert!(out.stdout.is_empty());
        assert!(String::from_utf8_lossy(&out.stderr).starts_with("berth: "));
    }
}

#[test]
fn explanation_once_per_session() {
    let dir = Dir::new();
    let hook = Hook::new(&dir);
    let context = |session: &str, command: &str| {
        output(&hook.bash("claude", session, &dir.0, command))["additionalContext"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let first = context("s-1", "cargo test");
    assert!(first.contains("machine busy, retry later"), "{first}");
    let second = context("s-1", "cargo build");
    assert!(
        !second.contains("machine busy") && second.lines().count() == 1,
        "{second}"
    );
    let refused = context("s-1", "echo $(cargo build)");
    assert!(!refused.contains("machine busy"), "{refused}");
    assert!(context("s-2", "cargo test").contains("machine busy"));
    assert!(
        dir.path("runtime/hook-sessions/s-s-1").exists(),
        "marker in the runtime directory"
    );
}

#[test]
fn explanation_every_time_without_a_runtime_directory() {
    let dir = Dir::new();
    std::fs::write(dir.path("runtime"), "a file, not a directory").unwrap();
    let hook = Hook::new(&dir);
    for _ in 0..2 {
        let answer = hook.bash("codex", "s", &dir.0, "cargo test");
        let context = output(&answer)["additionalContext"].as_str().unwrap();
        assert!(context.contains("machine busy"), "{context}");
    }
}

#[test]
fn prefix_is_berth_when_path_finds_this_executable() {
    let dir = Dir::new();
    let bin = dir.path("bin");
    std::fs::create_dir(&bin).unwrap();
    std::os::unix::fs::symlink(BERTH, bin.join("berth")).unwrap();
    let mut hook = Hook::new(&dir);
    hook.path = format!("{}:/usr/bin:/bin", bin.display());
    let answer = hook.bash("claude", "c", &dir.0, "timeout 600 cargo test");
    assert_eq!(
        output(&answer)["updatedInput"]["command"],
        "berth timeout 600 cargo test"
    );

    // A different `berth` first on PATH: the hook names itself by its path.
    let other = dir.path("other");
    std::fs::create_dir(&other).unwrap();
    std::fs::write(other.join("berth"), "#!/bin/sh\n").unwrap();
    std::fs::set_permissions(other.join("berth"), std::fs::Permissions::from_mode(0o755)).unwrap();
    hook.path = format!("{}:{}:/usr/bin", other.display(), bin.display());
    let answer = hook.bash("claude", "c", &dir.0, "cargo test");
    assert_eq!(
        output(&answer)["updatedInput"]["command"],
        format!("{} cargo test", exe())
    );
    assert!(
        hook.bash("claude", "c", &dir.0, &format!("{} cargo test", exe()))
            .is_none()
    );
}

#[test]
fn measurements_get_exclusive_from_the_configuration() {
    let dir = Dir::new();
    // The temporary directory is in no repository: its project has no table of its own, so
    // `[project.default]` applies.
    let hook = Hook::new(&dir).config(
        "light = [\"cargo test --no-run\"]\n\
         [project.default]\n\
         exclusive = [\"cargo test --test performance --release\", \"hyperfine\"]\n\
         heavy = [\"scripts/verify.sh\"]\n",
    );
    let command = |c: &str| {
        hook.bash("codex", "m", &dir.0, c)
            .map(|a| a["hookSpecificOutput"]["updatedInput"]["command"].clone())
    };
    let e = exe();
    assert_eq!(
        command("cargo test --test performance --release --locked"),
        Some(format!("{e} --exclusive cargo test --test performance --release --locked").into())
    );
    assert_eq!(
        command("berth cargo test --test performance --release"),
        Some("berth --exclusive cargo test --test performance --release".into())
    );
    assert_eq!(
        command("hyperfine 'cargo build'"),
        Some(format!("{e} --exclusive hyperfine 'cargo build'").into())
    );
    assert_eq!(
        command("./scripts/verify.sh full"),
        Some(format!("{e} ./scripts/verify.sh full").into())
    );
    assert_eq!(command("cargo test --no-run --release"), None);
    assert_eq!(
        command("cargo test --release"),
        Some(format!("{e} cargo test --release").into())
    );
}

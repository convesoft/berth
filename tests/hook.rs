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
            config: Some(r#"shared = ["cargo {test,build}", "pnpm test"]"#.into()),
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

// @mara verifies REQ-REWRITE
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

// @mara verifies REQ-HOOK-FAILURE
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

// @mara verifies REQ-HOOK-FAILURE
#[test]
fn bad_configuration_or_arguments_change_nothing() {
    let dir = Dir::new();
    let hook = Hook::new(&dir).config("slots = \"four\"\n");
    assert!(hook.bash("claude", "c", &dir.0, "cargo test").is_none());
    let hook = Hook::new(&dir).config("slots = 0\nexclusive = ['cargo test']");
    assert!(hook.bash("codex", "c", &dir.0, "cargo test").is_none());
    let hook = Hook::new(&dir).config("heavy = [");
    assert!(hook.bash("codex", "c", &dir.0, "cargo test").is_none());
    for args in [&["cursor"][..], &[][..], &["claude", "extra"][..]] {
        // Usage errors return before reading stdin. Writing an event races the child exiting.
        let out = Hook::new(&dir).run(args, "");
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
         heavy = [\"scripts/verify.sh\", \"cargo test\"]\n",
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

#[test]
fn cold_builds_get_no_cache_from_the_configuration() {
    let dir = Dir::new();
    // As above, `[project.default]` is the project table of the temporary directory.
    let hook = Hook::new(&dir).config(
        "shared = [\"cargo test\"]\n[project.default]\n\
         exclusive = [\"cargo build --release\"]\n\
         no_cache = [\"cargo build\", \"status\"]\n",
    );
    let e = exe();
    for harness in ["claude", "codex"] {
        let command = |c: &str| {
            hook.bash(harness, harness, &dir.0, c).map(|a| {
                a["hookSpecificOutput"]["updatedInput"]["command"]
                    .as_str()
                    .unwrap()
                    .to_string()
            })
        };
        for (given, want) in [
            ("cargo build", Some(format!("{e} --no-cache cargo build"))),
            (
                "cargo build --release",
                Some(format!("{e} --exclusive --no-cache cargo build --release")),
            ),
            (
                "berth cargo build",
                Some("berth --no-cache cargo build".into()),
            ),
            (
                "berth --no-cache cargo build --release",
                Some("berth --no-cache --exclusive cargo build --release".into()),
            ),
            ("berth -x --no-cache cargo build --release", None),
            (
                "BERTH_NO_CACHE=1 cargo build",
                Some(format!("BERTH_NO_CACHE=1 {e} cargo build")),
            ),
            ("status", Some(format!("{e} --no-cache -- status"))),
            ("berth status", None),
            ("cargo test", Some(format!("{e} cargo test"))),
        ] {
            let got = command(given);
            assert_eq!(got, want, "{harness}: {given}");
            if let Some(rewritten) = got {
                assert_eq!(command(&rewritten), None, "{harness}: again {rewritten}");
            }
        }
    }
}

#[test]
fn the_agent_learns_about_no_cache() {
    let dir = Dir::new();
    let hook = Hook::new(&dir)
        .config("shared = [\"cargo test\"]\n[project.default]\nno_cache = [\"cargo build\"]\n");
    let context = |command: &str| {
        output(&hook.bash("claude", "nc", &dir.0, command))["additionalContext"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let first = context("cargo build");
    assert!(
        first.starts_with("A hook put `berth --no-cache` in front of this command"),
        "{first}"
    );
    assert!(first.contains("`berth --no-cache <command>`"), "{first}");
    let later = context("cargo build -p x");
    assert!(
        later.starts_with("berth: `--no-cache` added;") && later.lines().count() == 1,
        "{later}"
    );
    let plain = context("cargo test");
    assert!(!plain.contains("--no-cache"), "{plain}");
}

/// The rewritten command of a program named like a subcommand runs that program, without
/// caches, where `berth status` would have shown the slots. `BERTH_BYPASS=1` keeps the run out
/// of the queue and systemd: what is checked here is how `berth` reads the hook's words.
#[test]
fn a_program_named_like_a_subcommand_runs_as_the_program() {
    let dir = Dir::new();
    let bin = dir.path("bin");
    std::fs::create_dir(&bin).unwrap();
    let status = bin.join("status");
    std::fs::write(
        &status,
        "#!/bin/sh\necho \"program: BERTH_NO_CACHE=$BERTH_NO_CACHE NX_SKIP_NX_CACHE=$NX_SKIP_NX_CACHE\"\n",
    )
    .unwrap();
    std::fs::set_permissions(&status, std::fs::Permissions::from_mode(0o755)).unwrap();
    let hook = Hook::new(&dir).config("[project.default]\nno_cache = [\"status\"]\n");
    let answer = hook.bash("codex", "p", &dir.0, "status");
    let rewritten = output(&answer)["updatedInput"]["command"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(rewritten, format!("{} --no-cache -- status", exe()));
    let run = |command: &str| {
        let out = Command::new("sh")
            .args(["-c", command])
            .env_remove("BERTH_NO_CACHE")
            .env_remove("NX_SKIP_NX_CACHE")
            .env_remove("BERTH_SLOT")
            .env("BERTH_BYPASS", "1")
            .env("BERTH_CONFIG", dir.path("config.toml"))
            .env("BERTH_RUNTIME_DIR", dir.path("runtime"))
            .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert!(out.status.success(), "{command}: {out:?}");
        String::from_utf8(out.stdout).unwrap()
    };
    assert_eq!(
        run(&rewritten),
        "program: BERTH_NO_CACHE=1 NX_SKIP_NX_CACHE=true\n"
    );
    assert!(!run(&format!("{} status", exe())).contains("program:"));
}

/// An Antigravity event: `run_command` with `args`, from an agent in `cwd`.
fn agy_event(args: Value, cwd: Option<&Path>, workspaces: &[&Path]) -> String {
    let mut event = json!({
        "hookEventName": "PreToolUse",
        "conversationId": "22e2c1f0-agy",
        "workspacePaths": workspaces,
        "modelName": "auto",
        "lastUserInput": "build it",
        "stepIdx": 2,
        "transcriptPath": "/dev/null",
        "artifactDirectoryPath": "/dev/null",
        "toolCall": {"id": "call_1", "name": "run_command", "args": args},
    });
    if let Some(cwd) = cwd {
        event["cwd"] = json!(cwd);
    }
    event.to_string()
}

fn agy_command(command: &str) -> Value {
    json!({"CommandLine": command, "WaitMsBeforeAsync": 5000, "toolSummary": "run it"})
}

/// Runs `berth hook antigravity`; None when it printed nothing.
fn agy(hook: &Hook, stdin: &str) -> Option<Value> {
    let out = hook.run(&["antigravity"], stdin);
    assert!(out.status.success(), "{out:?}");
    let stdout = String::from_utf8(out.stdout).unwrap();
    if stdout.trim().is_empty() {
        return None;
    }
    Some(serde_json::from_str(&stdout).unwrap())
}

#[test]
fn antigravity_rewrite_asks_with_the_new_command_line_only() {
    let dir = Dir::new();
    let hook = Hook::new(&dir);
    let answer = agy(
        &hook,
        &agy_event(agy_command("cargo test 2>&1 | tail"), Some(&dir.0), &[]),
    );
    assert_eq!(
        answer,
        Some(json!({"decision": "ask",
                    "overwrite": {"CommandLine": format!("{} cargo test 2>&1 | tail", exe())}}))
    );
}

// @mara verifies REQ-REWRITE
#[test]
fn antigravity_refusal_carries_the_example_and_the_short_explanation() {
    let dir = Dir::new();
    let answer = agy(
        &Hook::new(&dir),
        &agy_event(
            agy_command("for c in a b; do cargo test -p $c; done"),
            Some(&dir.0),
            &[],
        ),
    )
    .unwrap();
    assert_eq!(answer["decision"], "deny");
    assert_eq!(answer.as_object().unwrap().len(), 2, "{answer}");
    let reason = answer["reason"].as_str().unwrap();
    assert!(
        reason.contains(&format!(
            "for c in a b; do {} cargo test -p $c; done",
            exe()
        )),
        "{reason}"
    );
    assert!(reason.contains("machine busy, retry later"), "{reason}");
}

// @mara verifies REQ-HOOK-FAILURE
/// Antigravity denies a call whose hook prints JSON without `decision`, so every pass and every
/// error prints nothing at all.
#[test]
fn antigravity_passes_print_nothing() {
    let dir = Dir::new();
    let hook = Hook::new(&dir);
    for command in ["cargo fmt", "git status", "ls", "berth cargo test"] {
        assert_eq!(
            agy(&hook, &agy_event(agy_command(command), Some(&dir.0), &[])),
            None,
            "{command}"
        );
    }
    let view = json!({"hookEventName": "PreToolUse", "cwd": dir.0,
                      "toolCall": {"name": "view_file", "args": {"AbsolutePath": "/etc/hostname"}}});
    let post = json!({"hookEventName": "PostToolUse", "cwd": dir.0,
                      "toolCall": {"name": "run_command", "args": {"CommandLine": "cargo test"}}});
    let stop = json!({"hookEventName": "Stop", "cwd": dir.0});
    let not_text = json!({"hookEventName": "PreToolUse", "cwd": dir.0,
                          "toolCall": {"name": "run_command", "args": {"CommandLine": ["cargo", "test"]}}});
    for input in [
        view.to_string(),
        post.to_string(),
        stop.to_string(),
        not_text.to_string(),
        agy_event(agy_command("cargo test"), None, &[]),
        "not json".to_string(),
        String::new(),
    ] {
        let out = hook.run(&["antigravity"], &input);
        assert!(out.status.success());
        assert!(out.stdout.is_empty(), "{input}: {out:?}");
    }
    let broken = Hook::new(&dir).config("slots = \"four\"\n");
    assert_eq!(
        agy(
            &broken,
            &agy_event(agy_command("cargo test"), Some(&dir.0), &[])
        ),
        None
    );
}

#[test]
fn antigravity_session_start_injects_the_explanation() {
    let dir = Dir::new();
    let event = json!({"hookEventName": "SessionStart", "conversationId": "c", "cwd": dir.0,
                       "workspacePaths": [dir.0]});
    let answer = agy(&Hook::new(&dir), &event.to_string()).unwrap();
    let steps = answer["injectSteps"].as_array().unwrap();
    assert_eq!(steps.len(), 1, "{answer}");
    let text = steps[0]["systemMessage"]["systemMessage"].as_str().unwrap();
    assert!(
        text.contains("A pre-tool hook changed the arguments"),
        "{text}"
    );
    assert!(text.contains("machine busy, retry later"), "{text}");
    let broken = Hook::new(&dir).config("heavy = [");
    assert_eq!(agy(&broken, &event.to_string()), None);
}

/// The project, and with it the measurement patterns, comes from the tool call's `Cwd`, else the
/// agent's `cwd`, else its first workspace: never from the hook's own working directory.
#[test]
fn antigravity_finds_the_project_where_the_command_runs() {
    let dir = Dir::new();
    let mara = dir.path("mara");
    let elsewhere = dir.path("elsewhere");
    std::fs::create_dir_all(mara.join(".git")).unwrap();
    std::fs::write(mara.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
    std::fs::create_dir_all(&elsewhere).unwrap();
    let hook = Hook::new(&dir)
        .config("shared = [\"cargo build\"]\n[project.mara]\nexclusive = [\"cargo build\"]\n");
    let line = |args: Value, cwd: Option<&Path>, workspaces: &[&Path]| {
        agy(&hook, &agy_event(args, cwd, workspaces)).map(|a| a["overwrite"]["CommandLine"].clone())
    };
    let exclusive = Some(json!(format!("{} --exclusive cargo build", exe())));
    let shared = Some(json!(format!("{} cargo build", exe())));
    let with_cwd = |cwd: &Path| {
        let mut args = agy_command("cargo build");
        args["Cwd"] = json!(cwd);
        args
    };
    assert_eq!(line(with_cwd(&mara), Some(&elsewhere), &[]), exclusive);
    assert_eq!(line(with_cwd(&elsewhere), Some(&mara), &[&mara]), shared);
    assert_eq!(
        line(agy_command("cargo build"), Some(&mara), &[]),
        exclusive
    );
    let mut relative = agy_command("cargo build");
    relative["Cwd"] = json!("mara");
    assert_eq!(line(relative, Some(&dir.0), &[]), exclusive);
    assert_eq!(
        line(agy_command("cargo build"), None, &[&mara, &elsewhere]),
        exclusive
    );
    assert_eq!(
        line(agy_command("cargo build"), None, &[&elsewhere, &mara]),
        shared
    );
}

// @mara verifies REQ-CLASSIFICATION
#[test]
fn no_rules_leave_even_unsafe_shell_constructs_alone() {
    let dir = Dir::new();
    let mut hook = Hook::new(&dir);
    hook.config = None;
    for command in [
        "cargo test",
        "cargo build --release",
        "pnpm nx run-many -t test",
        "pnpm run checks",
        "for f in a b; do cargo test; done",
        "cargo test '",
    ] {
        assert_eq!(hook.bash("codex", "pass", &dir.0, command), None);
    }
    std::fs::write(dir.path(".berth.toml"), r#"shared = ["cargo test"]"#).unwrap();
    // A rules file outside a checkout, or in a subdirectory, has no effect.
    assert_eq!(hook.bash("codex", "pass", &dir.0, "cargo test"), None);
}

// @mara verifies REQ-CLASSIFICATION
#[test]
fn machine_matches_win_over_checkout_rules_and_all_other_commands_pass() {
    let dir = Dir::new();
    std::fs::create_dir_all(dir.path("demo/.git")).unwrap();
    std::fs::write(dir.path("demo/.git/HEAD"), "ref: refs/heads/main\n").unwrap();
    std::fs::write(
        dir.path("demo/.berth.toml"),
        r#"
        skip = ["cargo bench", "cargo test -p fast"]
        exclusive = ["cargo test", "cargo build"]
        shared = ["cargo test", "cargo clippy"]
        no_cache = ["cargo build", "cargo clean", "cargo test --release"]
    "#,
    )
    .unwrap();
    let hook = Hook::new(&dir).config(
        r#"
        shared = ["cargo build"]
        skip = ["cargo clippy"]
        [project.demo]
        exclusive = ["cargo bench"]
    "#,
    );
    for (command, prefix) in [
        ("cargo build", Some("")),
        ("cargo clippy", None),
        ("cargo bench", Some(" --exclusive")),
        ("cargo test -p fast --release", None),
        ("cargo test --release", Some(" --exclusive --no-cache")),
        ("cargo clean", Some(" --no-cache")),
        ("cargo check", None),
    ] {
        let response = hook.bash("codex", "test", &dir.path("demo"), command);
        let got = response
            .as_ref()
            .map(|r| &r["hookSpecificOutput"]["updatedInput"]["command"]);
        let expected = prefix.map(|flags| Value::String(format!("{}{flags} {command}", exe())));
        assert_eq!(got, expected.as_ref(), "{command}");
    }
}

#[test]
fn cd_to_a_worktree_uses_its_own_rules_and_the_main_project_name() {
    let dir = Dir::new();
    std::fs::create_dir_all(dir.path("demo/.git/worktrees/topic")).unwrap();
    std::fs::write(dir.path("demo/.git/HEAD"), "ref: refs/heads/main\n").unwrap();
    std::fs::write(dir.path("demo/.git/worktrees/topic/commondir"), "../..\n").unwrap();
    std::fs::create_dir_all(dir.path("topic/src")).unwrap();
    std::fs::write(
        dir.path("topic/.git"),
        "gitdir: ../demo/.git/worktrees/topic\n",
    )
    .unwrap();
    std::fs::write(dir.path("demo/.berth.toml"), r#"skip = ["*"]"#).unwrap();
    std::fs::write(dir.path("topic/src/.berth.toml"), r#"skip = ["*"]"#).unwrap();
    std::fs::write(
        dir.path("topic/.berth.toml"),
        include_str!("../examples/mara.toml"),
    )
    .unwrap();
    let hook = Hook::new(&dir).config("[project.demo]\nshared = [\"local-build\"]");
    let command = "cd ../topic/src && pnpm run checks && local-build";
    let answer = hook.bash("claude", "wt", &dir.path("demo"), command);
    let e = exe();
    assert_eq!(
        output(&answer)["updatedInput"]["command"],
        format!("cd ../topic/src && {e} --exclusive pnpm run checks && {e} local-build")
    );
}

// @mara verifies REQ-CHECKOUT-RULES
#[test]
fn invalid_checkout_files_are_ignored_and_machine_rules_still_apply() {
    let dir = Dir::new();
    std::fs::create_dir_all(dir.path(".git")).unwrap();
    std::fs::write(dir.path(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
    let file = dir.path(".berth.toml");
    let hook = Hook::new(&dir).config("shared = [\"local\"]");
    for extra in [
        "slots = 32",
        "[env]\nBAD = 'x'",
        "heavy = ['other']",
        "shared = [",
    ] {
        std::fs::write(&file, format!("exclusive = ['test']\n{extra}")).unwrap();
        assert_eq!(hook.bash("claude", "bad", &dir.0, "test"), None);
        assert!(hook.bash("claude", "bad", &dir.0, "local").is_some());
    }
    std::fs::write(
        &file,
        format!("exclusive = ['test']\n#{}", "a".repeat(65536)),
    )
    .unwrap();
    assert_eq!(hook.bash("claude", "bad", &dir.0, "test"), None);
    std::fs::remove_file(&file).unwrap();
    std::fs::create_dir(&file).unwrap();
    assert_eq!(hook.bash("claude", "bad", &dir.0, "test"), None);
    std::fs::remove_dir(&file).unwrap();
    std::fs::write(dir.path("elsewhere"), "exclusive = ['test']").unwrap();
    std::os::unix::fs::symlink(dir.path("elsewhere"), &file).unwrap();
    assert_eq!(hook.bash("claude", "bad", &dir.0, "test"), None);
}

// @mara verifies REQ-CLI-OUTPUT
#[test]
fn explain_formats_preserve_hook_decisions_and_argument_boundaries() {
    let dir = Dir::new();
    let hook = Hook::new(&dir)
        .config("shared = ['cargo test']\nexclusive = ['cargo bench']\nskip = ['cargo fmt']");
    let line = "cargo test --json | tail && cargo bench";
    let answer = hook.bash("codex", "formats", &dir.0, line);
    let explain = |args: &[&str]| {
        let out = Command::new(BERTH)
            .current_dir(&dir.0)
            .arg("explain")
            .args(args)
            .env("BERTH_CONFIG", dir.path("config.toml"))
            .env("BERTH_RUNTIME_DIR", dir.path("explain-runtime"))
            .env("PATH", &hook.path)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        assert!(out.stderr.is_empty(), "{out:?}");
        assert!(!out.stdout.contains(&0x1b));
        out.stdout
    };
    assert_eq!(explain(&[line]), explain(&["--plain", line]));
    let json = |args: &[&str]| -> Value { serde_json::from_slice(&explain(args)).unwrap() };
    let report = json(&["--json", line]);
    assert_eq!(report["command"], line);
    assert_eq!(report["decision"], "shared and exclusive");
    assert_eq!(
        report["rewrite"],
        output(&answer)["updatedInput"]["command"]
    );
    let steps = &report["steps"];
    assert_eq!(
        steps[0]["matches"][0],
        json!({
            "kind": "shared", "pattern": "cargo test", "source": dir.path("config.toml")
        })
    );
    assert_eq!(steps[1]["matches"], json!([]));
    assert_eq!(steps[2]["matches"][0]["kind"], "exclusive");
    let report = json(&["--json", "--", "cargo", "test", "--plain", "two words"]);
    assert_eq!(report["command"], "cargo test --plain 'two words'");
    assert_eq!(json(&["--json", "cargo fmt"])["decision"], "skip");
    let pass = json(&["--json", "touch marker"]);
    assert_eq!(pass["decision"], "unchanged");
    assert_eq!(pass["reason"], "No matching rule");
    let refusal = json(&["--json", "for x in a; do cargo test; done"]);
    assert_eq!(refusal["decision"], "refuse");
    assert!(refusal["reason"].as_str().unwrap().contains("loop"));
    assert!(refusal["rewrite"].is_null());
    assert!(!dir.path("marker").exists());
    assert!(!dir.path("explain-runtime").exists());
}

// @mara verifies REQ-EXPLAIN
#[test]
fn explain_reports_the_same_rules_and_rewrite_without_executing_the_command() {
    let dir = Dir::new();
    std::fs::create_dir_all(dir.path(".git")).unwrap();
    std::fs::write(dir.path(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
    std::fs::write(
        dir.path(".berth.toml"),
        "exclusive = ['pnpm checks']\nno_cache = ['pnpm checks', 'cold']",
    )
    .unwrap();
    std::fs::write(dir.path("config.toml"), "skip = ['pnpm checks:fast']").unwrap();
    let explain = |args: &[&str]| {
        let out = Command::new(BERTH)
            .current_dir(&dir.0)
            .arg("explain")
            .args(args)
            .env("BERTH_CONFIG", dir.path("config.toml"))
            .env("BERTH_RUNTIME_DIR", dir.path("runtime"))
            .env("PATH", "/usr/bin:/bin")
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        String::from_utf8(out.stdout).unwrap()
    };
    let report = explain(&["--", "pnpm", "run", "checks", "with spaces"]);
    for part in [
        "Decision: exclusive",
        "Matched: exclusive = \"pnpm checks\"",
        "Matched: no_cache",
        ".berth.toml",
        "--exclusive --no-cache pnpm run checks 'with spaces'",
    ] {
        assert!(report.contains(part), "{report}");
    }
    let report = explain(&["pnpm checks:fast"]);
    assert!(
        report.contains("Decision: skip") && report.contains("config.toml"),
        "{report}"
    );
    assert!(explain(&["berth -x cold"]).contains("Decision: exclusive"));
    assert!(explain(&["cold && pnpm checks"]).contains("Decision: shared and exclusive"));
    let report = explain(&["bash -c 'pnpm checks'"]);
    assert!(!report.contains("No matching rule"));
    assert_eq!(report.matches("Decision:").count(), 1);
    let report = explain(&["berth --exclusive --no-cache pnpm checks"]);
    assert!(report.contains("Decision: already wrapped") && report.contains("Project:"));
    assert!(explain(&["touch marker"]).contains("No matching rule"));
    assert!(explain(&["for item in a; do pnpm checks; done"]).contains("Decision: refuse"));
    assert!(!dir.path("marker").exists());
    assert!(!dir.path("runtime").exists());
}

#[test]
fn example_checkouts_keep_help_and_version_requests_out_of_the_queue() {
    let dir = Dir::new();
    std::fs::create_dir_all(dir.path(".git")).unwrap();
    std::fs::write(dir.path(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
    let hook = Hook::new(&dir).config(include_str!("../examples/config.toml"));
    for rules in [
        include_str!("../examples/mara.toml"),
        include_str!("../examples/zban.toml"),
        include_str!("../examples/nx-rust.toml"),
    ] {
        std::fs::write(dir.path(".berth.toml"), rules).unwrap();
        assert!(
            hook.bash("claude", "examples", &dir.0, "cargo bench")
                .is_some()
        );
        for cmd in [
            "cargo test -h",
            "nx build --help",
            "hyperfine --version",
            "cargo bench --help",
        ] {
            assert_eq!(hook.bash("claude", "examples", &dir.0, cmd), None);
        }
    }
}

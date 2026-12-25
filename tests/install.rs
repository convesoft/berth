//! `berth install` and `berth uninstall` against fixture directories: the real binary, real files
//! and, for the Codex trust step, the real `codex app-server` (which needs no login for
//! `hooks/list`; those tests fail when `codex` is not installed). Every run passes all
//! target directories explicitly (Antigravity's gemini directory and T3 Code's home too) and points
//! the environment's defaults into the fixture, so nothing outside it is touched. HOME stays as it
//! is except in the test of the defaults, because a `codex` installed through mise needs the real
//! HOME to start.

use serde_json::Value;
use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

const BERTH: &str = env!("CARGO_BIN_EXE_berth");

/// The real `~/.claude/settings.json` of this machine, with other values: Claude Code's form.
const SETTINGS: &str = r#"{
  "env": {
    "SOME_FLAG": "1",
    "OTHER": "x"
  },
  "hooks": {},
  "enableWorkflows": true,
  "modelSettings": {
    "claude-opus-5-5": {
      "effortLevel": "xhigh"
    }
  },
  "pluginConfigs": {
    "p@market": {
      "options": {
        "ui_mode": "full"
      }
    }
  },
  "theme": "custom:omarchy"
}
"#;

const HOOKS_JSON: &str = "{\n  \"hooks\": {}\n}\n";

struct Fixture {
    root: PathBuf,
}

impl Fixture {
    fn new() -> Fixture {
        static N: AtomicUsize = AtomicUsize::new(0);
        let n = N.fetch_add(1, Ordering::SeqCst);
        let root =
            std::env::temp_dir().join(format!("berth-install-test-{}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        for dir in ["bin", "config", "claude", "codex", "runtime"] {
            fs::create_dir_all(root.join(dir)).unwrap();
        }
        Fixture { root }
    }

    fn path(&self, rel: &str) -> PathBuf {
        self.root.join(rel)
    }

    fn write(&self, rel: &str, text: &str) {
        let path = self.path(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn read(&self, rel: &str) -> String {
        fs::read_to_string(self.path(rel)).unwrap()
    }

    fn json(&self, rel: &str) -> Value {
        serde_json::from_str(&self.read(rel)).unwrap()
    }

    fn hooks_file(&self) -> String {
        self.path("codex/hooks.json").display().to_string()
    }

    /// `berth <subcommand> <fixture directories> <rest of args>`: options in `args` come last,
    /// so a test can point one of the directories elsewhere in the fixture.
    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(BERTH);
        command
            .args(&args[..1])
            .arg("--bin-dir")
            .arg(self.path("bin"))
            .arg("--config-dir")
            .arg(self.path("config"))
            .arg("--claude-dir")
            .arg(self.path("claude"))
            .arg("--codex-home")
            .arg(self.path("codex"))
            .arg("--gemini-dir")
            .arg(self.path("gemini"))
            .arg("--t3-dir")
            .arg(self.path("t3"))
            .args(&args[1..])
            .env("XDG_CONFIG_HOME", self.path("config"))
            .env("CLAUDE_CONFIG_DIR", self.path("claude"))
            .env("CODEX_HOME", self.path("codex"))
            .env("GEMINI_HOME", self.path("gemini"))
            .env("T3CODE_HOME", self.path("t3"))
            .env("BERTH_CONFIG", self.path("config/berth/config.toml"))
            .env("BERTH_RUNTIME_DIR", self.path("runtime"))
            .env_remove("BERTH_BYPASS")
            .env_remove("BERTH_SLOT");
        command
    }

    fn run(&self, args: &[&str]) -> Output {
        self.command(args).output().unwrap()
    }

    /// Every file under the fixture with its content, apart from Codex's own state files.
    fn snapshot(&self) -> BTreeMap<PathBuf, Vec<u8>> {
        fn walk(dir: &Path, out: &mut BTreeMap<PathBuf, Vec<u8>>) {
            for entry in fs::read_dir(dir).unwrap().flatten() {
                let path = entry.path();
                if path.is_dir() {
                    walk(&path, out);
                } else {
                    out.insert(path.clone(), fs::read(&path).unwrap_or_default());
                }
            }
        }
        let mut out = BTreeMap::new();
        walk(&self.root, &mut out);
        out
    }

    /// Creates a T3 Code Antigravity profile with a `config` directory, as T3 Code lays it out,
    /// and returns its path relative to the fixture.
    fn profile(&self, hash: &str) -> String {
        let profile = format!("t3/userdata/providers/antigravity/{hash}");
        self.write(&format!("{profile}/config/mcp_config.json"), "{}\n");
        self.write(&format!("{profile}/antigravity-acp/settings.json"), "{}\n");
        profile
    }

    fn backups(&self, dir: &str) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(self.path(dir))
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.contains(".berth-backup-"))
            .collect();
        names.sort();
        names
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

fn assert_ok(out: &Output) {
    assert_eq!(
        out.status.code(),
        Some(0),
        "stdout:\n{}\nstderr:\n{}",
        stdout(out),
        stderr(out)
    );
}

/// Fails the test unless `codex` starts.
fn require_codex() {
    let f = Fixture::new();
    let started = Command::new("codex")
        .env("CODEX_HOME", f.path("codex"))
        .env("BERTH_CONFIG", f.path("config/berth/config.toml"))
        .env("BERTH_RUNTIME_DIR", f.path("runtime"))
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success());
    assert!(started, "this test needs a `codex` that starts");
}

/// The `PreToolUse` groups of a hook file without berth's group.
fn without_berth(mut doc: Value, harness: &str) -> Value {
    let suffix = format!("berth hook {harness}");
    let groups = doc["hooks"]["PreToolUse"].as_array_mut().unwrap();
    groups.retain(|g| {
        !g["hooks"][0]["command"]
            .as_str()
            .unwrap_or("")
            .ends_with(&suffix)
    });
    if groups.is_empty() {
        doc["hooks"]
            .as_object_mut()
            .unwrap()
            .shift_remove("PreToolUse");
    }
    doc
}

fn berth_command(f: &Fixture, harness: &str) -> String {
    format!("{} hook {harness}", f.path("bin/berth").display())
}

#[test]
fn a_fresh_install_into_empty_directories_creates_every_file() {
    let f = Fixture::new();
    let config = f.path("source.toml");
    fs::write(&config, "slots = 2\n").unwrap();
    let out = f.run(&[
        "install",
        "--no-codex",
        "--config",
        config.to_str().unwrap(),
    ]);
    assert_ok(&out);
    let bin = f.path("bin/berth");
    assert_eq!(fs::read(&bin).unwrap(), fs::read(BERTH).unwrap());
    assert_eq!(
        fs::metadata(&bin).unwrap().permissions().mode() & 0o777,
        0o755
    );
    assert_eq!(f.read("config/berth/config.toml"), "slots = 2\n");
    let settings = f.json("claude/settings.json");
    let handler = &settings["hooks"]["PreToolUse"][0];
    assert_eq!(handler["matcher"], "Bash");
    assert_eq!(handler["hooks"][0]["command"], berth_command(&f, "claude"));
    assert_eq!(handler["hooks"][0]["timeout"], 10);
    let mode = fs::metadata(f.path("claude/settings.json"))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);
    let text = stdout(&out);
    assert!(text.contains("check   ok"), "{text}");
    assert!(
        text.contains(&format!(
            "`cargo build` becomes `{} cargo build`",
            bin.display()
        )),
        "{text}"
    );
    assert!(
        f.backups("claude").is_empty(),
        "no backup of a file that did not exist"
    );
}

// @mara verifies REQ-DRY-RUN
#[test]
fn dry_run_shows_the_plan_and_changes_nothing() {
    assert_dry_run_changes_nothing(&["--no-codex"]);
}

/// Dry-runs an install with `flags` and an uninstall, and returns the install's output.
fn assert_dry_run_changes_nothing(flags: &[&str]) -> String {
    let f = Fixture::new();
    f.write("claude/settings.json", SETTINGS);
    f.write("codex/hooks.json", HOOKS_JSON);
    let before = f.snapshot();
    let mut args = vec!["install", "--dry-run"];
    args.extend(flags);
    let out = f.run(&args);
    assert_ok(&out);
    assert_eq!(f.snapshot(), before);
    let text = stdout(&out);
    assert!(
        text.contains(&format!(
            "+            \"command\": \"{}\",",
            berth_command(&f, "claude")
        )),
        "{text}"
    );
    assert!(
        text.contains(&format!("--- {}", f.path("claude/settings.json").display())),
        "{text}"
    );
    assert!(text.contains("dry run: nothing was changed"), "{text}");

    f.run(&["install", "--no-codex"]);
    let before = f.snapshot();
    assert_ok(&f.run(&["uninstall", "--dry-run"]));
    assert_eq!(f.snapshot(), before);
    text
}

// @mara verifies REQ-HOOK-SETUP
#[test]
fn a_second_install_changes_nothing() {
    let f = Fixture::new();
    f.write("claude/settings.json", SETTINGS);
    assert_ok(&f.run(&["install", "--no-codex"]));
    let before = f.snapshot();
    let out = f.run(&["install", "--no-codex"]);
    assert_ok(&out);
    assert_eq!(f.snapshot(), before);
    let text = stdout(&out);
    assert!(text.contains("claude  keep"), "{text}");
    assert!(text.contains("binary  keep"), "{text}");
    assert!(!text.contains("wrote"), "{text}");
}

// @mara verifies REQ-HOOK-SETUP
#[test]
fn other_keys_and_hooks_survive_and_uninstall_restores_the_file_byte_for_byte() {
    let f = Fixture::new();
    let original = SETTINGS.replace(
        "\"hooks\": {},",
        r#""hooks": {
    "PreToolUse": [
      {
        "matcher": "Edit",
        "hooks": [
          {
            "type": "command",
            "command": "lint-edits"
          }
        ]
      },
      {
        "matcher": "Bash",
        "hooks": [
          {
            "type": "command",
            "command": "audit-bash",
            "timeout": 5
          }
        ]
      }
    ],
    "Stop": [
      {
        "hooks": [
          {
            "type": "command",
            "command": "notify"
          }
        ]
      }
    ]
  },"#,
    );
    f.write("claude/settings.json", &original);
    assert_ok(&f.run(&["install", "--no-codex"]));
    let installed = f.json("claude/settings.json");
    assert_eq!(
        installed["hooks"]["PreToolUse"].as_array().unwrap().len(),
        3
    );
    assert_eq!(
        installed["hooks"]["PreToolUse"][2]["hooks"][0]["command"],
        berth_command(&f, "claude")
    );
    let original_doc: Value = serde_json::from_str(&original).unwrap();
    assert_eq!(without_berth(installed, "claude"), original_doc);
    let doc = f.json("claude/settings.json");
    let keys: Vec<&str> = doc
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(
        keys,
        [
            "env",
            "hooks",
            "enableWorkflows",
            "modelSettings",
            "pluginConfigs",
            "theme"
        ]
    );
    let backups = f.backups("claude");
    assert_eq!(backups.len(), 1);
    assert_eq!(f.read(&format!("claude/{}", backups[0])), original);

    let out = f.run(&["uninstall", "--no-codex"]);
    assert_ok(&out);
    assert_eq!(f.read("claude/settings.json"), original);
    assert!(!f.path("bin/berth").exists());
    assert!(stdout(&out).contains("uninstall leaves the configuration and the caches in place"));
}

#[test]
fn a_file_in_another_form_comes_back_semantically() {
    let f = Fixture::new();
    let original = r#"{"hooks": {"PreToolUse": [{"matcher": "Bash", "hooks": [{"type": "command", "command": "audit"}]}]}, "theme": "dark"}"#;
    f.write("claude/settings.json", original);
    assert_ok(&f.run(&["install", "--no-codex"]));
    assert_ok(&f.run(&["uninstall", "--no-codex"]));
    let restored = f.json("claude/settings.json");
    assert_eq!(restored, serde_json::from_str::<Value>(original).unwrap());
    assert_ne!(
        f.read("claude/settings.json"),
        original,
        "reformatted, not byte for byte"
    );
}

#[test]
fn an_older_berth_entry_with_another_path_is_updated_not_duplicated() {
    let f = Fixture::new();
    let original = r#"{
  "hooks": {
    "PreToolUse": [
      {
        "matcher": "Bash",
        "hooks": [
          {
            "type": "command",
            "command": "audit-bash"
          },
          {
            "type": "command",
            "command": "/old/place/berth hook claude",
            "timeout": 5
          }
        ]
      }
    ]
  }
}
"#;
    f.write("claude/settings.json", original);
    let out = f.run(&["install", "--no-codex"]);
    assert_ok(&out);
    assert_eq!(
        f.read("claude/settings.json"),
        original.replace("/old/place/berth hook claude", &berth_command(&f, "claude"))
    );
    assert!(stdout(&out).contains("-            \"command\": \"/old/place/berth hook claude\","));
    assert_ok(&f.run(&["uninstall", "--no-codex"]));
    let left = f.json("claude/settings.json");
    let handlers = left["hooks"]["PreToolUse"][0]["hooks"].as_array().unwrap();
    assert_eq!(handlers.len(), 1);
    assert_eq!(handlers[0]["command"], "audit-bash");
}

/// This machine's Codex `config.toml`, shortened: stale trust entries of hooks that no longer
/// exist, among other tables and comments.
fn stale_codex_config(f: &Fixture) -> String {
    let h = f.hooks_file();
    format!(
        r#"service_tier = "fast"
model = "gpt-6.1-sol"
model_reasoning_effort = "medium"
[tui]
screen_reader_detection_done = true

[hooks.state]

[hooks.state."{h}:pre_tool_use:0:0"]
trusted_hash = "sha256:e87180aa7a845a4e8671c742154d02f3336ff1693cd84353786950676a35b646"

[hooks.state."{h}:permission_request:0:0"]
trusted_hash = "sha256:59a36501523d6a8b85cc02c3a736ad805de653ce908e10b602125d648115300c"

[hooks.state."{h}:stop:0:0"]
trusted_hash = "sha256:8fa5975ee559d019faf357e2e7880255e6b26a108505ece97171c4988eef96e9"

[projects."/home/me/src/mara"]
trust_level = "trusted"

# Disk-backed temp dir for agent work; /tmp is RAM-backed with a per-user quota.
[shell_environment_policy]
set = {{ TMPDIR = "/home/me/.tmp/codex" }}
"#
    )
}

fn trusted_hash_line(text: &str, key: &str) -> Option<String> {
    let header = format!("[hooks.state.\"{key}\"]");
    let mut lines = text.lines().skip_while(|l| *l != header);
    lines.next()?;
    lines.next().map(str::to_string)
}

/// Skip with a filter on `needs_codex`; see AGENTS.md.
mod needs_codex {
    use super::*;

    // @mara verifies REQ-DRY-RUN
    #[test]
    fn dry_run_shows_the_codex_trust_and_changes_nothing() {
        require_codex();
        let text = assert_dry_run_changes_nothing(&[]);
        assert!(text.contains("+trusted_hash = \"sha256:"), "{text}");
    }

    #[test]
    fn codex_replaces_a_stale_trust_entry_and_uninstall_removes_it() {
        require_codex();
        let f = Fixture::new();
        let config = stale_codex_config(&f);
        f.write("codex/hooks.json", HOOKS_JSON);
        f.write("codex/config.toml", &config);
        let out = f.run(&["install", "--no-claude"]);
        assert_ok(&out);
        let key = format!("{}:pre_tool_use:0:0", f.hooks_file());
        assert!(
            stdout(&out).contains(&format!(
                "codex   trusted  {key} (Codex: trustStatus trusted)"
            )),
            "{}",
            stdout(&out)
        );
        let hooks = f.json("codex/hooks.json");
        assert_eq!(
            hooks["hooks"]["PreToolUse"][0]["hooks"][0]["command"],
            berth_command(&f, "codex")
        );
        let installed = f.read("codex/config.toml");
        let line = trusted_hash_line(&installed, &key).unwrap();
        assert!(
            line.starts_with("trusted_hash = \"sha256:") && !line.contains("e87180aa"),
            "{line}"
        );
        let old_line = trusted_hash_line(&config, &key).unwrap();
        assert_eq!(
            installed,
            config.replace(&old_line, &line),
            "only the stale hash changed"
        );
        assert!(stdout(&out).contains("check   ok       berth hook codex"));

        let again = f.run(&["install", "--no-claude"]);
        assert_ok(&again);
        assert_eq!(f.read("codex/config.toml"), installed);
        assert!(stdout(&again).contains("codex   keep"));

        assert_ok(&f.run(&["uninstall", "--no-claude"]));
        assert_eq!(f.read("codex/hooks.json"), HOOKS_JSON, "byte for byte");
        let stale = format!("[hooks.state.\"{key}\"]\n{old_line}\n\n");
        assert_eq!(f.read("codex/config.toml"), config.replace(&stale, ""));
    }

    #[test]
    fn codex_appends_trust_and_uninstall_restores_config_byte_for_byte() {
        require_codex();
        let f = Fixture::new();
        let hooks = r#"{
  "hooks": {
    "PreToolUse": [
      {
        "matcher": "Edit",
        "hooks": [
          {
            "type": "command",
            "command": "lint-edits"
          }
        ]
      }
    ]
  }
}
"#;
        let config = format!(
            "model = \"m\"\n\n[hooks.state.\"{}:pre_tool_use:0:0\"]\ntrusted_hash = \"sha256:user\"\n",
            f.hooks_file()
        );
        f.write("codex/hooks.json", hooks);
        f.write("codex/config.toml", &config);
        let out = f.run(&["install", "--no-claude"]);
        assert_ok(&out);
        let key = format!("{}:pre_tool_use:1:0", f.hooks_file());
        let installed = f.read("codex/config.toml");
        let line = trusted_hash_line(&installed, &key).unwrap();
        assert_eq!(
            installed,
            format!("{config}\n[hooks.state.\"{key}\"]\n{line}\n")
        );
        assert_eq!(f.backups("codex").len(), 2);

        assert_ok(&f.run(&["uninstall", "--no-claude"]));
        assert_eq!(f.read("codex/hooks.json"), hooks);
        assert_eq!(f.read("codex/config.toml"), config);
    }

    #[test]
    fn codex_trust_as_the_only_hooks_entry_comes_and_goes_byte_for_byte() {
        require_codex();
        let f = Fixture::new();
        let config = "model = \"gpt-6.1-sol\"\nmodel_reasoning_effort = \"low\"\n";
        f.write("codex/hooks.json", HOOKS_JSON);
        f.write("codex/config.toml", config);
        assert_ok(&f.run(&["install", "--no-claude"]));
        assert!(
            f.read("codex/config.toml")
                .starts_with(&format!("{config}\n[hooks.state."))
        );
        assert_ok(&f.run(&["uninstall", "--no-claude"]));
        assert_eq!(f.read("codex/config.toml"), config);
        assert_eq!(f.read("codex/hooks.json"), HOOKS_JSON);
    }

    // @mara verifies REQ-HOOK-SETUP
    #[test]
    fn codex_uninstall_moves_the_trust_of_hooks_added_after_berth() {
        require_codex();
        let f = Fixture::new();
        f.write("codex/hooks.json", HOOKS_JSON);
        f.write("codex/config.toml", "model = \"m\"\n");
        assert_ok(&f.run(&["install", "--no-claude"]));
        // The user adds a hook after berth's and trusts it.
        let mut hooks = f.json("codex/hooks.json");
        hooks["hooks"]["PreToolUse"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!(
        {"matcher": "Bash", "hooks": [{"type": "command", "command": "audit"}]}));
        f.write(
            "codex/hooks.json",
            &serde_json::to_string_pretty(&hooks).unwrap(),
        );
        let h = f.hooks_file();
        let mut config = f.read("codex/config.toml");
        config.push_str(&format!(
            "\n[hooks.state.\"{h}:pre_tool_use:1:0\"]\ntrusted_hash = \"sha256:audit\"\n"
        ));
        f.write("codex/config.toml", &config);

        assert_ok(&f.run(&["uninstall", "--no-claude"]));
        let left = f.json("codex/hooks.json");
        assert_eq!(
            left["hooks"]["PreToolUse"][0]["hooks"][0]["command"],
            "audit"
        );
        assert_eq!(
            f.read("codex/config.toml"),
            format!(
                "model = \"m\"\n\n[hooks.state.\"{h}:pre_tool_use:0:0\"]\ntrusted_hash = \"sha256:audit\"\n"
            )
        );
    }

    #[test]
    fn doctor_validates_codex_trust_in_a_scratch_home() {
        require_codex();
        let f = Fixture::new();
        assert_ok(&f.run(&["install", "--no-claude"]));
        let before = f.snapshot();
        let out = f.run(&["doctor", "--no-claude"]);
        assert!(stdout(&out).contains("codex   ok"), "{}", stderr(&out));
        assert_eq!(f.snapshot(), before);
        let config = f.read("codex/config.toml");
        let alias = f.path("codex-link");
        std::os::unix::fs::symlink(f.path("codex"), &alias).unwrap();
        let out = f.run(&[
            "doctor",
            "--no-claude",
            "--codex-home",
            alias.to_str().unwrap(),
        ]);
        assert!(stdout(&out).contains("codex   ok"), "{}", stderr(&out));
        f.write("codex/config.toml", &format!("{config}\nenabled = false\n"));
        let out = f.run(&["doctor", "--no-claude"]);
        assert!(
            stderr(&out).contains("Codex hook is disabled"),
            "{}",
            stderr(&out)
        );
        f.write("codex/config.toml", "");
        let out = f.run(&["doctor", "--no-claude"]);
        assert_eq!(out.status.code(), Some(1));
        assert!(
            stderr(&out).contains("stale Codex trust"),
            "{}",
            stderr(&out)
        );
    }
}

#[test]
fn without_codex_the_codex_step_is_skipped_and_the_install_is_incomplete() {
    let f = Fixture::new();
    f.write("claude/settings.json", SETTINGS);
    f.write("codex/hooks.json", HOOKS_JSON);
    let out = f
        .command(&["install"])
        .env("PATH", f.path("bin"))
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    let err = stderr(&out);
    assert!(
        err.contains("berth: codex: codex is not installed (not found on PATH)"),
        "{err}"
    );
    assert!(err.contains("the installation is incomplete"), "{err}");
    assert_eq!(f.read("codex/hooks.json"), HOOKS_JSON);
    assert!(!f.path("codex/config.toml").exists());
    assert_eq!(
        f.json("claude/settings.json")["hooks"]["PreToolUse"][0]["hooks"][0]["command"],
        berth_command(&f, "claude")
    );
}

#[test]
fn uninstall_works_on_partial_and_empty_installations() {
    let f = Fixture::new();
    let nothing = f.run(&["uninstall"]);
    assert_ok(&nothing);
    let text = stdout(&nothing);
    assert!(text.contains("claude  absent"), "{text}");
    assert!(text.contains("binary  absent"), "{text}");

    f.write("claude/settings.json", SETTINGS);
    f.write("codex/hooks.json", HOOKS_JSON);
    assert_ok(&f.run(&["install", "--no-codex"]));
    fs::remove_file(f.path("bin/berth")).unwrap();
    let out = f.run(&["uninstall"]);
    assert_ok(&out);
    assert_eq!(f.read("claude/settings.json"), SETTINGS);
    assert_eq!(f.read("codex/hooks.json"), HOOKS_JSON);
    assert!(stdout(&out).contains("codex   keep"), "{}", stdout(&out));
}

#[test]
fn another_program_called_berth_is_never_replaced_or_removed() {
    let f = Fixture::new();
    f.write("bin/berth", "#!/bin/sh\necho other\n");
    f.write("claude/settings.json", SETTINGS);
    let out = f.run(&["install", "--no-codex"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(
        stderr(&out).contains("exists and is not berth"),
        "{}",
        stderr(&out)
    );
    assert_eq!(f.read("bin/berth"), "#!/bin/sh\necho other\n");
    assert_eq!(
        f.read("claude/settings.json"),
        SETTINGS,
        "no hook naming a foreign berth"
    );
    assert_ok(&f.run(&["uninstall", "--no-codex"]));
    assert_eq!(f.read("bin/berth"), "#!/bin/sh\necho other\n");
}

#[test]
fn an_existing_configuration_is_kept_and_an_invalid_one_is_not_installed() {
    let f = Fixture::new();
    let bad = f.path("bad.toml");
    fs::write(&bad, "slots = \"many\"\n").unwrap();
    let out = f.run(&[
        "install",
        "--no-claude",
        "--no-codex",
        "--config",
        bad.to_str().unwrap(),
    ]);
    assert_eq!(out.status.code(), Some(1));
    assert!(
        stderr(&out).contains("is not a valid berth configuration"),
        "{}",
        stderr(&out)
    );
    assert!(!f.path("config/berth/config.toml").exists());

    f.write("config/berth/config.toml", "slots = 3\n");
    let good = f.path("good.toml");
    fs::write(&good, "slots = 9\n").unwrap();
    let out = f.run(&[
        "install",
        "--no-claude",
        "--no-codex",
        "--config",
        good.to_str().unwrap(),
    ]);
    assert_ok(&out);
    assert_eq!(f.read("config/berth/config.toml"), "slots = 3\n");
    assert!(stdout(&out).contains("exists; install never overwrites it; --config is not copied"));
    assert_ok(&f.run(&["uninstall", "--no-claude", "--no-codex"]));
    assert_eq!(f.read("config/berth/config.toml"), "slots = 3\n");
}

#[test]
fn an_invalid_settings_file_is_left_alone() {
    let f = Fixture::new();
    f.write("claude/settings.json", "{\"hooks\": ");
    let out = f.run(&["install", "--no-codex"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(stderr(&out).contains("not valid JSON"), "{}", stderr(&out));
    assert_eq!(f.read("claude/settings.json"), "{\"hooks\": ");
    // The binary stays while a hook may still name it.
    let out = f.run(&["uninstall", "--no-codex"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(
        stderr(&out).contains("kept, because a hook may still name it"),
        "{}",
        stderr(&out)
    );
    assert!(f.path("bin/berth").exists());
}

// @mara verifies REQ-HOOK-SETUP
/// An agent saves its settings after the plan was made and before it is applied, as it can while
/// setup waits at a prompt. Setup starts `codex` in between, so a stand-in for it does the save.
#[test]
fn settings_saved_after_the_plan_are_left_alone_and_the_next_run_keeps_them() {
    const SAVED: &str = "{\n  \"permissions\": {\n    \"allow\": [\"Bash(ls:*)\"]\n  }\n}\n";
    let installed = |f: &Fixture| {
        let settings = f.json("claude/settings.json");
        settings["hooks"]["PreToolUse"][0]["hooks"][0]["command"]
            .as_str()
            .is_some_and(|command| command.ends_with(" hook claude"))
    };
    for planned_from in [Some(SETTINGS), None] {
        for saves in [true, false] {
            let f = Fixture::new();
            if let Some(text) = planned_from {
                f.write("claude/settings.json", text);
            }
            f.write("saved.json", SAVED);
            let save = "cp \"$SAVED\" \"$CLAUDE_CONFIG_DIR/settings.json\"\n";
            f.write(
                "path/codex",
                &format!("#!/bin/sh\n{}exit 1\n", if saves { save } else { "" }),
            );
            fs::set_permissions(f.path("path/codex"), fs::Permissions::from_mode(0o755)).unwrap();
            let path = format!(
                "{}:{}",
                f.path("path").display(),
                std::env::var("PATH").unwrap()
            );
            let out = f
                .command(&["install", "--no-antigravity"])
                .env("PATH", path)
                .env("SAVED", f.path("saved.json"))
                .output()
                .unwrap();
            if saves {
                assert_eq!(f.read("claude/settings.json"), SAVED);
            } else {
                assert!(installed(&f), "{}", f.read("claude/settings.json"));
            }
            // Incomplete in any case, because the stand-in is no app server.
            let err = stderr(&out);
            assert_eq!(out.status.code(), Some(1), "{err}");
            assert_eq!(
                err.contains("changed since the plan was made"),
                saves,
                "{err}"
            );
            if !saves {
                continue;
            }
            assert_eq!(f.backups("claude"), Vec::<String>::new());

            assert_ok(&f.run(&["install", "--no-codex", "--no-antigravity"]));
            let settings = f.json("claude/settings.json");
            assert_eq!(settings["permissions"]["allow"][0], "Bash(ls:*)");
            assert!(installed(&f), "{settings}");
        }
    }
}

#[test]
fn a_settings_file_that_is_a_symlink_is_changed_where_it_points() {
    let f = Fixture::new();
    f.write("dotfiles/settings.json", SETTINGS);
    std::os::unix::fs::symlink(
        f.path("dotfiles/settings.json"),
        f.path("claude/settings.json"),
    )
    .unwrap();
    assert_ok(&f.run(&["install", "--no-codex"]));
    assert!(
        fs::symlink_metadata(f.path("claude/settings.json"))
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert!(
        f.read("dotfiles/settings.json")
            .contains("berth hook claude")
    );
    assert_ok(&f.run(&["uninstall", "--no-codex"]));
    assert_eq!(f.read("dotfiles/settings.json"), SETTINGS);
}

#[test]
fn the_defaults_lie_under_home() {
    let f = Fixture::new();
    let home = f.path("home");
    fs::create_dir_all(&home).unwrap();
    let run = |args: &[&str]| {
        Command::new(BERTH)
            .args(args)
            .env("HOME", &home)
            .env_remove("XDG_CONFIG_HOME")
            .env_remove("CLAUDE_CONFIG_DIR")
            .env_remove("CODEX_HOME")
            .env_remove("GEMINI_HOME")
            .env_remove("T3CODE_HOME")
            .env("BERTH_CONFIG", f.path("config/berth/config.toml"))
            .env("BERTH_RUNTIME_DIR", f.path("runtime"))
            .output()
            .unwrap()
    };
    fs::create_dir_all(home.join(".gemini")).unwrap();
    let profile = home.join(".t3/userdata/providers/antigravity/0abc");
    fs::create_dir_all(profile.join("config")).unwrap();
    let out = run(&["install", "--no-codex", "--agy-profiles=symlink"]);
    assert_ok(&out);
    assert!(home.join(".local/bin/berth").is_file());
    for dir in [home.join(".gemini"), profile.clone()] {
        let hooks: Value =
            serde_json::from_str(&fs::read_to_string(dir.join("config/hooks.json")).unwrap())
                .unwrap();
        assert_eq!(
            hooks["berth"]["SessionStart"][0]["command"],
            format!(
                "{} hook antigravity",
                home.join(".local/bin/berth").display()
            )
        );
    }
    let settings: Value =
        serde_json::from_str(&fs::read_to_string(home.join(".claude/settings.json")).unwrap())
            .unwrap();
    let expected = format!("{} hook claude", home.join(".local/bin/berth").display());
    assert_eq!(
        settings["hooks"]["PreToolUse"][0]["hooks"][0]["command"],
        expected
    );
    assert!(stdout(&out).contains(&format!(
        "{} (no file",
        home.join(".config/berth/config.toml").display()
    )));
    assert_ok(&run(&["uninstall", "--no-codex"]));
    assert!(!home.join(".local/bin/berth").exists());
    assert_eq!(
        fs::read_to_string(home.join(".claude/settings.json")).unwrap(),
        "{\n  \"hooks\": {}\n}\n"
    );
    assert_eq!(
        fs::read_to_string(profile.join("config/hooks.json")).unwrap(),
        "{}\n"
    );
}

// @mara verifies REQ-SETUP-MENU
// @mara verifies REQ-DRY-RUN
#[test]
fn suggested_config_previews_then_saves_once_without_input() {
    let f = Fixture::new();
    let config = "config/berth/config.toml";
    let before = f.snapshot();
    let dry = f.run(&["install", "--no-codex", "--suggested-config", "--dry-run"]);
    assert_ok(&dry);
    assert!(stdout(&dry).contains("suggested hardware settings"));
    assert!(stdout(&dry).contains("+slots = "));
    assert_eq!(f.snapshot(), before);

    assert_ok(&f.run(&["install", "--no-codex", "--suggested-config"]));
    let settings = f.read(config).parse::<toml::Table>().unwrap();
    assert!(settings["slots"].as_integer().unwrap() > 0);
    f.write(config, "slots = 1\n# custom\n");
    let before = f.snapshot();
    let sync = f.run(&["sync", "--no-codex", "--suggested-config"]);
    assert_ok(&sync);
    assert!(stdout(&sync).contains("--suggested-config is not written"));
    assert_eq!(f.snapshot(), before);
}

// @mara verifies REQ-CLI-OUTPUT
#[test]
fn usage_errors_exit_2_and_change_nothing() {
    let f = Fixture::new();
    let before = f.snapshot();
    for args in [
        vec!["install", "--bogus"],
        vec!["install", "--json"],
        vec!["install", "--suggested-config", "--config", "some.toml"],
        vec!["install", "--agy-profiles=bogus"],
        vec!["doctor", "--dry-run"],
        vec!["--exclusive"],
        vec!["explain"],
        vec!["status", "extra"],
        vec!["sync", "--agy-profiles=invalid"],
        vec!["uninstall", "--agy-profiles=symlink"],
        vec!["doctor", "--config", "x"],
        vec!["uninstall", "--config", "x"],
        vec!["install", "--bin-dir="],
        vec!["install", "--no-antigravity=1"],
        vec!["uninstall", "--t3-dir"],
    ] {
        // Should the parser ever accept these, the defaults still point into the fixture.
        let out = Command::new(BERTH)
            .args(&args)
            .env("HOME", f.path("home"))
            .env("XDG_CONFIG_HOME", f.path("config"))
            .env("CLAUDE_CONFIG_DIR", f.path("claude"))
            .env("CODEX_HOME", f.path("codex"))
            .env("GEMINI_HOME", f.path("gemini"))
            .env("T3CODE_HOME", f.path("t3"))
            .env("BERTH_CONFIG", f.path("config/berth/config.toml"))
            .env("BERTH_RUNTIME_DIR", f.path("runtime"))
            .env("PATH", f.path("bin"))
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2), "{args:?}");
        let error = stderr(&out);
        assert!(error.starts_with("berth: "), "{args:?}");
        let example = match args[0] {
            "--exclusive" => "berth --exclusive cargo bench".into(),
            "explain" => "berth explain cargo test".into(),
            "status" => "berth status --json".into(),
            "doctor" => "berth doctor --plain".into(),
            name => format!("berth {name} --dry-run"),
        };
        assert!(error.contains(&format!("\n  {example}")), "{error}");
        assert!(error.contains("--help for options."), "{error}");
        assert!(
            !error.contains("Paths and agents") && !error.contains("Examples"),
            "{error}"
        );
        if args.contains(&"--suggested-config") {
            assert!(error.contains("choose one of --config or --suggested-config"));
        }
    }
    assert_eq!(f.snapshot(), before);
}

fn agy_hooks(f: &Fixture, dir: &str) -> Value {
    f.json(&format!("{dir}/config/hooks.json"))
}

/// berth's named hook as `install` writes it.
fn berth_agy_entry(f: &Fixture) -> Value {
    let command = berth_command(f, "antigravity");
    serde_json::json!({
        "PreToolUse": [{"matcher": "run_command",
                        "hooks": [{"type": "command", "command": command, "timeout": 10}]}],
        "SessionStart": [{"type": "command", "command": command, "timeout": 10}],
    })
}

#[test]
fn antigravity_hooks_go_into_the_gemini_dir_and_every_t3_profile() {
    let f = Fixture::new();
    fs::create_dir_all(f.path("gemini")).unwrap();
    let a = f.profile("aa11");
    let b = f.profile("bb22");
    // A profile folder without `config` is not one that agy has used.
    fs::create_dir_all(f.path("t3/userdata/providers/antigravity/cc33/antigravity-acp")).unwrap();
    let out = f.run(&[
        "install",
        "--no-claude",
        "--no-codex",
        "--agy-profiles=separate",
    ]);
    assert_ok(&out);
    let text = stdout(&out);
    for dir in ["gemini", a.as_str(), b.as_str()] {
        assert_eq!(
            agy_hooks(&f, dir),
            serde_json::json!({"berth": berth_agy_entry(&f)})
        );
        let mode = fs::metadata(f.path(&format!("{dir}/config/hooks.json")))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600, "{dir}");
        assert!(
            text.contains(&format!(
                "antigravity create   {}",
                f.path(&format!("{dir}/config/hooks.json")).display()
            )),
            "{text}"
        );
    }
    assert!(
        !f.path("t3/userdata/providers/antigravity/cc33/config")
            .exists()
    );
    assert!(
        text.contains(&format!("(creates {})", f.path("gemini/config").display())),
        "{text}"
    );
    assert!(
        text.contains(&format!(
            "check   ok       berth hook antigravity: `cargo build` becomes `{} cargo build` \
             (decision ask); SessionStart injects the explanation",
            f.path("bin/berth").display()
        )),
        "{text}"
    );

    let before = f.snapshot();
    let again = f.run(&[
        "install",
        "--no-claude",
        "--no-codex",
        "--agy-profiles=separate",
    ]);
    assert_ok(&again);
    assert_eq!(f.snapshot(), before);
    assert!(
        stdout(&again).contains("antigravity keep"),
        "{}",
        stdout(&again)
    );

    let out = f.run(&["uninstall", "--no-claude", "--no-codex"]);
    assert_ok(&out);
    for dir in ["gemini", a.as_str(), b.as_str()] {
        assert_eq!(f.read(&format!("{dir}/config/hooks.json")), "{}\n", "{dir}");
    }
    assert!(!f.path("bin/berth").exists());
}

// @mara verifies REQ-HOOK-SETUP
#[test]
fn antigravity_keeps_other_named_hooks_and_comes_back_byte_for_byte() {
    let f = Fixture::new();
    let profile = f.profile("aa11");
    let original = r#"{
  "lint-checker": {
    "PostToolUse": [
      {
        "matcher": "run_command",
        "hooks": [
          {
            "type": "command",
            "command": "./scripts/lint.sh",
            "timeout": 10
          }
        ]
      }
    ]
  },
  "safety-gate": {
    "enabled": false,
    "PreToolUse": [
      {
        "matcher": "run_command",
        "hooks": [
          {
            "command": "./scripts/safety-check.sh"
          }
        ]
      }
    ]
  }
}
"#;
    let file = format!("{profile}/config/hooks.json");
    f.write(&file, original);
    let before = f.snapshot();
    let dry = f.run(&[
        "install",
        "--dry-run",
        "--no-claude",
        "--no-codex",
        "--agy-profiles=separate",
    ]);
    assert_ok(&dry);
    assert_eq!(f.snapshot(), before);
    let text = stdout(&dry);
    assert!(text.contains("+  \"berth\": {"), "{text}");
    assert!(
        text.contains("+        \"matcher\": \"run_command\","),
        "{text}"
    );

    assert_ok(&f.run(&[
        "install",
        "--no-claude",
        "--no-codex",
        "--agy-profiles=separate",
    ]));
    let installed = f.json(&file);
    let keys: Vec<&str> = installed
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(keys, ["lint-checker", "safety-gate", "berth"]);
    assert_eq!(installed["berth"], berth_agy_entry(&f));
    let backups = f.backups(&format!("{profile}/config"));
    assert_eq!(backups.len(), 1);
    assert_eq!(
        f.read(&format!("{profile}/config/{}", backups[0])),
        original
    );

    assert_ok(&f.run(&["uninstall", "--no-claude", "--no-codex"]));
    assert_eq!(f.read(&file), original);
}

#[test]
fn an_older_antigravity_entry_gets_the_new_path() {
    let f = Fixture::new();
    fs::create_dir_all(f.path("gemini")).unwrap();
    let mut old = berth_agy_entry(&f);
    old["PreToolUse"][0]["hooks"][0]["command"] = "/old/berth hook antigravity".into();
    old["SessionStart"][0]["command"] = "/old/berth hook antigravity".into();
    f.write(
        "gemini/config/hooks.json",
        &serde_json::to_string_pretty(&serde_json::json!({"berth": old})).unwrap(),
    );
    let out = f.run(&["install", "--no-claude", "--no-codex"]);
    assert_ok(&out);
    assert_eq!(
        agy_hooks(&f, "gemini"),
        serde_json::json!({"berth": berth_agy_entry(&f)})
    );
    assert!(
        stdout(&out).contains("-        \"command\": \"/old/berth hook antigravity\","),
        "{}",
        stdout(&out)
    );
}

#[test]
fn a_berth_hook_of_someone_else_is_left_alone_and_reported() {
    let f = Fixture::new();
    let foreign = "{\n  \"berth\": {\n    \"Stop\": [\n      {\n        \"command\": \"notify-berth-crew\"\n      }\n    ]\n  }\n}\n";
    f.write("gemini/config/hooks.json", foreign);
    let profile = f.profile("aa11");
    let out = f.run(&[
        "install",
        "--no-claude",
        "--no-codex",
        "--agy-profiles=separate",
    ]);
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    let err = stderr(&out);
    assert!(
        err.contains(&format!(
            "berth: antigravity: {}: a hook named `berth` that does not run `berth hook \
             antigravity` is already there; rename or remove it; left unchanged",
            f.path("gemini/config/hooks.json").display()
        )),
        "{err}"
    );
    assert_eq!(f.read("gemini/config/hooks.json"), foreign);
    assert_eq!(
        agy_hooks(&f, &profile),
        serde_json::json!({"berth": berth_agy_entry(&f)}),
        "the other target is installed"
    );
    let out = f.run(&["uninstall", "--no-claude", "--no-codex"]);
    assert_ok(&out);
    assert_eq!(f.read("gemini/config/hooks.json"), foreign);
    assert_eq!(f.read(&format!("{profile}/config/hooks.json")), "{}\n");
}

#[test]
fn without_a_gemini_dir_or_profiles_antigravity_is_skipped_without_error() {
    let f = Fixture::new();
    let out = f.run(&["install", "--no-claude", "--no-codex"]);
    assert_ok(&out);
    let text = stdout(&out);
    assert!(
        text.contains(&format!(
            "antigravity skip     {} (no such directory)",
            f.path("gemini").display()
        )),
        "{text}"
    );
    assert!(
        text.contains(&format!(
            "antigravity none     {} (no T3 Code profile)",
            f.path("t3/userdata/providers/antigravity").display()
        )),
        "{text}"
    );
    assert!(!f.path("gemini").exists());
    assert!(!text.contains("berth hook antigravity"), "{text}");
    let out = f.run(&["uninstall", "--no-claude", "--no-codex"]);
    assert_ok(&out);
    assert!(!f.path("gemini").exists());

    let out = f.run(&["install", "--no-claude", "--no-codex", "--no-antigravity"]);
    assert_ok(&out);
    assert!(stdout(&out).contains("antigravity skip     --no-antigravity"));
}

#[test]
fn a_gemini_dir_that_is_a_t3_profile_is_one_file() {
    let f = Fixture::new();
    let profile = f.profile("aa11");
    std::os::unix::fs::symlink(f.path(&profile), f.path("linked")).unwrap();
    for gemini in [profile.as_str(), "linked"] {
        let gemini_dir = f.path(gemini);
        let out = f.run(&[
            "install",
            "--dry-run",
            "--no-claude",
            "--no-codex",
            "--gemini-dir",
            gemini_dir.to_str().unwrap(),
        ]);
        assert_ok(&out);
        let text = stdout(&out);
        assert_eq!(text.matches("antigravity create").count(), 1, "{text}");
    }
}

#[test]
fn an_antigravity_hooks_file_that_is_a_symlink_is_changed_where_it_points() {
    let f = Fixture::new();
    let profile = f.profile("aa11");
    f.write("dotfiles/hooks.json", "{}\n");
    std::os::unix::fs::symlink(
        f.path("dotfiles/hooks.json"),
        f.path(&format!("{profile}/config/hooks.json")),
    )
    .unwrap();
    assert_ok(&f.run(&[
        "install",
        "--no-claude",
        "--no-codex",
        "--agy-profiles=separate",
    ]));
    assert!(
        fs::symlink_metadata(f.path(&format!("{profile}/config/hooks.json")))
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert_eq!(
        f.json("dotfiles/hooks.json"),
        serde_json::json!({"berth": berth_agy_entry(&f)})
    );
    assert_ok(&f.run(&["uninstall", "--no-claude", "--no-codex"]));
    assert_eq!(f.read("dotfiles/hooks.json"), "{}\n");
}

// @mara verifies REQ-DRY-RUN
#[test]
fn sync_links_new_profiles_and_uninstall_keeps_the_shared_file() {
    let f = Fixture::new();
    let main = "gemini/config/hooks.json";
    let original = "{\n  \"other\": {}\n}\n";
    f.write(main, original);
    assert_ok(&f.run(&["install", "--no-codex"]));
    let profile = f.profile("new");
    let file = f.path(&format!("{profile}/config/hooks.json"));
    let before = f.snapshot();
    let dry = f.run(&["sync", "--no-codex", "--dry-run"]);
    assert_ok(&dry);
    assert!(stdout(&dry).contains("pending"));
    assert!(stdout(&dry).contains("recommended"));
    assert_eq!(f.snapshot(), before);
    let unattended = f.run(&["sync", "--no-codex"]);
    assert_eq!(unattended.status.code(), Some(1));
    assert!(stderr(&unattended).contains("--agy-profiles"));
    assert_eq!(f.snapshot(), before);
    assert_ok(&f.run(&["sync", "--no-codex", "--agy-profiles=skip"]));
    assert!(!file.exists());
    let dry = f.run(&["sync", "--no-codex", "--dry-run", "--agy-profiles=symlink"]);
    assert_ok(&dry);
    assert!(stdout(&dry).contains("symlink"));
    assert_eq!(f.snapshot(), before);
    assert_ok(&f.run(&["sync", "--no-codex", "--agy-profiles", "symlink"]));
    assert_eq!(fs::read_link(&file).unwrap(), f.path(main));
    assert_eq!(agy_hooks(&f, &profile)["berth"], berth_agy_entry(&f));
    let installed = f.snapshot();
    assert_ok(&f.run(&["sync", "--no-codex"]));
    assert_eq!(f.snapshot(), installed);
    assert_ok(&f.run(&["uninstall", "--no-codex"]));
    assert_eq!(fs::read_link(&file).unwrap(), f.path(main));
    assert_eq!(f.read(main), original);
}

// @mara verifies REQ-SETUP-MENU
// @mara verifies REQ-DRY-RUN
// @mara verifies REQ-HOOK-SETUP
#[test]
fn auto_links_missing_and_broken_profiles_and_updates_existing_files() {
    let f = Fixture::new();
    let missing = f.path(&format!("{}/config/hooks.json", f.profile("missing")));
    let broken = f.path(&format!("{}/config/hooks.json", f.profile("broken")));
    let separate = format!("{}/config/hooks.json", f.profile("separate"));
    f.write(&separate, r#"{"other":{"enabled":true}}"#);
    std::os::unix::fs::symlink("gone.json", &broken).unwrap();
    let before = f.snapshot();
    let dry = f.run(&["sync", "--no-codex", "--agy-profiles=auto", "--dry-run"]);
    assert_ok(&dry);
    for path in [&missing, &broken, &f.path(&separate)] {
        assert!(stdout(&dry).contains(path.to_str().unwrap()));
    }
    assert_eq!(f.snapshot(), before);
    assert_eq!(fs::read_link(&broken).unwrap(), Path::new("gone.json"));

    let args = ["sync", "--no-codex", "--agy-profiles=auto"];
    assert_ok(&f.run(&args));
    let installed = f.snapshot();
    let check_profiles = || {
        for link in [&missing, &broken] {
            assert_eq!(
                fs::read_link(link).unwrap(),
                f.path("gemini/config/hooks.json")
            );
            assert!(link.is_file());
        }
        assert!(!f.path(&separate).is_symlink());
        assert_eq!(f.json(&separate)["other"]["enabled"], true);
        assert_eq!(f.json(&separate)["berth"], berth_agy_entry(&f));
    };
    check_profiles();
    assert_ok(&f.run(&args));
    check_profiles();
    assert_eq!(f.snapshot(), installed);
}

#[test]
fn symlink_policy_does_not_replace_an_existing_file_or_a_valid_symlink() {
    let f = Fixture::new();
    let a = format!("{}/config/hooks.json", f.profile("a"));
    let b = format!("{}/config/hooks.json", f.profile("b"));
    f.write(&a, "{\"existing\":{}}\n");
    f.write("other.json", "{}\n");
    std::os::unix::fs::symlink(f.path("other.json"), f.path(&b)).unwrap();
    let out = f.run(&["sync", "--no-codex", "--agy-profiles=symlink"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(stderr(&out).contains("cannot be replaced by --agy-profiles=symlink; pass --agy-profiles=separate or --agy-profiles=auto"));
    assert_eq!(f.read(&a), "{\"existing\":{}}\n");
    assert_eq!(f.read(&b), "{}\n");
    assert_eq!(fs::read_link(f.path(&b)).unwrap(), f.path("other.json"));
    let out = f.run(&["sync", "--no-codex"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(stderr(&out).contains("already exists"));
    assert!(stderr(&out).contains("other.json"));
    assert_ok(&f.run(&["sync", "--no-codex", "--agy-profiles=separate"]));
    assert_ok(&f.run(&["sync", "--no-codex"]));
    assert_eq!(f.json(&a)["berth"], berth_agy_entry(&f));
    assert_eq!(f.json(&b)["berth"], berth_agy_entry(&f));
}

#[test]
fn dangling_link_requires_a_repair_decision() {
    let f = Fixture::new();
    let file = f.path(&format!("{}/config/hooks.json", f.profile("new")));
    std::os::unix::fs::symlink("missing.json", &file).unwrap();
    let out = f.run(&["install", "--no-codex"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(stderr(&out).contains("broken link"));
    assert_eq!(fs::read_link(&file).unwrap(), Path::new("missing.json"));
    let out = f.run(&["sync", "--no-codex", "--agy-profiles=separate"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(stderr(&out).contains("cannot be replaced by --agy-profiles=separate; pass --agy-profiles=symlink or --agy-profiles=auto"));
    assert_eq!(fs::read_link(&file).unwrap(), Path::new("missing.json"));
    assert_ok(&f.run(&["sync", "--no-codex", "--agy-profiles=symlink"]));
    assert_eq!(
        fs::read_link(&file).unwrap(),
        f.path("gemini/config/hooks.json")
    );
    assert!(file.is_file());
}

#[test]
fn doctor_reports_problems_without_writing_to_the_installation() {
    let f = Fixture::new();
    f.write("config/berth/config.toml", "slots = \"many\"\n");
    f.write("bin/berth", "old executable");
    fs::set_permissions(f.path("bin/berth"), fs::Permissions::from_mode(0o755)).unwrap();
    f.write("claude/settings.json", SETTINGS);
    f.profile("new");
    let before = f.snapshot();
    let out = f
        .command(&["doctor", "--no-codex"])
        .env("BERTH_RUNTIME_DIR", f.path("bin/berth"))
        .env("PATH", f.path("empty"))
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    for label in [
        "config",
        "binary",
        "runtime",
        "PATH",
        "claude",
        "antigravity",
        "systemd",
    ] {
        assert!(
            stderr(&out).contains(&format!("berth: {label}:")),
            "{}",
            stderr(&out)
        );
    }
    assert_eq!(f.snapshot(), before);
}

#[test]
fn doctor_rejects_an_unusable_queue() {
    let f = Fixture::new();
    f.write(
        "config/berth/config.toml",
        "slots = 0\n[env]\nCARGO_BUILD_JOBS = '0'\n",
    );
    let out = f.run(&["doctor", "--no-codex"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(stderr(&out).contains("slots must be at least 1"));
    f.write(
        "config/berth/config.toml",
        "[env]\nCARGO_BUILD_JOBS = '0'\n",
    );
    let out = f.run(&["doctor", "--no-codex"]);
    assert!(stderr(&out).contains("CARGO_BUILD_JOBS cannot be zero"));
}

#[test]
fn doctor_checks_the_active_checkout_and_never_uses_its_rules_as_machine_settings() {
    let f = Fixture::new();
    f.write("project/.git/HEAD", "ref: refs/heads/main\n");
    f.write("project/.berth.toml", "slots = 88\n");
    f.write("config/berth/config.toml", "skip = [\"cargo build\"]\n");
    let run = |cmd: &str| {
        f.command(&[cmd, "--no-codex"])
            .current_dir(f.path("project"))
            .env("PATH", format!("{}:/usr/bin", f.path("bin").display()))
            .output()
            .unwrap()
    };
    assert_ok(&run("install"));
    let before = f.snapshot();
    let out = run("doctor");
    assert_eq!(out.status.code(), Some(1));
    assert!(stderr(&out).contains("berth: rules:"), "{}", stderr(&out));
    assert_eq!(f.snapshot(), before);
    f.write("project/.berth.toml", "shared = [\"cargo test\"]\n");
    let out = run("doctor");
    for label in ["rules", "binary", "runtime", "PATH", "claude"] {
        assert!(
            stdout(&out).contains(&format!("{label:<7} ok")),
            "{}",
            stdout(&out)
        );
    }
    if !stderr(&out).contains("berth: systemd:") {
        assert_ok(&out);
    }
}

/// Drive the real terminal after each prompt appears. Keep the slave open to check
/// that the caller gets its own echo, signal and line settings back.
fn terminal(command: &mut Command, keys: &[(&str, &[u8])], expected: i32) -> String {
    drive_terminal(command, keys, expected, None)
}

fn drive_terminal(
    command: &mut Command,
    keys: &[(&str, &[u8])],
    expected: i32,
    signal_at_last_prompt: Option<i32>,
) -> String {
    use std::io::{Read, Write};
    use std::os::fd::FromRawFd;
    use std::ptr::null_mut;
    use std::time::{Duration, Instant};

    let (mut master, mut slave) = (-1, -1);
    // SAFETY: openpty writes two distinct file descriptors on success. Each is owned once.
    let (mut input, tty) = unsafe {
        assert_eq!(
            libc::openpty(&mut master, &mut slave, null_mut(), null_mut(), null_mut()),
            0
        );
        (fs::File::from_raw_fd(master), fs::File::from_raw_fd(slave))
    };
    let flags = || {
        let mut mode = std::mem::MaybeUninit::uninit();
        // SAFETY: tty stays open, and tcgetattr initializes mode on success.
        unsafe {
            assert_eq!(libc::tcgetattr(slave, mode.as_mut_ptr()), 0);
            mode.assume_init().c_lflag
        }
    };
    let original = flags();
    let mut child = command
        .stdin(tty.try_clone().unwrap())
        .stdout(tty.try_clone().unwrap())
        .stderr(tty.try_clone().unwrap())
        .spawn()
        .unwrap();
    let mut log = Vec::new();
    let mut actions = keys.iter().peekable();
    let mut start = 0;
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if Instant::now() > deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("terminal timed out: {}", String::from_utf8_lossy(&log));
        }
        let mut fd = libc::pollfd {
            fd: master,
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: fd holds one open master descriptor.
        if unsafe { libc::poll(&mut fd, 1, 25) } > 0 {
            let mut buf = [0; 4096];
            let n = input.read(&mut buf).unwrap();
            log.extend_from_slice(&buf[..n]);
            if let Some((prompt, reply)) = actions.peek()
                && String::from_utf8_lossy(&log[start..]).contains(prompt)
            {
                if let Some(signal) = signal_at_last_prompt.filter(|_| reply.is_empty()) {
                    // SAFETY: this is our unreaped child, waiting for input on the PTY.
                    assert_eq!(unsafe { libc::kill(child.id() as i32, signal) }, 0);
                } else {
                    input.write_all(reply).unwrap();
                }
                start = log.len();
                actions.next();
            }
        } else if child.try_wait().unwrap().is_some() {
            break;
        }
    }
    let status = child.wait().unwrap();
    let log = String::from_utf8(log).unwrap();
    assert_eq!(flags(), original, "{log}");
    assert_eq!(status.code(), Some(expected), "{log}");
    assert!(actions.next().is_none(), "{log}");
    log
}

// @mara verifies REQ-SETUP-MENU
#[test]
fn interactive_setup_accepts_sizing_and_offers_a_decision_per_profile() {
    let f = Fixture::new();
    let shared = format!("{}/config/hooks.json", f.profile("a"));
    let separate = format!("{}/config/hooks.json", f.profile("b"));
    let updated = format!("{}/config/hooks.json", f.profile("c"));
    let skipped = format!("{}/config/hooks.json", f.profile("d"));
    let broken = f.path(&format!("{}/config/hooks.json", f.profile("e")));
    let repaired = f.path(&format!("{}/config/hooks.json", f.profile("f")));
    for link in [&broken, &repaired] {
        std::os::unix::fs::symlink("missing.json", link).unwrap();
    }
    f.write(&updated, "{\"existing\":{}}\n");
    f.write(&skipped, "{\"existing\":{}}\n");

    let mut install = f.command(&["install", "--no-codex"]);
    install
        .env("TERM", "xterm")
        .env("NO_COLOR", "1")
        .env("HOME", &f.root);
    let log = terminal(
        &mut install,
        &[
            ("❯ Yes, save settings", b"\r"),
            ("❯ Link to main hooks", b"\r"),
            ("❯ Link to main hooks", b"\x1b[B"),
            ("❯ Create separate file", b"\r"),
            ("❯ Skip", b"\x1b[A"),
            ("❯ Update hooks", b"\r"),
            ("❯ Skip", b"\r"),
            ("❯ Skip", b"\r"),
            ("❯ Skip", b"\x1b[B"),
            ("❯ Repair link", b"\r"),
        ],
        0,
    );
    assert!(!log.contains("\x1b[0m"), "{log}");
    assert!(log.contains("both ways"), "{log}");
    let sizing = f
        .read("config/berth/config.toml")
        .parse::<toml::Table>()
        .unwrap();
    assert!(sizing["slots"].as_integer().unwrap() >= 1);
    assert_eq!(
        fs::read_link(f.path(&shared)).unwrap(),
        f.path("gemini/config/hooks.json")
    );
    assert!(!f.path(&separate).is_symlink());
    assert_eq!(f.json(&separate)["berth"], berth_agy_entry(&f));
    assert_eq!(f.json(&updated)["berth"], berth_agy_entry(&f));
    assert_eq!(f.json(&updated)["existing"], serde_json::json!({}));
    assert_eq!(f.read(&skipped), "{\"existing\":{}}\n");
    assert_eq!(fs::read_link(broken).unwrap(), Path::new("missing.json"));
    assert_eq!(
        fs::read_link(repaired).unwrap(),
        f.path("gemini/config/hooks.json")
    );
}

// @mara verifies REQ-SETUP-MENU
#[test]
fn cancelling_a_later_choice_discards_the_whole_plan() {
    let f = Fixture::new();
    f.profile("new");
    let before = f.snapshot();
    for (key, signal) in [
        (b"\x1b".as_slice(), None),
        (b"\x1b\r", None),
        (b"\x03", None),
        (b"", Some(libc::SIGTERM)),
        (b"", Some(libc::SIGINT)),
    ] {
        let mut sync = f.command(&["sync", "--no-codex"]);
        sync.env("TERM", "xterm")
            .env_remove("NO_COLOR")
            .env("HOME", &f.root);
        let log = drive_terminal(
            &mut sync,
            &[
                ("❯ Yes, save settings", b"\r"),
                ("❯ Link to main hooks", key),
            ],
            130,
            signal,
        );
        assert!(log.contains("cancelled"), "{log}");
        assert_eq!(f.snapshot(), before);
    }
}

// @mara verifies REQ-DRY-RUN
// @mara verifies REQ-SETUP-MENU
#[test]
fn previews_and_plain_setup_never_ask_for_input_on_a_terminal() {
    let f = Fixture::new();
    f.profile("new");
    let before = f.snapshot();
    let mut dry = f.command(&["sync", "--dry-run", "--no-codex"]);
    dry.env("TERM", "xterm").env("HOME", &f.root);
    let log = terminal(&mut dry, &[], 0);
    assert!(log.contains("pending") && log.contains("@@"), "{log}");
    assert_eq!(f.snapshot(), before);
    let mut plain = f.command(&["sync", "--plain", "--no-codex", "--agy-profiles=skip"]);
    plain.env("TERM", "xterm").env("HOME", &f.root);
    let log = terminal(&mut plain, &[], 0);
    assert!(!log.contains('\x1b'), "{log}");
    assert!(!f.path("config/berth/config.toml").exists());
    assert!(f.path("bin/berth").exists());
}

// @mara verifies REQ-CLI-OUTPUT
#[test]
fn terminal_output_uses_the_palette_only_for_human_reports() {
    let f = Fixture::new();
    for args in [
        &["--help"][..],
        &["status", "--help"],
        &["explain", "--help"],
        &["doctor", "--help"],
        &["install", "--help"],
        &["sync", "--help"],
        &["uninstall", "--help"],
        &["status"],
        &["explain", "cargo", "bench"],
        &["doctor", "--no-codex"],
    ] {
        let run = |no_color, term: &str, format: Option<&str>| {
            let mut cmd = Command::new(BERTH);
            cmd.arg(args[0])
                .args(format)
                .args(&args[1..])
                .env_clear()
                .env("TERM", term)
                .env("HOME", &f.root)
                .env("BERTH_CONFIG", f.path("config/berth/config.toml"))
                .env("BERTH_RUNTIME_DIR", f.path("runtime"))
                .env("CLAUDE_CONFIG_DIR", f.path("claude"))
                .env("CODEX_HOME", f.path("codex"))
                .env("GEMINI_HOME", f.path("gemini"))
                .env("T3CODE_HOME", f.path("t3"));
            if no_color {
                cmd.env("NO_COLOR", "1");
            }
            terminal(
                &mut cmd,
                &[],
                if args == ["doctor", "--no-codex"] {
                    1
                } else {
                    0
                },
            )
        };
        let mut colored = run(false, "xterm", None);
        assert!(colored.contains("\x1b[0m"), "{colored}");
        for code in [0, 1, 2, 31, 32, 33, 34] {
            colored = colored.replace(&format!("\x1b[{code}m"), "");
        }
        assert!(!colored.contains('\x1b'), "{colored}");
        assert_eq!(colored, run(true, "xterm", None));
        let plain = run(false, "xterm", Some("--plain"));
        assert!(!plain.contains('\x1b'), "{plain}");
        assert_eq!(plain, run(false, "dumb", None));
        if args.contains(&"--help") {
            let examples = plain.split_once("Examples").unwrap().1;
            assert!(
                examples.contains("  berth ") && !examples.contains("$ "),
                "{plain}"
            );
            if args[0] == "--help" {
                assert!(!plain.contains("--agy-profiles"));
                continue;
            }
            assert!(examples.contains(&format!("  berth {}", args[0])));
            let setup = matches!(args[0], "install" | "sync");
            let report = matches!(args[0], "doctor" | "status" | "explain");
            assert_eq!(plain.contains("--json"), report, "{plain}");
            assert_eq!(plain.contains("--dry-run"), !report, "{plain}");
            for flag in ["--config FILE", "--suggested-config", "--agy-profiles"] {
                assert_eq!(plain.contains(flag), setup, "{plain}");
            }
        } else {
            let json = run(false, "xterm", Some("--json"));
            assert!(serde_json::from_str::<Value>(&json).unwrap().is_object());
        }
    }
}

#[test]
fn sync_restores_a_stale_or_non_executable_binary_and_preserves_config() {
    use std::io::Write;
    let f = Fixture::new();
    let bin = f.path("bin/berth");
    let config = "shared = [\"pnpm test\"]\n";
    f.write("config/berth/config.toml", config);
    assert_ok(&f.run(&["install", "--no-codex"]));
    fs::OpenOptions::new()
        .append(true)
        .open(&bin)
        .unwrap()
        .write_all(b"old version")
        .unwrap();
    let out = f.run(&["doctor", "--no-codex"]);
    assert!(stderr(&out).contains("different from the running binary"));
    assert_ok(&f.run(&["sync", "--no-codex"]));
    assert_eq!(fs::read(&bin).unwrap(), fs::read(BERTH).unwrap());
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o600)).unwrap();
    assert_ok(&f.run(&["sync", "--no-codex"]));
    assert_ne!(fs::metadata(&bin).unwrap().permissions().mode() & 0o100, 0);
    assert_eq!(f.read("config/berth/config.toml"), config);
}

// @mara verifies REQ-HOOK-SETUP
/// Linux refuses to write to an executable that is running ("Text file busy"), so setup has to
/// put the new binary beside the old one and rename it.
#[test]
fn sync_replaces_a_binary_that_is_running_a_command() {
    use std::io::{BufRead, BufReader, Write};
    use std::process::Stdio;
    let f = Fixture::new();
    let bin = f.path("bin/berth");
    f.write("config/berth/config.toml", "[cache]\nsccache = false\n");
    assert_ok(&f.run(&["install", "--no-codex"]));
    // A child does the write: while this process has the binary open for writing, a test in
    // another thread may fork, and the binary cannot start until that fork has closed it.
    let stale = Command::new("sh")
        .args(["-c", "printf 'old version' >> \"$1\"", "sh"])
        .arg(&bin)
        .status()
        .unwrap();
    assert!(stale.success());
    assert_ne!(fs::read(&bin).unwrap(), fs::read(BERTH).unwrap());

    // The command runs until its stdin ends, which also happens when this test fails.
    let mut command = Command::new(&bin);
    for (key, _) in std::env::vars_os() {
        if key.to_string_lossy().starts_with("BERTH_") {
            command.env_remove(key);
        }
    }
    let mut child = command
        .args(["sh", "-c", "echo started; read -r _; exit 7"])
        .env("BERTH_CONFIG", f.path("config/berth/config.toml"))
        .env("BERTH_RUNTIME_DIR", f.path("runtime"))
        // Without a user bus it needs no scope, and so no slice to clean up.
        .env("XDG_RUNTIME_DIR", f.path("nowhere"))
        .env(
            "DBUS_SESSION_BUS_ADDRESS",
            format!("unix:path={}", f.path("nowhere/bus").display()),
        )
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut started = String::new();
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut started)
        .unwrap();
    assert_eq!(started, "started\n");

    let synced = f.run(&["sync", "--no-codex"]);
    let ended_early = child.try_wait().unwrap();
    let _ = child.stdin.take().unwrap().write_all(b"\n");
    let status = child.wait().unwrap();

    assert_ok(&synced);
    assert_eq!(ended_early, None, "sync ended the running command");
    assert_eq!(status.code(), Some(7));
    assert!(
        fs::read(&bin).unwrap() == fs::read(BERTH).unwrap(),
        "sync left the old binary"
    );
}

#[test]
fn setup_reports_broken_links_before_applying_the_plan() {
    for name in [
        "bin/berth",
        "claude/settings.json",
        "config/berth/config.toml",
        "codex/hooks.json",
    ] {
        let f = Fixture::new();
        let file = f.path(name);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink("missing", &file).unwrap();
        let mut args = vec!["sync", "--dry-run"];
        if !name.starts_with("codex/") {
            args.push("--no-codex");
        }
        let out = f.run(&args);
        assert_eq!(out.status.code(), Some(1));
        assert!(stderr(&out).contains("broken symlink"), "{}", stderr(&out));
        assert!(file.is_symlink());
    }
}

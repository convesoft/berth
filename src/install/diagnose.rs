//! Check the files without changing them. Codex computes its hook hash in a fresh home so
//! its app server never writes logs or state to the user's profile during diagnosis.
use super::*;
use serde::Serialize;
use std::ffi::CString;
use std::os::unix::ffi::OsStrExt;
use std::time::Duration;

#[derive(Serialize)]
struct Check {
    name: &'static str,
    #[serde(flatten)]
    status: Status,
    detail: String,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(tag = "status", rename_all = "lowercase")]
enum Status {
    Ok,
    Defaults,
    None,
    Skip,
    Warning,
    Error { advice: &'static str },
}

impl Status {
    fn label(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Defaults => "defaults",
            Self::None => "none",
            Self::Skip => "skip",
            Self::Warning => "warning",
            Self::Error { .. } => "error",
        }
    }
}

#[derive(Default)]
struct Report {
    checks: Vec<Check>,
}

impl Report {
    fn record(&mut self, name: &'static str, status: Status, detail: impl std::fmt::Display) {
        self.checks.push(Check {
            name,
            status,
            detail: detail.to_string(),
        });
    }

    fn problem(&mut self, name: &'static str, detail: String, advice: &'static str) {
        self.record(name, Status::Error { advice }, detail);
    }

    fn finish(self, format: Format) -> ExitCode {
        let errors = self
            .checks
            .iter()
            .filter(|c| matches!(c.status, Status::Error { .. }))
            .count();
        let ok = errors == 0;
        match format {
            Format::Json => out!("{}", json!({"ok": ok, "checks": self.checks})),
            Format::Plain => {
                for check in self.checks {
                    match check.status {
                        Status::Error { .. } => err!("berth: {}: {}", check.name, check.detail),
                        Status::Warning => err!("berth: warning: {}", check.detail),
                        status => out!("{:<7} {:<8} {}", check.name, status.label(), check.detail),
                    }
                }
                if ok {
                    out!("berth is ready");
                } else {
                    err!("berth: problems found (see the messages above)");
                }
            }
            Format::Terminal => self.terminal(errors),
        }
        if ok {
            ExitCode::SUCCESS
        } else {
            ExitCode::from(INCOMPLETE)
        }
    }

    fn terminal(&self, errors: usize) {
        let color = std::io::stderr().is_terminal();
        let mark = |tone, text: &str| {
            if color {
                style(tone, text)
            } else {
                text.to_owned()
            }
        };
        if errors != 0 {
            let noun = if errors == 1 { "problem" } else { "problems" };
            err!("berth: {}", mark(Tone::Bad, &format!("✗ {errors} {noun}")));
        }
        for check in &self.checks {
            if let Status::Error { advice } = check.status {
                err!(
                    "berth: {}  {}",
                    mark(Tone::Bold, display_name(check.name)),
                    clean(brief(&check.detail))
                );
                err!("         {}", mark(Tone::Accent, advice));
            }
        }
        for check in &self.checks {
            if check.status == Status::Warning {
                err!(
                    "berth: {}  {}",
                    mark(Tone::Warn, "! warning"),
                    clean(brief(&check.detail))
                );
            }
        }
        if errors == 0 {
            out!("{}", style(Tone::Good, "✓ Berth is ready"));
        } else {
            out!("");
        }
        for check in &self.checks {
            let mark = match check.status {
                Status::Error { .. } | Status::Warning => continue,
                Status::Ok => style(Tone::Good, "✓"),
                _ => style(Tone::Dim, "·"),
            };
            let name = display_name(check.name);
            let detail = style(Tone::Dim, brief(&check.detail));
            if check.status == Status::Ok {
                out!("  {mark}  {name:<11}  {detail}");
            } else {
                out!("  {mark}  {name:<11}  {}  {detail}", check.status.label());
            }
        }
    }
}

// @mara implements REQ-CLI-OUTPUT
pub fn doctor(args: &[String]) -> ExitCode {
    let o = match options(args, Action::Doctor) {
        Ok(o) => o,
        Err(code) => return code,
    };
    let mut run = Report::default();
    let bin = o.bin_dir.join("berth");
    let file = if args
        .iter()
        .any(|a| a.split('=').next() == Some("--config-dir"))
    {
        o.config_file.clone()
    } else {
        config::path().unwrap_or_else(|| o.config_file.clone())
    };
    check_config(&file, &mut run);
    match check_binary(&bin) {
        Ok(()) => run.record(
            "binary",
            Status::Ok,
            format!("{} {}", bin.display(), env!("CARGO_PKG_VERSION")),
        ),
        Err(e) => run.problem(
            "binary",
            format!("{}: {e}", bin.display()),
            "Preview the binary update with berth sync --dry-run.",
        ),
    }
    match check_path(&bin) {
        Ok(warning) => {
            if let Some(message) = warning {
                run.record("PATH", Status::Warning, message);
            }
            run.record("PATH", Status::Ok, bin.display());
        }
        Err(e) => run.problem("PATH", e, "Add the directory containing berth to PATH."),
    }
    match runtime() {
        Ok(dir) => run.record("runtime", Status::Ok, dir.display()),
        Err(e) => run.problem(
            "runtime",
            e,
            "Set BERTH_RUNTIME_DIR to a writable directory.",
        ),
    }
    match crate::launch::busctl::call("GetUnit", "s", &["-.slice"], Duration::from_secs(3)) {
        Ok(()) => run.record("systemd", Status::Ok, "user manager reachable"),
        Err(e) => run.problem("systemd", e, "Check busctl and your systemd user session."),
    }
    if o.claude {
        check_file(
            "claude",
            &o.claude_dir.join("settings.json"),
            &bin,
            &o,
            &mut run,
        );
    }
    if o.codex {
        check_file(
            "codex",
            &o.codex_home.join("hooks.json"),
            &bin,
            &o,
            &mut run,
        );
    }
    if o.antigravity {
        for file in antigravity_targets(&o, true, |verb, detail| {
            let status = match verb {
                "none" => Status::None,
                "skip" => Status::Skip,
                _ => Status::Error {
                    advice: "Check access to the T3 Code profiles directory.",
                },
            };
            run.record("antigravity", status, detail);
        }) {
            check_file("antigravity", &file, &bin, &o, &mut run);
        }
    }
    run.finish(o.format)
}

fn check_config(path: &Path, run: &mut Report) {
    let cfg = read_text(path).and_then(|text| {
        toml::from_str::<config::Config>(&text.unwrap_or_default())
            .map_err(|e| e.message().to_string())
    });
    let cfg = match cfg {
        Ok(cfg) => cfg,
        Err(e) => {
            run.problem(
                "config",
                format!("{}: {e}", path.display()),
                "Check the machine configuration file.",
            );
            return;
        }
    };
    run.record(
        "config",
        if path.exists() {
            Status::Ok
        } else {
            Status::Defaults
        },
        path.display(),
    );
    for warning in crate::sizing::warnings(&cfg) {
        run.record("config", Status::Warning, warning);
    }
    if let Ok(cwd) = std::env::current_dir()
        && let (_, Some(root)) = crate::project::locate(&cfg, &cwd)
    {
        let path = root.join(".berth.toml");
        match config::CheckoutRules::load(&path) {
            Ok(_) if path.exists() => run.record("rules", Status::Ok, path.display()),
            Ok(_) => run.record("rules", Status::None, path.display()),
            Err(e) => run.problem(
                "rules",
                format!("{}: {e}", path.display()),
                "Check the shared, exclusive, skip and no_cache lists in .berth.toml.",
            ),
        }
    }
}

fn check_binary(bin: &Path) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let installed = fs::metadata(bin).map_err(|e| e.to_string())?;
    if !installed.is_file() || installed.permissions().mode() & 0o111 == 0 {
        return Err("not an executable file".into());
    }
    if !same_file(&exe.to_string_lossy(), bin)
        && fs::read(exe).map_err(|e| e.to_string())? != fs::read(bin).map_err(|e| e.to_string())?
    {
        return Err("different from the running binary, check the installed version before running berth sync".into());
    }
    Ok(())
}

fn runtime() -> Result<PathBuf, String> {
    let path = config::runtime_dir().ok_or("set XDG_RUNTIME_DIR or BERTH_RUNTIME_DIR")?;
    // Check access to the nearest existing parent on first use. Creating even a probe file
    // would defeat a read-only diagnosis.
    let path = std::path::absolute(path).map_err(|e| e.to_string())?;
    let dir = path
        .ancestors()
        .find(|p| p.exists() || p.is_symlink())
        .ok_or("missing runtime directory")?;
    if !dir.is_dir() {
        return Err(format!("{} is not a directory", dir.display()));
    }
    let name = CString::new(dir.as_os_str().as_bytes()).map_err(|e| e.to_string())?;
    // SAFETY: name is a live NUL-terminated string.
    if unsafe { libc::access(name.as_ptr(), libc::W_OK | libc::X_OK) } != 0 {
        return Err(format!(
            "{}: {}",
            dir.display(),
            std::io::Error::last_os_error()
        ));
    }
    Ok(path)
}

fn check_file(harness: &'static str, file: &Path, bin: &Path, o: &Options, run: &mut Report) {
    // Plain text keeps the original inline instruction. Other formats show advice separately.
    let issue = |reason: &str, instruction: &str| {
        if o.format == Format::Plain {
            format!("{reason}, {instruction}")
        } else {
            reason.to_owned()
        }
    };
    let mut advice = "Check the hook file and its permissions.";
    let mut check = || -> Result<(), String> {
        let Some(text) = read_text(file)? else {
            advice = "Preview hook changes with berth sync --dry-run.";
            return Err(issue("missing", "run berth sync"));
        };
        let command = hook_command(bin, harness);
        let doc = serde_json::from_str::<Value>(&text).map_err(|e| e.to_string())?;
        let agy = harness == "antigravity";
        let section = if agy { &doc["berth"] } else { &doc["hooks"] };
        if section["enabled"] == false || doc["disableAllHooks"] == true {
            advice = "Enable hooks in the agent settings.";
            return Err("hooks are disabled".into());
        }
        let has = |handlers: &Value| {
            handlers.as_array().is_some_and(|handlers| {
                handlers.iter().any(|h| {
                    h["command"] == command && h["type"] == "command" && h["enabled"] != false
                })
            })
        };
        let matcher = if agy { "run_command" } else { "Bash" };
        if !section["PreToolUse"].as_array().is_some_and(|groups| {
            groups
                .iter()
                .any(|g| g["matcher"] == matcher && has(&g["hooks"]))
        }) || (agy && !has(&section["SessionStart"]))
        {
            advice = "Preview hook changes with berth sync --dry-run.";
            return Err(issue(
                "missing or stale hook",
                "check with berth sync --dry-run",
            ));
        }
        if harness == "codex" {
            advice = "Check that Codex can read its hooks and settings.";
            let trust = planned_trust(o, &Scratch::new()?, text.as_bytes(), &command)?;
            let config = read_text(&o.codex_home.join("config.toml"))?.unwrap_or_default();
            let config =
                toml::from_str::<toml::Table>(&config).map_err(|e| e.message().to_string())?;
            let states = config
                .get("hooks")
                .and_then(|v| v.get("state"))
                .and_then(toml::Value::as_table);
            for (key, hash) in trust {
                // Codex may record a canonical path even when CODEX_HOME is a symlink.
                let state = states.and_then(|table| {
                    table.get(&key).or_else(|| {
                        let suffix = key.strip_prefix(file.to_str()?)?;
                        table.iter().find_map(|(name, value)| {
                            name.strip_suffix(suffix)
                                .filter(|path| same_file(path, file))
                                .map(|_| value)
                        })
                    })
                });
                if state
                    .and_then(|v| v.get("enabled"))
                    .and_then(toml::Value::as_bool)
                    == Some(false)
                {
                    advice = "Enable the Berth hook in the Codex settings.";
                    return Err("Codex hook is disabled".into());
                }
                let found = state
                    .and_then(|v| v.get("trusted_hash"))
                    .and_then(toml::Value::as_str);
                if found != Some(&hash) {
                    advice = "Preview changes to Codex trust with berth sync --dry-run.";
                    return Err(issue("missing or stale Codex trust", "run berth sync"));
                }
            }
        }
        Ok(())
    };
    match check() {
        Ok(()) => run.record(harness, Status::Ok, file.display()),
        Err(e) => run.problem(harness, format!("{}: {e}", file.display()), advice),
    }
}

//! Check the files without changing them. Codex computes its hook hash in a fresh home so
//! its app server never writes logs or state to the user's profile during diagnosis.
use super::*;
use std::ffi::CString;
use std::os::unix::ffi::OsStrExt;
use std::time::Duration;

pub fn doctor(args: &[String]) -> ExitCode {
    let o = match options(args, false) {
        Ok(o) => o,
        Err(code) => return code,
    };
    let mut run = Run::default();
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
        Ok(()) => say(
            "binary",
            "ok",
            format!("{} {}", bin.display(), env!("CARGO_PKG_VERSION")),
        ),
        Err(e) => run.problem("binary", format!("{}: {e}", bin.display())),
    }
    match check_path(&bin) {
        Ok(()) => say("PATH", "ok", bin.display()),
        Err(e) => run.problem("PATH", e),
    }
    match runtime() {
        Ok(dir) => say("runtime", "ok", dir.display()),
        Err(e) => run.problem("runtime", e),
    }
    match crate::launch::busctl::call("GetUnit", "s", &["-.slice"], Duration::from_secs(3)) {
        Ok(()) => say("systemd", "ok", "user manager reachable"),
        Err(e) => run.problem("systemd", e),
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
        for file in antigravity_targets(&o, true, &mut run) {
            check_file("antigravity", &file, &bin, &o, &mut run);
        }
    }
    run.finish("berth is ready", "problems found")
}

fn check_config(path: &Path, run: &mut Run) {
    let cfg = read_text(path).and_then(|text| {
        toml::from_str::<config::Config>(&text.unwrap_or_default())
            .map_err(|e| e.message().to_string())
    });
    let cfg = match cfg {
        Ok(cfg) => cfg,
        Err(e) => {
            run.problem("config", format!("{}: {e}", path.display()));
            return;
        }
    };
    say(
        "config",
        if path.exists() { "ok" } else { "defaults" },
        path.display(),
    );
    for warning in crate::sizing::warnings(&cfg) {
        err!("berth: warning: {warning}");
    }
    if let Ok(cwd) = std::env::current_dir()
        && let (_, Some(root)) = crate::project::locate(&cfg, &cwd)
    {
        let path = root.join(".berth.toml");
        match config::CheckoutRules::load(&path) {
            Ok(_) if path.exists() => say("rules", "ok", path.display()),
            Ok(_) => say("rules", "none", path.display()),
            Err(e) => run.problem("rules", format!("{}: {e}", path.display())),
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

fn check_file(harness: &str, file: &Path, bin: &Path, o: &Options, run: &mut Run) {
    let check = || -> Result<(), String> {
        let text = read_text(file)?.ok_or("missing, run berth sync")?;
        let command = hook_command(bin, harness);
        let doc = serde_json::from_str::<Value>(&text).map_err(|e| e.to_string())?;
        let agy = harness == "antigravity";
        let section = if agy { &doc["berth"] } else { &doc["hooks"] };
        if section["enabled"] == false || doc["disableAllHooks"] == true {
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
            return Err("missing or stale hook, check with berth sync --dry-run".into());
        }
        if harness == "codex" {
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
                    return Err("Codex hook is disabled".into());
                }
                let found = state
                    .and_then(|v| v.get("trusted_hash"))
                    .and_then(toml::Value::as_str);
                if found != Some(&hash) {
                    return Err("missing or stale Codex trust, run berth sync".into());
                }
            }
        }
        Ok(())
    };
    match check() {
        Ok(()) => say(harness, "ok", file.display()),
        Err(e) => run.problem(harness, format!("{}: {e}", file.display())),
    }
}

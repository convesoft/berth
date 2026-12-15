//! Exercise diagnosis in a disposable home with no agents, binary or systemd bus.
use serde_json::Value;
use std::fs;
use std::process::Command;

// @mara verifies REQ-CLI-OUTPUT
#[test]
fn doctor_reports_each_finding_in_plain_text_and_json() {
    let home = std::env::temp_dir().join(format!("berth-doctor-{}", std::process::id()));
    fs::create_dir(&home).unwrap();
    let config = home.join("config.toml");
    fs::write(&config, "[env]\nCARGO_BUILD_JOBS = '0'\n").unwrap();
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_berth"))
            .arg("doctor")
            .args(args)
            .current_dir(&home)
            .env_clear()
            .env("HOME", &home)
            .env("PATH", home.join("bin"))
            .env("BERTH_CONFIG", &config)
            .env("BERTH_RUNTIME_DIR", home.join("runtime"))
            .env("CLAUDE_CONFIG_DIR", home.join("claude"))
            .env("CODEX_HOME", home.join("codex"))
            .env("GEMINI_HOME", home.join("gemini"))
            .env("T3CODE_HOME", home.join("t3"))
            .output()
            .unwrap()
    };
    let pipe = run(&[]);
    let plain = run(&["--plain"]);
    let json = run(&["--json"]);
    let dry = run(&["--dry-run"]);
    let conflict = run(&["--plain", "--json"]);
    let files: Vec<_> = fs::read_dir(&home)
        .unwrap()
        .map(|f| f.unwrap().path())
        .collect();
    fs::remove_dir_all(&home).unwrap();

    assert_eq!(files, [config]);
    assert_eq!(dry.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&dry.stderr).contains("--dry-run is not used with doctor"));
    assert_eq!(conflict.status.code(), Some(2));
    assert_eq!(pipe.status.code(), Some(1));
    assert_eq!(pipe, plain);
    assert!(!pipe.stdout.contains(&0x1b));
    assert!(!pipe.stderr.contains(&0x1b));
    assert_eq!(json.status, plain.status);
    assert!(json.stderr.is_empty(), "{json:?}");
    let report: Value = serde_json::from_slice(&json.stdout).unwrap();
    assert_eq!(report["ok"], false);
    let checks = report["checks"].as_array().unwrap();
    assert!(
        checks
            .iter()
            .any(|c| c["name"] == "config" && c["status"] == "warning")
    );
    assert!(
        checks
            .iter()
            .any(|c| c["name"] == "runtime" && c["status"] == "ok")
    );
    assert!(
        checks
            .iter()
            .any(|c| c["name"] == "antigravity" && c["status"] == "skip")
    );
    assert!(checks.iter().any(|c| {
        c["name"] == "claude"
            && c["status"] == "error"
            && c["advice"]
                .as_str()
                .unwrap()
                .contains("berth sync --dry-run")
    }));
    let stdout = String::from_utf8(plain.stdout).unwrap();
    let stderr = String::from_utf8(plain.stderr).unwrap();
    for check in checks {
        if check["status"] == "error" {
            let name = check["name"].as_str().unwrap();
            let detail = check["detail"].as_str().unwrap();
            let advice = check["advice"].as_str().unwrap();
            assert!(
                stderr.contains(&format!(
                    "berth: {name}: {detail}\nberth: advice: {advice}\n"
                )),
                "{stderr}"
            );
        }
        let stream = match check["status"].as_str().unwrap() {
            "warning" | "error" => &stderr,
            _ => &stdout,
        };
        assert!(
            stream.contains(check["detail"].as_str().unwrap()),
            "{check}"
        );
    }
}

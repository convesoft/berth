//! Arguments that are not UTF-8 must not stop the command from running.

use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::process::Command;

fn berth() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_berth"));
    let dir = std::env::temp_dir().join(format!("berth-args-{}", std::process::id()));
    command
        .env("BERTH_RUNTIME_DIR", dir.join("rt"))
        .env("BERTH_CONFIG", dir.join("config.toml"))
        .env_remove("BERTH_BYPASS")
        .env_remove("BERTH_SLOT");
    command
}

#[test]
fn a_command_with_a_non_utf8_argument_runs_directly() {
    let odd = OsStr::from_bytes(b"caf\xe9");
    let out = berth().args(["printf", "%s"]).arg(odd).output().unwrap();
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(out.stdout, b"caf\xe9");
    let err = String::from_utf8_lossy(&out.stderr);
    assert_eq!(err.lines().count(), 1, "{err}");
    assert!(
        err.starts_with("berth: an argument is not valid UTF-8"),
        "{err}"
    );
}

#[test]
fn a_measurement_with_a_non_utf8_argument_does_not_run() {
    let odd = OsStr::from_bytes(b"caf\xe9");
    let out = berth()
        .args(["-x", "printf", "%s"])
        .arg(odd)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(75));
    assert!(out.stdout.is_empty());
}

#[test]
fn non_utf8_subcommand_arguments_never_start_an_external_program() {
    for name in ["doctor", "sync", "explain"] {
        let out = berth()
            .arg(name)
            .arg(OsStr::from_bytes(b"\xff"))
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2));
        assert!(out.stdout.is_empty());
        assert!(out.stderr.starts_with(b"berth: expected UTF-8"));
    }
}

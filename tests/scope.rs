//! Systemd scopes and project slices of top-level commands, against the real user manager.
//! Every test has a parent slice of its own (`berthtest<pid><tag>`), which it stops and whose
//! runtime drop-ins it reverts when it ends.

use std::fs;
use std::io::Write;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

struct Sandbox {
    dir: PathBuf,
    slice: String,
}

impl Sandbox {
    fn new(tag: &str) -> Sandbox {
        let slice = format!("berthtest{}{tag}", std::process::id());
        let dir = std::env::temp_dir().join(format!("berth-scope-{}-{tag}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let dir = fs::canonicalize(&dir).unwrap();
        let sandbox = Sandbox { dir, slice };
        sandbox.config("");
        sandbox
    }

    fn config(&self, toml: &str) {
        let text = format!("slice = \"{}\"\n{toml}", self.slice);
        fs::write(self.dir.join("config.toml"), text).unwrap();
    }

    /// A git repository (no commit needed) or a plain directory under the sandbox.
    fn dir(&self, name: &str, repository: bool) -> PathBuf {
        let path = self.dir.join(name);
        fs::create_dir_all(&path).unwrap();
        if repository {
            let out = Command::new("git")
                .args(["-c", "init.defaultBranch=main", "init", "-q"])
                .arg(&path)
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .output()
                .unwrap();
            assert!(out.status.success());
        }
        path
    }

    fn berth(&self, cwd: &Path, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_berth"));
        // An outer berth (an agent running these tests through the hook) must not make the
        // berth under test think it is nested.
        for (key, _) in std::env::vars_os() {
            if key.to_string_lossy().starts_with("BERTH_") {
                command.env_remove(key);
            }
        }
        command
            .args(args)
            .current_dir(cwd)
            .env("BERTH_CONFIG", self.dir.join("config.toml"))
            .env("BERTH_RUNTIME_DIR", self.dir.join("run"));
        command
    }

    /// Runs `berth sh -c <script>` in `cwd`; returns the output and berth's pid.
    fn sh(&self, cwd: &Path, script: &str) -> (Output, u32) {
        let child = self
            .berth(cwd, &["sh", "-c", script])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let pid = child.id();
        (child.wait_with_output().unwrap(), pid)
    }

    /// The cgroup a command run through berth in `cwd` lands in.
    fn cgroup_of_command(&self, cwd: &Path) -> String {
        let (out, pid) = self.sh(cwd, "cat /proc/self/cgroup");
        assert_eq!(stderr(&out), "", "berth complained");
        let path = stdout(&out).trim().strip_prefix("0::").unwrap().to_string();
        let scope = path.rsplit('/').next().unwrap();
        assert!(
            scope.starts_with(&format!("berth-{pid}-")) && scope.ends_with(".scope"),
            "{path}"
        );
        path
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let quiet = |args: &[&str]| {
            let _ = Command::new("systemctl")
                .arg("--user")
                .args(args)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        };
        quiet(&["stop", &format!("{}.slice", self.slice)]);
        if let Some(control) = runtime_dir().map(|d| d.join("systemd/user.control"))
            && let Ok(entries) = fs::read_dir(control)
        {
            let ours: Vec<String> = entries
                .filter_map(|e| e.ok()?.file_name().into_string().ok())
                .filter_map(|n| n.strip_suffix(".d").map(String::from))
                .filter(|n| {
                    n.starts_with(&format!("{}.", self.slice))
                        || n.starts_with(&format!("{}-", self.slice))
                })
                .collect();
            if !ours.is_empty() {
                let mut args = vec!["revert"];
                args.extend(ours.iter().map(String::as_str));
                quiet(&args);
            }
        }
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn runtime_dir() -> Option<PathBuf> {
    std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from)
}

/// Whether the systemd user manager can be reached; inside a sandbox it cannot, and the tests
/// that need it say so and pass.
fn systemd_reachable() -> bool {
    let reachable =
        runtime_dir().is_some_and(|d| UnixStream::connect(d.join("systemd/private")).is_ok());
    if !reachable {
        eprintln!("skipped: the systemd user manager is unreachable");
    }
    reachable
}

fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

/// Reads a cgroup file until it holds `want`; systemd applies new properties to the cgroup
/// shortly after it answers the request.
fn assert_cgroup_file(dir: &Path, name: &str, want: &str) {
    let path = dir.join(name);
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let actual = fs::read_to_string(&path).unwrap_or_default();
        if actual.trim() == want {
            return;
        }
        if Instant::now() > deadline {
            panic!("{}: {:?}, want {want:?}", path.display(), actual.trim());
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn cgroup_dir(path: &str) -> PathBuf {
    Path::new("/sys/fs/cgroup").join(path.trim_start_matches('/'))
}

#[test]
fn command_runs_in_a_scope_of_its_project_slice() {
    if !systemd_reachable() {
        return;
    }
    let s = Sandbox::new("scope");
    let repo = s.dir("nx-rust.v2", true);
    let nested = repo.join("crates/a");
    fs::create_dir_all(&nested).unwrap();

    let path = s.cgroup_of_command(&nested);
    let uid = unsafe { libc::geteuid() };
    let manager = format!("/user.slice/user-{uid}.slice/user@{uid}.service/");
    let slices = format!("{0}.slice/{0}-nx\\x2drust.v2.slice/", s.slice);
    assert!(path.starts_with(&format!("{manager}{slices}")), "{path}");

    let (out, pid) = s.sh(&nested, "echo $PPID");
    assert_eq!(
        stdout(&out).trim(),
        pid.to_string(),
        "the command is berth's own child"
    );
}

#[test]
fn two_projects_get_sibling_slices() {
    if !systemd_reachable() {
        return;
    }
    let s = Sandbox::new("siblings");
    let alpha = s.cgroup_of_command(&s.dir("alpha", true));
    let beta = s.cgroup_of_command(&s.dir("beta", true));
    let misc = s.cgroup_of_command(&s.dir("plain", false));
    let parent = |p: &str| Path::new(p).parent().unwrap().to_path_buf();
    let slice = |p: &str| {
        parent(p)
            .file_name()
            .unwrap()
            .to_string_lossy()
            .into_owned()
    };
    assert_eq!(slice(&alpha), format!("{}-alpha.slice", s.slice));
    assert_eq!(slice(&beta), format!("{}-beta.slice", s.slice));
    assert_eq!(slice(&misc), format!("{}-misc.slice", s.slice));
    let grandparent = |p: &str| parent(p).parent().unwrap().to_path_buf();
    assert_eq!(grandparent(&alpha), grandparent(&beta));
    assert_eq!(grandparent(&alpha), grandparent(&misc));
    assert!(grandparent(&alpha).ends_with(format!("{}.slice", s.slice)));
}

#[test]
fn slice_limits_follow_the_configuration() {
    if !systemd_reachable() {
        return;
    }
    let s = Sandbox::new("limits");
    let alpha = s.dir("alpha", true);
    let beta = s.dir("beta", true);
    s.config(
        r#"
memory_high = "2G"
memory_max = "3G"
[project.default]
cpu_weight = 20
[project.alpha]
cpu_weight = 300
memory_high = "1G"
"#,
    );
    let alpha_slice = cgroup_dir(&s.cgroup_of_command(&alpha))
        .parent()
        .unwrap()
        .to_path_buf();
    let beta_slice = cgroup_dir(&s.cgroup_of_command(&beta))
        .parent()
        .unwrap()
        .to_path_buf();
    let parent = alpha_slice.parent().unwrap().to_path_buf();
    assert_cgroup_file(&alpha_slice, "cpu.weight", "300");
    assert_cgroup_file(&alpha_slice, "memory.high", &(1u64 << 30).to_string());
    assert_cgroup_file(&beta_slice, "cpu.weight", "20");
    assert_cgroup_file(&beta_slice, "memory.high", "max");
    assert_cgroup_file(&parent, "memory.high", &(2u64 << 30).to_string());
    assert_cgroup_file(&parent, "memory.max", &(3u64 << 30).to_string());

    // Values already in place are not sent again: the runtime drop-in stays untouched.
    let drop_in = runtime_dir().unwrap().join(format!(
        "systemd/user.control/{}-alpha.slice.d/50-CPUWeight.conf",
        s.slice
    ));
    let written = fs::metadata(&drop_in).unwrap().modified().unwrap();
    s.cgroup_of_command(&alpha);
    assert_eq!(fs::metadata(&drop_in).unwrap().modified().unwrap(), written);

    s.config(
        r#"
memory_max = "4G"
[project.alpha]
cpu_weight = 50
"#,
    );
    s.cgroup_of_command(&alpha);
    assert_cgroup_file(&alpha_slice, "cpu.weight", "50");
    assert_cgroup_file(&alpha_slice, "memory.high", "max");
    assert_cgroup_file(&parent, "memory.high", "max");
    assert_cgroup_file(&parent, "memory.max", &(4u64 << 30).to_string());
}

#[test]
fn status_signal_stdio_and_environment_pass_through() {
    if !systemd_reachable() {
        return;
    }
    let s = Sandbox::new("stdio");
    let repo = s.dir("gamma", true);
    s.config("[env]\nBERTH_TEST_ADDED = \"added\"\n");

    let (out, _) = s.sh(&repo, "exit 7");
    assert_eq!(out.status.code(), Some(7));
    assert_eq!(stderr(&out), "");

    // berth's run.rs maps the signal to an exit status; here it matters that the command was
    // berth's own child, so that berth's wait saw the signal.
    let (out, _) = s.sh(&repo, "kill -TERM $$");
    assert!(!out.status.success());
    assert_eq!(stderr(&out), "");

    let mut child = s
        .berth(
            &repo,
            &[
                "sh",
                "-c",
                r#"read -r line; echo "out $line $OUTER $BERTH_TEST_ADDED $(pwd)"; echo err >&2"#,
            ],
        )
        .env("OUTER", "outer")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(b"hello\n").unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    assert_eq!(
        stdout(&out),
        format!("out hello outer added {}\n", repo.display())
    );
    assert_eq!(stderr(&out), "err\n");

    // Fields 4 to 6 of /proc/<pid>/stat: parent, process group, session.
    let (out, pid) = s.sh(&repo, r#"cut -d" " -f4-6 /proc/$$/stat"#);
    let (pgrp, sid) = unsafe { (libc::getpgrp(), libc::getsid(0)) };
    assert_eq!(stdout(&out).trim(), format!("{pid} {pgrp} {sid}"));
}

/// No user manager, no bus, no `systemd-run`: the command runs once, without a scope, with its
/// own exit status, after one line from berth.
#[test]
fn unreachable_systemd_runs_the_command_once() {
    let s = Sandbox::new("unreachable");
    let repo = s.dir("delta", true);
    let nowhere = s.dir("nowhere", false);
    let empty_path = s.dir("empty-bin", false);
    let count = s.dir.join("count");
    let script = format!("echo ran >> {}; exit 3", count.display());
    let out = s
        .berth(&repo, &["/bin/sh", "-c", &script])
        .env("XDG_RUNTIME_DIR", &nowhere)
        .env(
            "DBUS_SESSION_BUS_ADDRESS",
            format!("unix:path={}/bus", nowhere.display()),
        )
        .env("PATH", &empty_path)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(3));
    assert_eq!(fs::read_to_string(&count).unwrap(), "ran\n");
    let err = stderr(&out);
    assert_eq!(err.lines().count(), 1, "{err}");
    assert!(
        err.starts_with("berth: running without a systemd scope: cannot connect to ")
            && err.contains("systemd/private"),
        "{err}"
    );
}

/// systemd answers but refuses the scope: the same, with systemd's reason.
#[test]
fn refused_scope_runs_the_command_once() {
    if !systemd_reachable() {
        return;
    }
    let s = Sandbox::new("refused");
    let repo = s.dir("epsilon", true);
    // A space is not allowed in a unit name.
    fs::write(
        s.dir.join("config.toml"),
        format!("slice = \"bad name{}\"\n", std::process::id()),
    )
    .unwrap();
    let count = s.dir.join("count");
    let (out, _) = s.sh(&repo, &format!("echo ran >> {}; exit 4", count.display()));
    assert_eq!(out.status.code(), Some(4));
    assert_eq!(fs::read_to_string(&count).unwrap(), "ran\n");
    let err = stderr(&out);
    assert_eq!(err.lines().count(), 1, "{err}");
    assert!(
        err.starts_with("berth: running without a systemd scope: StartTransientUnit refused: ")
            && err.contains("Invalid unit name"),
        "{err}"
    );
}

/// berth talks to the user manager itself, so `systemd-run` is not needed.
#[test]
fn scope_does_not_need_systemd_run() {
    if !systemd_reachable() {
        return;
    }
    let s = Sandbox::new("nosdrun");
    let repo = s.dir("zeta", true);
    let empty_path = s.dir("empty-bin", false);
    let out = s
        .berth(
            &repo,
            &[
                "/bin/sh",
                "-c",
                "read -r line < /proc/self/cgroup; echo \"$line\"",
            ],
        )
        .env("PATH", &empty_path)
        .output()
        .unwrap();
    assert!(out.status.success());
    assert_eq!(stderr(&out), "");
    assert!(
        stdout(&out).contains(&format!("/{0}.slice/{0}-zeta.slice/berth-", s.slice)),
        "{}",
        stdout(&out)
    );
}

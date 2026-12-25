//! Systemd scopes and project slices of top-level commands, against the real user manager.
//! Every test has slices of its own (`berthtest<pid><tag>…`), which it stops and whose runtime
//! drop-ins it reverts when it ends. Each test states where it expects the slices: the top-level
//! cases set `nest_under = []`, since the tests themselves may run inside T3 Code's slice.

mod common;

use common::require_user_bus;
use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant, SystemTime};

/// Top-level placement, whatever slice the test process runs in.
const TOP_LEVEL: &str = "nest_under = []\n";
/// The scopes are the subject here; an sccache server that a command without a scope started
/// would outlive the test (`tests/cache.rs` covers the caches).
const NO_CACHE: &str = "\n[cache]\nsccache = false\n";

struct Sandbox {
    dir: PathBuf,
    slice: String,
    /// Slices (without `.slice`) the test stops at its end, reverting their runtime drop-ins
    /// and those of their descendants.
    owned: Vec<String>,
    /// Runs berth inside this slice of the test's own, through `systemd-run --scope`.
    host: Option<String>,
}

impl Sandbox {
    fn new(tag: &str) -> Sandbox {
        let slice = format!("berthtest{}{tag}", std::process::id());
        let dir = std::env::temp_dir().join(format!("berth-scope-{}-{tag}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let dir = fs::canonicalize(&dir).unwrap();
        Sandbox {
            dir,
            owned: vec![slice.clone()],
            slice,
            host: None,
        }
    }

    fn config(&self, toml: &str) {
        let text = format!("slice = \"{}\"\n{toml}{NO_CACHE}", self.slice);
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
        let mut command = match &self.host {
            Some(host) => {
                let mut c = Command::new("systemd-run");
                c.args(["--user", "--scope", "--quiet", "--collect"])
                    .arg(format!("--slice={host}.slice"))
                    .arg("--")
                    .arg(env!("CARGO_BIN_EXE_berth"));
                c
            }
            None => Command::new(env!("CARGO_BIN_EXE_berth")),
        };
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

    /// Puts a `busctl` first in `PATH` that logs each call to `busctl.log` and runs the real
    /// one; returns that `PATH`.
    fn logging_busctl(&self) -> String {
        let real = std::env::split_paths(&std::env::var_os("PATH").unwrap())
            .map(|d| d.join("busctl"))
            .find(|p| p.is_file())
            .expect("busctl in PATH");
        let bin = self.dir("bin", false);
        let script = bin.join("busctl");
        fs::write(
            &script,
            format!(
                "#!/bin/sh\necho \"$*\" >> {}\nexec {} \"$@\"\n",
                self.busctl_log().display(),
                real.display()
            ),
        )
        .unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        format!("{}:{}", bin.display(), std::env::var("PATH").unwrap())
    }

    fn busctl_log(&self) -> PathBuf {
        self.dir.join("busctl.log")
    }

    /// The `busctl` calls logged since the last call of this function.
    fn busctl_calls(&self) -> Vec<String> {
        let text = fs::read_to_string(self.busctl_log()).unwrap_or_default();
        let _ = fs::remove_file(self.busctl_log());
        text.lines().map(String::from).collect()
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let units: Vec<String> = self.owned.iter().map(|s| format!("{s}.slice")).collect();
        let mut args = vec!["stop"];
        args.extend(units.iter().map(String::as_str));
        quiet_systemctl(&args);
        if let Some(control) = runtime_dir().map(|d| d.join("systemd/user.control"))
            && let Ok(entries) = fs::read_dir(control)
        {
            let ours: Vec<String> = entries
                .filter_map(|e| e.ok()?.file_name().into_string().ok())
                .filter_map(|n| n.strip_suffix(".d").map(String::from))
                .filter(|n| {
                    self.owned
                        .iter()
                        .any(|s| n.starts_with(&format!("{s}.")) || n.starts_with(&format!("{s}-")))
                })
                .collect();
            if !ours.is_empty() {
                let mut args = vec!["revert"];
                args.extend(ours.iter().map(String::as_str));
                quiet_systemctl(&args);
            }
        }
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn quiet_systemctl(args: &[&str]) {
    let _ = Command::new("systemctl")
        .arg("--user")
        .args(args)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

fn runtime_dir() -> Option<PathBuf> {
    std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from)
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
        let actual = fs::read_to_string(&path);
        if actual.as_ref().is_ok_and(|text| text.trim() == want) {
            return;
        }
        if Instant::now() > deadline {
            panic!("{}: {actual:?}, want {want:?}", path.display());
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn cgroup_dir(path: &str) -> PathBuf {
    Path::new("/sys/fs/cgroup").join(path.trim_start_matches('/'))
}

fn manager_cgroup() -> String {
    let uid = unsafe { libc::geteuid() };
    format!("/user.slice/user-{uid}.slice/user@{uid}.service/")
}

/// What a slice's limits are: its cgroup files and its runtime drop-ins with their times.
fn slice_state(dir: &Path, unit: &str) -> (Vec<String>, Vec<(String, SystemTime)>) {
    let files = ["cpu.weight", "memory.high", "memory.max"]
        .iter()
        .map(|f| fs::read_to_string(dir.join(f)).unwrap_or_default())
        .collect();
    let control = runtime_dir()
        .unwrap()
        .join(format!("systemd/user.control/{unit}.d"));
    let mut drop_ins: Vec<_> = fs::read_dir(control)
        .into_iter()
        .flatten()
        .filter_map(|e| {
            let e = e.ok()?;
            Some((
                e.file_name().into_string().ok()?,
                e.metadata().ok()?.modified().ok()?,
            ))
        })
        .collect();
    drop_ins.sort();
    (files, drop_ins)
}

const GIB: u64 = 1 << 30;

/// Skip with a filter on `needs_user_bus`; see AGENTS.md.
mod needs_user_bus {
    use super::*;

    #[test]
    fn command_runs_in_a_scope_of_its_project_slice() {
        require_user_bus();
        let s = Sandbox::new("scope");
        s.config(TOP_LEVEL);
        let repo = s.dir("nx-rust.v2", true);
        let nested = repo.join("crates/a");
        fs::create_dir_all(&nested).unwrap();

        let path = s.cgroup_of_command(&nested);
        let slices = format!("{0}.slice/{0}-nx\\x2drust.v2.slice/", s.slice);
        assert!(
            path.starts_with(&format!("{}{slices}", manager_cgroup())),
            "{path}"
        );

        let (out, pid) = s.sh(&nested, "echo $PPID");
        assert_eq!(
            stdout(&out).trim(),
            pid.to_string(),
            "the command is berth's own child"
        );
    }

    #[test]
    fn two_projects_get_sibling_slices() {
        require_user_bus();
        let s = Sandbox::new("siblings");
        s.config(TOP_LEVEL);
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

    // @mara verifies REQ-SLICE-LIMITS
    #[test]
    fn slice_limits_follow_the_configuration() {
        require_user_bus();
        let s = Sandbox::new("limits");
        let alpha = s.dir("alpha", true);
        let beta = s.dir("beta", true);
        let path = s.logging_busctl();
        let run = |cwd: &Path| {
            let out = s
                .berth(cwd, &["cat", "/proc/self/cgroup"])
                .env("PATH", &path)
                .output()
                .unwrap();
            assert_eq!(stderr(&out), "", "berth complained");
            let cgroup = stdout(&out).trim().strip_prefix("0::").unwrap().to_string();
            cgroup_dir(&cgroup).parent().unwrap().to_path_buf()
        };
        s.config(&format!(
            r#"{TOP_LEVEL}
memory_high = "2G"
memory_max = "3G"
[project.default]
cpu_weight = 20
[project.alpha]
cpu_weight = 300
memory_high = "1G"
"#
        ));
        let alpha_slice = run(&alpha);
        let beta_slice = run(&beta);
        let parent = alpha_slice.parent().unwrap().to_path_buf();
        assert_cgroup_file(&alpha_slice, "cpu.weight", "300");
        assert_cgroup_file(&alpha_slice, "memory.high", &GIB.to_string());
        assert_cgroup_file(&beta_slice, "cpu.weight", "20");
        assert_cgroup_file(&beta_slice, "memory.high", "max");
        assert_cgroup_file(&parent, "memory.high", &(2 * GIB).to_string());
        assert_cgroup_file(&parent, "memory.max", &(3 * GIB).to_string());
        let calls = s.busctl_calls();
        assert!(
            calls.iter().any(|c| c.contains("SetUnitProperties")),
            "{calls:?}"
        );

        // Values already in place are not sent again: one helper, the scope's, per command.
        run(&alpha);
        run(&beta);
        let calls = s.busctl_calls();
        assert_eq!(calls.len(), 2, "{calls:?}");
        assert!(
            calls.iter().all(|c| c.contains(" StartTransientUnit ")),
            "{calls:?}"
        );

        // Removed values return to systemd's defaults.
        s.config(&format!(
            r#"{TOP_LEVEL}
memory_max = "4G"
[project.alpha]
cpu_weight = 50
"#
        ));
        run(&alpha);
        assert_cgroup_file(&alpha_slice, "cpu.weight", "50");
        assert_cgroup_file(&alpha_slice, "memory.high", "max");
        assert_cgroup_file(&parent, "memory.high", "max");
        assert_cgroup_file(&parent, "memory.max", &(4 * GIB).to_string());
    }

    // @mara verifies REQ-SLICE-LIMITS
    /// The first command under a configuration runs with its limits. It looks for them itself, because
    /// a check after its exit would also pass if they came too late.
    #[test]
    fn slice_limits_hold_while_the_first_command_runs() {
        require_user_bus();
        let s = Sandbox::new("during");
        s.config(&format!(
            r#"{TOP_LEVEL}
memory_high = "2G"
memory_max = "3G"
[project.alpha]
cpu_weight = 300
memory_high = "1G"
"#
        ));
        let want = format!("300 {} {} {}", GIB, 2 * GIB, 3 * GIB);
        // systemd applies new properties to the cgroup shortly after it answers the request.
        let script = format!(
            r#"slice=/sys/fs/cgroup$(sed -n 's/^0:://p' /proc/self/cgroup); slice=${{slice%/*}}
for _ in $(seq 150); do
  have=$(cat "$slice/cpu.weight" "$slice/memory.high" "$slice/../memory.high" "$slice/../memory.max" | xargs)
  [ "$have" = "{want}" ] && break
  sleep 0.02
done
echo "$have""#
        );
        let (out, _) = s.sh(&s.dir("alpha", true), &script);
        assert_eq!(stderr(&out), "");
        assert_eq!(stdout(&out).trim(), want);
    }

    // @mara verifies REQ-SLICE-LIMITS
    /// systemd accepts CPU weights up to 10000.
    #[test]
    fn a_refused_limit_is_reported_once_and_the_command_runs_in_its_scope() {
        require_user_bus();
        let s = Sandbox::new("refused");
        s.config(&format!("{TOP_LEVEL}[project.alpha]\ncpu_weight = 20000\n"));
        let (out, pid) = s.sh(&s.dir("alpha", true), "cat /proc/self/cgroup; exit 3");
        let err = stderr(&out);
        assert_eq!(out.status.code(), Some(3), "{err}");
        assert_eq!(err.lines().count(), 1, "{err}");
        assert!(
            err.starts_with("berth: slice limits not applied: "),
            "{err}"
        );
        assert!(
            stdout(&out).contains(&format!("/berth-{pid}-")),
            "{}",
            stdout(&out)
        );
    }

    // @mara verifies REQ-SLICE-LIMITS
    /// Inside a slice listed in `nest_under`, berth's slices are children of it; berth leaves that
    /// slice's own limits alone and puts its ceilings on its own parent slice.
    #[test]
    fn nests_under_a_listed_slice() {
        require_user_bus();
        let mut s = Sandbox::new("nest");
        let host = format!("{}host", s.slice);
        s.owned.push(host.clone());
        s.host = Some(host.clone());
        s.config(&format!(
            r#"nest_under = ["{host}.slice"]
memory_high = "2G"
memory_max = "3G"
[project.alpha]
cpu_weight = 300
memory_high = "1G"
"#
        ));
        let status = Command::new("systemctl")
            .args(["--user", "set-property", "--runtime"])
            .arg(format!("{host}.slice"))
            .args(["CPUWeight=30", "MemoryHigh=5G", "MemoryMax=6G"])
            .status()
            .unwrap();
        assert!(status.success());
        let host_dir = cgroup_dir(&format!("{}{host}.slice", manager_cgroup()));

        let path = s.cgroup_of_command(&s.dir("alpha", true));
        let parent = format!("{host}-{}", s.slice);
        let expected = format!(
            "{}{host}.slice/{parent}.slice/{parent}-alpha.slice/berth-",
            manager_cgroup()
        );
        assert!(path.starts_with(&expected), "{path}");
        let slice_dir = cgroup_dir(&path).parent().unwrap().to_path_buf();
        let parent_dir = slice_dir.parent().unwrap().to_path_buf();
        assert_cgroup_file(&slice_dir, "cpu.weight", "300");
        assert_cgroup_file(&slice_dir, "memory.high", &GIB.to_string());
        assert_cgroup_file(&parent_dir, "memory.high", &(2 * GIB).to_string());
        assert_cgroup_file(&parent_dir, "memory.max", &(3 * GIB).to_string());
        assert_cgroup_file(&host_dir, "cpu.weight", "30");
        assert_cgroup_file(&host_dir, "memory.high", &(5 * GIB).to_string());
        assert_cgroup_file(&host_dir, "memory.max", &(6 * GIB).to_string());

        // A second command finds everything in place and changes nothing on the host slice.
        let before = slice_state(&host_dir, &format!("{host}.slice"));
        assert_eq!(before.1.len(), 3, "{before:?}");
        let second = s.cgroup_of_command(&s.dir("beta", true));
        assert!(
            second.starts_with(&format!(
                "{}{host}.slice/{parent}.slice/{parent}-beta.slice/",
                manager_cgroup()
            )),
            "{second}"
        );
        assert_eq!(slice_state(&host_dir, &format!("{host}.slice")), before);
    }

    #[test]
    fn status_signal_stdio_and_environment_pass_through() {
        require_user_bus();
        let s = Sandbox::new("stdio");
        let repo = s.dir("gamma", true);
        s.config(&format!("{TOP_LEVEL}[env]\nBERTH_TEST_ADDED = \"added\"\n"));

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

    // @mara verifies REQ-SCOPE-FAILURE
    /// systemd answers but refuses the scope: the same, with systemd's reason.
    #[test]
    fn refused_scope_runs_the_command_once() {
        require_user_bus();
        let s = Sandbox::new("refusedscope");
        let repo = s.dir("epsilon", true);
        // A space is not allowed in a unit name.
        fs::write(
            s.dir.join("config.toml"),
            format!(
                "slice = \"bad name{}\"\n{TOP_LEVEL}{NO_CACHE}",
                std::process::id()
            ),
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
                && err.contains("bad name"),
            "{err}"
        );
    }
}

/// Skip with a filter on `needs_t3code_slice`; see AGENTS.md.
mod needs_t3code_slice {
    use super::*;

    /// With the default `nest_under`, a berth started by an agent of T3 Code nests under
    /// `app-t3code-agents.slice` and sets nothing on it.
    #[test]
    fn default_configuration_nests_under_t3_code() {
        require_user_bus();
        let own = fs::read_to_string("/proc/self/cgroup").unwrap();
        let own = own.trim().strip_prefix("0::").unwrap_or_default();
        let Some(end) = own.find("/app-t3code-agents.slice/") else {
            panic!("this test needs to run inside app-t3code-agents.slice, not {own}");
        };
        let t3_dir = cgroup_dir(&own[..end + "/app-t3code-agents.slice".len()]);
        let mut s = Sandbox::new("t3");
        let parent = format!("app-t3code-agents-{}", s.slice);
        s.owned.push(parent.clone());
        s.config("memory_high = \"7G\"\n");

        let before = slice_state(&t3_dir, "app-t3code-agents.slice");
        let path = s.cgroup_of_command(&s.dir("eta", true));
        assert!(
            path.contains(&format!(
                "/app-t3code-agents.slice/{parent}.slice/{parent}-eta.slice/berth-"
            )),
            "{path}"
        );
        let parent_dir = cgroup_dir(&path)
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .to_path_buf();
        assert_cgroup_file(&parent_dir, "memory.high", &(7 * GIB).to_string());
        assert_eq!(slice_state(&t3_dir, "app-t3code-agents.slice"), before);
    }
}

/// Longest wait for a berth that has to give up on systemd by itself, which takes it 5 s at most.
const GIVES_UP_WITHIN: Duration = Duration::from_secs(30);

/// The output of `command`, which is killed and fails the test if it runs longer than `limit`.
/// It must print less than a pipe holds.
fn output_within(command: &mut Command, limit: Duration) -> Output {
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + limit;
    while child.try_wait().unwrap().is_none() {
        if Instant::now() > deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("berth is still running after {limit:?}");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    child.wait_with_output().unwrap()
}

/// Runs `/bin/sh -c <script that counts its runs and exits with 3>` through berth with the
/// environment changes `env`; asserts that it ran once with its own status, and returns
/// berth's stderr.
fn run_once_without_scope(s: &Sandbox, env: &[(&str, String)]) -> String {
    s.config(TOP_LEVEL);
    let repo = s.dir("delta", true);
    let count = s.dir.join("count");
    let _ = fs::remove_file(&count);
    let script = format!("echo ran >> {}; exit 3", count.display());
    let mut command = s.berth(&repo, &["/bin/sh", "-c", &script]);
    for (key, value) in env {
        command.env(key, value);
    }
    let out = output_within(&mut command, GIVES_UP_WITHIN);
    assert_eq!(out.status.code(), Some(3));
    assert_eq!(fs::read_to_string(&count).unwrap(), "ran\n");
    assert_eq!(stdout(&out), "");
    let err = stderr(&out);
    assert_eq!(err.lines().count(), 1, "{err}");
    err
}

// @mara verifies REQ-SCOPE-FAILURE
/// No user bus: the command runs once, without a scope, with its own exit status, after one
/// line from berth.
#[test]
fn unreachable_systemd_runs_the_command_once() {
    let s = Sandbox::new("unreachable");
    let nowhere = s.dir("nowhere", false).display().to_string();
    let err = run_once_without_scope(
        &s,
        &[
            ("XDG_RUNTIME_DIR", nowhere.clone()),
            (
                "DBUS_SESSION_BUS_ADDRESS",
                format!("unix:path={nowhere}/bus"),
            ),
        ],
    );
    assert!(
        err.starts_with("berth: running without a systemd scope: busctl: ")
            && err.contains("connect"),
        "{err}"
    );
}

/// No `busctl`: the same.
#[test]
fn missing_busctl_runs_the_command_once() {
    let s = Sandbox::new("nobusctl");
    let empty = s.dir("empty-bin", false).display().to_string();
    let err = run_once_without_scope(&s, &[("PATH", empty)]);
    assert!(
        err.starts_with("berth: running without a systemd scope: cannot start busctl: "),
        "{err}"
    );
}

/// systemd accepts the scope but berth never shows up in it (here a `busctl` that only says
/// yes): the same, after a second.
#[test]
fn scope_that_never_arrives_runs_the_command_once() {
    let s = Sandbox::new("nomove");
    let bin = s.dir("yes-bin", false);
    let script = bin.join("busctl");
    fs::write(&script, "#!/bin/sh\nexit 0\n").unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
    let err = run_once_without_scope(&s, &[("PATH", path)]);
    assert!(
        err.starts_with("berth: running without a systemd scope: systemd accepted berth-")
            && err.contains("did not move berth there within 1 s"),
        "{err}"
    );
}

// @mara verifies REQ-SCOPE-FAILURE
/// The user manager never answers (here a `busctl` that hangs): the same, after 5 seconds, and
/// berth leaves no `busctl` behind.
#[test]
fn unanswered_scope_request_runs_the_command_once() {
    let s = Sandbox::new("noanswer");
    let bin = s.dir("hanging-bin", false);
    let fifo = s.dir.join("hang");
    let made = Command::new("mkfifo").arg(&fifo).status().unwrap();
    assert!(made.success());
    // The stand-in reads from the FIFO until its last writer is gone. That is this test, so the
    // stand-in ends with it, however the test ends.
    let writer = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&fifo)
        .unwrap();
    let pids = s.dir.join("pids");
    let script = bin.join("busctl");
    fs::write(
        &script,
        format!(
            "#!/bin/sh\necho $$ >> '{}'\nread -r _ < '{}'\n",
            pids.display(),
            fifo.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
    let begun = Instant::now();
    let err = run_once_without_scope(&s, &[("PATH", path)]);
    let took = begun.elapsed();
    assert_eq!(
        err,
        "berth: running without a systemd scope: systemd did not answer within 5 s\n"
    );
    // The upper bound leaves a slow machine as long again to start everything.
    assert!(
        (Duration::from_secs(5)..Duration::from_secs(10)).contains(&took),
        "gave up after {took:?}"
    );
    let pids = fs::read_to_string(&pids).unwrap();
    assert_eq!(pids.lines().count(), 1, "one request: {pids:?}");
    // Another process may have the pid by now, but not the script on its command line.
    let running = fs::read_to_string(format!("/proc/{}/cmdline", pids.trim())).unwrap_or_default();
    assert!(
        !running.contains(script.to_str().unwrap()),
        "berth left its busctl running"
    );
    drop(writer);
}

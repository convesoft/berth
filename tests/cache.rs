//! Build caches of top-level commands, against the real user manager and the real sccache:
//! worktrees sharing entries, rustc in the command's scope, `--no-cache`, and failing open.
//! Every test has its own slices (`berthtest<pid><tag>…`, top-level), runtime directory (under
//! `$XDG_RUNTIME_DIR`, short enough for the server's socket) and cache directory, and stops the
//! sccache servers and slices it started.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

struct Sandbox {
    dir: PathBuf,
    runtime: PathBuf,
    slice: String,
}

impl Sandbox {
    fn new(tag: &str) -> Sandbox {
        let id = format!("{}{tag}", std::process::id());
        let dir = std::env::temp_dir().join(format!("berth-cache-{id}"));
        let runtime = runtime_dir().join(format!("berthtest-{id}"));
        for d in [&dir, &runtime] {
            let _ = fs::remove_dir_all(d);
            fs::create_dir_all(d).unwrap();
        }
        let sandbox = Sandbox {
            dir: fs::canonicalize(&dir).unwrap(),
            runtime,
            slice: format!("berthtest{id}"),
        };
        sandbox.config("");
        sandbox
    }

    fn config(&self, toml: &str) {
        let cache = self.dir.join("cache");
        let text = format!(
            "slice = \"{}\"\nnest_under = []\n{toml}\n[cache]\nsccache = true\ndir = \"{}\"\n",
            self.slice,
            cache.display()
        );
        fs::write(self.dir.join("config.toml"), text).unwrap();
    }

    fn berth(&self, cwd: &Path, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_berth"));
        // What an agent's environment may hold must not leak into the berth under test or into
        // the cache keys of the builds.
        for (key, _) in std::env::vars_os() {
            let key = key.to_string_lossy().into_owned();
            if key.starts_with("BERTH_")
                || key.starts_with("SCCACHE_")
                || [
                    "RUSTC_WRAPPER",
                    "CARGO_TARGET_DIR",
                    "CARGO_BUILD_TARGET_DIR",
                ]
                .contains(&key.as_str())
                || key == "CARGO_INCREMENTAL"
            {
                command.env_remove(key);
            }
        }
        command
            .args(args)
            .current_dir(cwd)
            .env("BERTH_CONFIG", self.dir.join("config.toml"))
            .env("BERTH_RUNTIME_DIR", &self.runtime)
            .env("CARGO_NET_OFFLINE", "true")
            .stdin(Stdio::null());
        command
    }

    fn run(&self, cwd: &Path, args: &[&str]) -> Output {
        self.berth(cwd, args).output().unwrap()
    }

    /// The project's sccache socket.
    fn socket(&self, project: &str) -> PathBuf {
        self.runtime.join("sccache").join(project).join("sock")
    }

    fn wrapper(&self, project: &str) -> PathBuf {
        self.runtime
            .join("sccache")
            .join(project)
            .join("berth-rustc")
    }

    /// Hits and misses so far, from the project's server.
    fn stats(&self, project: &str) -> (u64, u64) {
        let out = Command::new("sccache")
            .args(["--show-stats", "--stats-format=json"])
            .env("SCCACHE_SERVER_UDS", self.socket(project))
            .output()
            .unwrap();
        assert!(out.status.success(), "{}", stderr(&out));
        let json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        let sum = |key: &str| {
            json["stats"][key]["counts"]
                .as_object()
                .map_or(0, |m| m.values().filter_map(|v| v.as_u64()).sum())
        };
        (sum("cache_hits"), sum("cache_misses"))
    }

    /// A git repository with one crate that depends on a crate outside it, at an absolute path
    /// as a registry crate is, and a second worktree; returns both worktrees.
    fn worktrees(&self) -> (PathBuf, PathBuf) {
        let dep = self.dir.join("vendor/dep");
        fs::create_dir_all(dep.join("src")).unwrap();
        fs::write(
            dep.join("Cargo.toml"),
            "[package]\nname = \"dep\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        )
        .unwrap();
        fs::write(dep.join("src/lib.rs"), "pub fn three() -> u32 { 3 }\n").unwrap();
        let main = self.dir.join("shop");
        fs::create_dir_all(main.join("src")).unwrap();
        // Incremental compilation, on for path dependencies in the dev profile, makes a crate
        // uncacheable; the profile setting changes no CARGO_* variable and so no cache key.
        fs::write(
            main.join("Cargo.toml"),
            format!(
                "[package]\nname = \"shop\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n\
                 [dependencies]\ndep = {{ path = \"{}\" }}\n\n\
                 [profile.dev]\nincremental = false\n",
                dep.display()
            ),
        )
        .unwrap();
        fs::write(
            main.join("src/lib.rs"),
            "pub fn nine() -> u32 { dep::three() * 3 }\n",
        )
        .unwrap();
        fs::write(main.join(".gitignore"), "target/\n").unwrap();
        git(&main, &["init", "-q"]);
        git(&main, &["add", "-A"]);
        git(&main, &["commit", "-q", "-m", "init"]);
        git(&main, &["worktree", "add", "-q", "--detach", "../shop-2"]);
        (main, self.dir.join("shop-2"))
    }

    /// The pid of the sccache server that listens on `socket`.
    fn server_pid(&self, socket: &Path) -> Option<u32> {
        let want = format!("SCCACHE_SERVER_UDS={}", socket.display());
        fs::read_dir("/proc").ok()?.find_map(|e| {
            let pid: u32 = e.ok()?.file_name().to_str()?.parse().ok()?;
            let environ = fs::read(format!("/proc/{pid}/environ")).ok()?;
            let vars: Vec<&[u8]> = environ.split(|&b| b == 0).collect();
            (vars.contains(&want.as_bytes()) && vars.contains(&&b"SCCACHE_START_SERVER=1"[..]))
                .then_some(pid)
        })
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        if let Ok(entries) = fs::read_dir(self.runtime.join("sccache")) {
            for entry in entries.flatten() {
                let _ = Command::new("sccache")
                    .arg("--stop-server")
                    .env("SCCACHE_SERVER_UDS", entry.path().join("sock"))
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
            }
        }
        let slice = format!("{}.slice", self.slice);
        let _ = Command::new("systemctl")
            .args(["--user", "stop", &slice])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        let control = runtime_dir().join("systemd/user.control");
        let ours: Vec<String> = fs::read_dir(control)
            .into_iter()
            .flatten()
            .filter_map(|e| e.ok()?.file_name().into_string().ok())
            .filter_map(|n| n.strip_suffix(".d").map(String::from))
            .filter(|n| {
                n.starts_with(&format!("{}.", self.slice))
                    || n.starts_with(&format!("{}-", self.slice))
            })
            .collect();
        if !ours.is_empty() {
            let _ = Command::new("systemctl")
                .args(["--user", "revert"])
                .args(&ours)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
        let _ = fs::remove_dir_all(&self.dir);
        let _ = fs::remove_dir_all(&self.runtime);
    }
}

fn runtime_dir() -> PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
}

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .args(["-c", "user.name=berth", "-c", "user.email=berth@invalid"])
        .args(["-c", "init.defaultBranch=main", "-C"])
        .arg(dir)
        .args(args)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {}", stderr(&out));
}

fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

/// Fails the test unless the user bus accepts connections and sccache runs.
fn require_bus_and_sccache() {
    let bus = std::env::var("DBUS_SESSION_BUS_ADDRESS")
        .ok()
        .and_then(|a| a.strip_prefix("unix:path=").map(PathBuf::from))
        .unwrap_or_else(|| runtime_dir().join("bus"));
    assert!(
        UnixStream::connect(bus).is_ok(),
        "this test needs a reachable user bus"
    );
    assert!(
        Command::new("sccache")
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success()),
        "this test needs sccache on PATH"
    );
}

/// A script called `rustc` that logs the cgroup and the wrapper of every compile and runs the
/// real rustc; returns its path.
fn logging_rustc(s: &Sandbox) -> (PathBuf, PathBuf) {
    let sysroot = Command::new("rustc")
        .args(["--print", "sysroot"])
        .output()
        .unwrap();
    let real = PathBuf::from(stdout(&sysroot).trim()).join("bin/rustc");
    let bin = s.dir.join("bin");
    fs::create_dir_all(&bin).unwrap();
    let log = s.dir.join("rustc.log");
    let script = bin.join("rustc");
    fs::write(
        &script,
        format!(
            "#!/bin/sh\ncase \" $* \" in *\" --crate-name \"*) \
             echo \"$(cat /proc/self/cgroup) $RUSTC_WRAPPER\" >> {} ;; esac\nexec {} \"$@\"\n",
            log.display(),
            real.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    (script, log)
}

/// Skip with a filter on `needs_sccache`; see AGENTS.md.
mod needs_sccache {
    use super::*;

    #[test]
    fn worktrees_share_dependency_entries_and_rustc_runs_in_the_command_scope() {
        require_bus_and_sccache();
        let s = Sandbox::new("share");
        let (main, second) = s.worktrees();
        let (rustc, log) = logging_rustc(&s);
        let build = |dir: &Path| {
            let mut command = s.berth(dir, &["cargo", "build", "-q"]);
            let out = command.env("RUSTC", &rustc).output().unwrap();
            assert!(out.status.success(), "{}", stderr(&out));
            assert_eq!(stderr(&out), "", "berth or the build complained");
        };

        build(&main);
        assert_eq!(s.stats("shop"), (0, 2), "both crates are new");
        build(&second);
        // The dependency compiles in its own directory with the same arguments, a hit; the
        // worktree's own crate compiles in the worktree, which is part of the key, a miss.
        assert_eq!(s.stats("shop"), (1, 3));

        let wrapper = s.wrapper("shop");
        let slice = format!("/{0}.slice/{0}-shop.slice/berth-", s.slice);
        let lines = fs::read_to_string(&log).unwrap();
        assert!(lines.lines().count() >= 4, "{lines}");
        for line in lines.lines() {
            let (cgroup, rustc_wrapper) = line.split_once(' ').unwrap();
            assert!(
                cgroup.contains(&slice) && cgroup.ends_with(".scope"),
                "{line}"
            );
            assert_eq!(Path::new(rustc_wrapper), wrapper, "{line}");
        }

        // The server lives in the project's slice too, and holds no slot.
        let pid = s.server_pid(&s.socket("shop")).expect("a running server");
        let cgroup = fs::read_to_string(format!("/proc/{pid}/cgroup")).unwrap();
        assert!(cgroup.contains(&slice), "{cgroup}");
        let status = s.run(&main, &["status"]);
        assert!(
            stdout(&status).contains("0 of 4 in use"),
            "{}",
            stdout(&status)
        );

        // A server that has gone away is started again by the next compile, from the scope of
        // the command that compiles.
        let script = format!(
            "SCCACHE_SERVER_UDS={} sccache --stop-server >/dev/null && cargo clean -q && \
         cargo build -q && cat /proc/self/cgroup",
            s.socket("shop").display()
        );
        let out = s
            .berth(&second, &["sh", "-c", &script])
            .env("RUSTC", &rustc)
            .output()
            .unwrap();
        assert!(out.status.success(), "{}", stderr(&out));
        assert_eq!(
            s.stats("shop"),
            (2, 0),
            "a new server, and both crates are known"
        );
        let pid = s.server_pid(&s.socket("shop")).expect("a restarted server");
        let cgroup = fs::read_to_string(format!("/proc/{pid}/cgroup")).unwrap();
        assert_eq!(cgroup, stdout(&out));
    }

    // @mara verifies REQ-NO-CACHE
    #[test]
    fn no_cache_runs_without_caches_but_queued_and_in_a_scope() {
        require_bus_and_sccache();
        let s = Sandbox::new("nocache");
        let (main, _) = s.worktrees();
        let show = r#"echo "${RUSTC_WRAPPER-none} ${BERTH_NO_CACHE-none} ${NX_SKIP_NX_CACHE-none} ${BERTH_SLOT:+slot}"; cat /proc/self/cgroup"#;
        let wrapper = s.wrapper("shop").display().to_string();

        let cached = s.run(&main, &["sh", "-c", show]);
        assert_eq!(stderr(&cached), "");
        assert!(
            stdout(&cached).starts_with(&format!("{wrapper} none none slot\n")),
            "{}",
            stdout(&cached)
        );

        let scope = format!("/{0}.slice/{0}-shop.slice/berth-", s.slice);
        let flag = s.run(&main, &["--no-cache", "sh", "-c", show]);
        let variable = s
            .berth(&main, &["sh", "-c", show])
            .env("BERTH_NO_CACHE", "1")
            .output()
            .unwrap();
        // A nested call below a command with caches really runs without them.
        let nested_script = format!(
            "{} --no-cache sh -c '{}'",
            env!("CARGO_BIN_EXE_berth"),
            show.replace('\'', r"'\''")
        );
        let nested = s.run(&main, &["sh", "-c", &nested_script]);
        for out in [flag, variable, nested] {
            assert_eq!(stderr(&out), "");
            let text = stdout(&out);
            assert!(text.starts_with("none 1 true slot\n"), "{text}");
            assert!(text.contains(&scope), "{text}");
        }

        // Nothing is read from or written to the cache.
        let build = |args: &[&str]| {
            let out = s.run(&main, args);
            assert!(out.status.success(), "{}", stderr(&out));
        };
        build(&["cargo", "build", "-q"]);
        let before = s.stats("shop");
        build(&["cargo", "clean", "-q"]);
        build(&["--no-cache", "cargo", "build", "-q"]);
        assert_eq!(s.stats("shop"), before);
    }

    #[test]
    fn a_cache_that_cannot_start_costs_one_line() {
        require_bus_and_sccache();
        let s = Sandbox::new("broken");
        let repo = s.dir.join("plain");
        fs::create_dir_all(&repo).unwrap();
        let bin = s.dir.join("fake-bin");
        fs::create_dir_all(&bin).unwrap();
        let fake = bin.join("sccache");
        fs::write(
            &fake,
            "#!/bin/sh\necho 'sccache: error: Server startup failed: refused' >&2\nexit 2\n",
        )
        .unwrap();
        fs::set_permissions(&fake, fs::Permissions::from_mode(0o755)).unwrap();
        let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
        let out = s
            .berth(&repo, &["sh", "-c", "echo ${RUSTC_WRAPPER-none}; exit 3"])
            .env("PATH", &path)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(3));
        assert_eq!(stdout(&out), "none\n");
        assert_eq!(
            stderr(&out),
            "berth: running without sccache: sccache: error: Server startup failed: refused\n"
        );
    }

    #[test]
    fn foreign_wrappers_stay_and_a_disabled_cache_sets_none() {
        require_bus_and_sccache();
        let s = Sandbox::new("foreign");
        let repo = s.dir.join("plain");
        fs::create_dir_all(&repo).unwrap();
        let show = ["sh", "-c", "echo ${RUSTC_WRAPPER-none}"];
        let out = s
            .berth(&repo, &show)
            .env("RUSTC_WRAPPER", "/opt/mine/wrap")
            .output()
            .unwrap();
        assert_eq!(stdout(&out), "/opt/mine/wrap\n");

        fs::write(
            s.dir.join("config.toml"),
            format!(
                "slice = \"{}\"\nnest_under = []\n[cache]\nsccache = false\n",
                s.slice
            ),
        )
        .unwrap();
        // A wrapper of berth's inherited from another command is not this command's.
        let out = s
            .berth(&repo, &show)
            .env("RUSTC_WRAPPER", "/run/elsewhere/sccache/x/berth-rustc")
            .output()
            .unwrap();
        assert_eq!(stderr(&out), "");
        assert_eq!(stdout(&out), "none\n");
        assert!(!s.runtime.join("sccache").exists());
    }
}

/// The wrapper, as cargo runs it, runs rustc itself whenever sccache cannot be used.
#[test]
fn the_wrapper_falls_back_to_the_compiler() {
    let s = Sandbox::new("wrapper");
    let dir = s.runtime.join("sccache/x");
    fs::create_dir_all(&dir).unwrap();
    let wrapper = dir.join("berth-rustc");
    std::os::unix::fs::symlink(env!("CARGO_BIN_EXE_berth"), &wrapper).unwrap();
    let run = |env: &[(&str, &str)]| {
        let mut command = Command::new(&wrapper);
        command.args(["/bin/echo", "compiled", "--crate-name", "x"]);
        command
            .env_remove("BERTH_NO_CACHE")
            .env_remove("CARGO_INCREMENTAL");
        for (k, v) in env {
            command.env(k, v);
        }
        let out = command.output().unwrap();
        assert!(out.status.success(), "{}", stderr(&out));
        assert_eq!(stderr(&out), "");
        stdout(&out)
    };
    // No settings yet.
    assert_eq!(run(&[]), "compiled --crate-name x\n");
    // Settings, but an sccache whose server does not start.
    let fake = s.dir.join("sccache");
    fs::write(&fake, "#!/bin/sh\nexit 2\n").unwrap();
    fs::set_permissions(&fake, fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(
        dir.join("settings"),
        format!(
            "{}\n{}\n10G\n",
            fake.display(),
            s.dir.join("cache").display()
        ),
    )
    .unwrap();
    assert_eq!(run(&[]), "compiled --crate-name x\n");
    // Asked not to cache, or incremental compilation, which sccache refuses.
    assert_eq!(run(&[("BERTH_NO_CACHE", "1")]), "compiled --crate-name x\n");
    assert_eq!(
        run(&[("CARGO_INCREMENTAL", "1")]),
        "compiled --crate-name x\n"
    );
}

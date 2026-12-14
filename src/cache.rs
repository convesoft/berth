//! Build caches for the command `berth` runs, set in its environment and nowhere else.
//!
//! Rust: sccache 0.18 as the compiler wrapper. Measured and read in its source:
//!
//! - The compile runs in client-side mode (`SCCACHE_CLIENT_SIDE`, sccache 0.17+): rustc is a
//!   child of the sccache client that cargo starts, so it runs in the command's own scope, inside
//!   the project slice whose CPU weight and memory ceiling apply. In the default server-side mode
//!   the server runs rustc, in whatever cgroup the server happened to start in.
//! - With the compile in the client, the server only stores and serves cache entries. There is
//!   one server per project, with its own socket and cache directory (sccache's local storage
//!   takes one server per directory), started from inside one of that project's scopes, so even
//!   its little work stays in the project's slice. It outlives the command and holds no slot.
//! - `RUSTC_WRAPPER` is not sccache itself but `<runtime dir>/sccache/<project>/berth-rustc`, a
//!   link to `berth`, the same value in every worktree and run. The link finds its settings next
//!   to itself, so a command that filters the environment keeps a working cache as long as it
//!   keeps `RUSTC_WRAPPER`. It falls back to plain rustc where sccache would fail the build: no
//!   reachable server (sccache 0.18 fails the compile instead of compiling locally),
//!   `CARGO_INCREMENTAL=1` (which sccache refuses), or `BERTH_NO_CACHE=1`.
//! - Worktrees share dependency entries: a registry crate compiles in its own source directory,
//!   with the same arguments, wherever the worktree is. sccache 0.18 hashes rustc's working
//!   directory, the `CARGO_*` variables and the variables a crate reads verbatim, and cargo runs
//!   rustc for workspace crates in the workspace root, so those never hit across worktrees, nor
//!   does a dependency that reads its build script's `OUT_DIR` (in the worktree's `target`).
//!   The output of such a crate names that path too, and the crates built on it miss as well:
//!   in mara, `serde_core`, `serde` and `thiserror` take most of the large crates with them.
//!   `SCCACHE_BASEDIRS` (sccache 0.14+) does not help: 0.18 applies it to C and C++ only.
//!
//! Nx: Nx 24 already keeps one cache and one task database for all checkouts of a workspace
//! (`~/.nx/<workspace id>/`). `NX_CACHE_DIRECTORY` would end that sharing and leave each
//! worktree with a task database that does not know the shared entries, so `berth` sets nothing
//! for Nx except `NX_SKIP_NX_CACHE` under `--no-cache`.

use crate::config::{self, Config};
use crate::run::note;
use std::ffi::{OsStr, OsString};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::fd::AsRawFd;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::time::{Duration, Instant};

/// File name of the wrapper link; `main` dispatches on it.
pub const WRAPPER: &str = "berth-rustc";
/// `1`: run without build caches, like `--no-cache`. Set for the command, so that a nested
/// `berth` and the wrapper see it too.
pub const NO_CACHE_ENV: &str = "BERTH_NO_CACHE";
const RUSTC_WRAPPER: &str = "RUSTC_WRAPPER";
/// sccache's own limit for server start-up is 10 s.
const START_TIMEOUT: Duration = Duration::from_secs(15);
/// Long enough to bridge the pauses between an agent's builds; a server that went away is
/// started again by the next compile.
const IDLE_TIMEOUT_SECS: u32 = 1800;
/// A Unix socket path holds at most 107 bytes and a terminating zero.
const SOCKET_PATH_MAX: usize = 107;
/// In client-side mode the client sends each new entry to the server in one frame. With the
/// default limit of 8 MiB the server drops the connection on a larger entry (the rlib of a big
/// workspace crate), and the entry and the statistics of that compile are lost.
const MAX_FRAME_BYTES: u64 = 1 << 30;

/// A change to the command's environment: a value to set, or `None` to remove the variable.
pub type EnvChange = (&'static str, Option<OsString>);

/// Whether this command runs without build caches: `--no-cache` or `BERTH_NO_CACHE=1`.
pub fn no_cache_requested(flag: bool) -> bool {
    flag || std::env::var_os(NO_CACHE_ENV).is_some_and(|v| v == "1")
}

// @mara implements REQ-NO-CACHE
/// The changes for a command run without build caches. No sccache wrapper, whoever set it, and
/// Nx skips its cache, reading and writing nothing; nested Nx runs inherit both.
pub fn without_caches() -> Vec<EnvChange> {
    let mut changes = vec![
        (NO_CACHE_ENV, Some("1".into())),
        ("NX_SKIP_NX_CACHE", Some("true".into())),
    ];
    if std::env::var_os(RUSTC_WRAPPER).is_some_and(|w| is_cache_wrapper(&w)) {
        changes.push((RUSTC_WRAPPER, None));
    }
    changes
}

/// The changes for a top-level command with caches. Starts the project's sccache server if
/// needed; a problem is one line on stderr, unless `report` is false, and a command without the
/// wrapper. Call it inside the command's scope, where a server it starts should live.
pub fn with_caches(cfg: &Config, project: &str, report: bool) -> Vec<EnvChange> {
    let current = cfg
        .env
        .get(RUSTC_WRAPPER)
        .map(OsString::from)
        .or_else(|| std::env::var_os(RUSTC_WRAPPER))
        .filter(|w| !w.is_empty());
    // A wrapper of the user's or the project's own is theirs to keep.
    if current.as_ref().is_some_and(|w| !is_ours(w)) {
        return Vec::new();
    }
    // An inherited wrapper of berth's belongs to another command, maybe another project.
    let drop_inherited = || match current {
        Some(_) => vec![(RUSTC_WRAPPER, None)],
        None => Vec::new(),
    };
    if !cfg.cache.sccache {
        return drop_inherited();
    }
    let Some(program) = find_program("sccache") else {
        return drop_inherited();
    };
    let ready = Sccache::new(cfg, project, program)
        .and_then(|s| s.install().map(|()| s))
        .and_then(|s| s.ensure_server().map(|()| s));
    match ready {
        Ok(sccache) => vec![(RUSTC_WRAPPER, Some(sccache.wrapper().into_os_string()))],
        Err(why) => {
            if report {
                note(&format!("running without sccache: {why}"));
            }
            drop_inherited()
        }
    }
}

/// `berth-rustc <rustc> <args>`, as cargo runs `RUSTC_WRAPPER`: runs the compile through
/// sccache, or runs rustc itself where sccache cannot be used. It says nothing: `berth` has
/// reported a problem with the cache once already when the command started.
pub fn wrapper_main(argv0: &OsStr, args: &[OsString]) -> ExitCode {
    let Some((rustc, rest)) = args.split_first() else {
        let _ = writeln!(
            io::stderr(),
            "berth: {WRAPPER} is a RUSTC_WRAPPER: {WRAPPER} <rustc> [args...]"
        );
        return ExitCode::from(2);
    };
    if let Some(sccache) = usable_sccache(Path::new(argv0)) {
        // Returns only if sccache cannot be executed; rustc itself runs then.
        let _ = Command::new(&sccache.program)
            .arg(rustc)
            .args(rest)
            .envs(sccache.client_env())
            .exec();
    }
    let e = Command::new(rustc).args(rest).exec();
    let _ = writeln!(
        io::stderr(),
        "berth: cannot run {}: {e}",
        Path::new(rustc).display()
    );
    ExitCode::from(127)
}

/// The project's sccache, when the wrapper at `wrapper` may use it.
fn usable_sccache(wrapper: &Path) -> Option<Sccache> {
    let set = |name: &str| std::env::var_os(name).is_some_and(|v| v == "1");
    if set(NO_CACHE_ENV) || set("CARGO_INCREMENTAL") || set("CARGO_BUILD_INCREMENTAL") {
        return None;
    }
    let dir = wrapper.parent().filter(|d| d.is_absolute())?;
    let sccache = Sccache::load(dir)?;
    sccache.ensure_server().ok()?;
    Some(sccache)
}

/// Whether `wrapper` is a compiler wrapper that caches: berth's or sccache itself.
fn is_cache_wrapper(wrapper: &OsStr) -> bool {
    is_ours(wrapper) || Path::new(wrapper).file_name() == Some(OsStr::new("sccache"))
}

fn is_ours(wrapper: &OsStr) -> bool {
    Path::new(wrapper).file_name() == Some(OsStr::new(WRAPPER))
}

/// One project's sccache: the server's socket, the wrapper link and its settings live in
/// `dir` under the runtime directory; the entries in `cache`.
#[derive(Debug, Clone, PartialEq)]
struct Sccache {
    program: PathBuf,
    dir: PathBuf,
    cache: PathBuf,
    size: String,
}

impl Sccache {
    fn new(cfg: &Config, project: &str, program: PathBuf) -> Result<Sccache, String> {
        let runtime = config::runtime_dir().ok_or("no runtime directory (XDG_RUNTIME_DIR)")?;
        let name = dir_name(project);
        let sccache = Sccache {
            program,
            dir: runtime.join("sccache").join(&name),
            cache: cache_dir(cfg)?.join("sccache").join(&name),
            size: cfg.cache.sccache_size.clone(),
        };
        let socket = sccache.socket();
        if socket.as_os_str().len() > SOCKET_PATH_MAX {
            return Err(format!("socket path too long: {}", socket.display()));
        }
        for value in [
            sccache.program.as_os_str(),
            sccache.cache.as_os_str(),
            OsStr::new(&sccache.size),
        ] {
            if value.as_bytes().contains(&b'\n') {
                return Err(format!(
                    "{} contains a line break",
                    Path::new(value).display()
                ));
            }
        }
        Ok(sccache)
    }

    fn socket(&self) -> PathBuf {
        self.dir.join("sock")
    }

    fn wrapper(&self) -> PathBuf {
        self.dir.join(WRAPPER)
    }

    fn settings_file(&self) -> PathBuf {
        self.dir.join("settings")
    }

    /// What the wrapper reads: one value per line, in a fixed order.
    fn settings(&self) -> Vec<u8> {
        let mut text = Vec::new();
        for value in [
            self.program.as_os_str(),
            self.cache.as_os_str(),
            OsStr::new(&self.size),
        ] {
            text.extend_from_slice(value.as_bytes());
            text.push(b'\n');
        }
        text
    }

    /// The settings that `install` left in `dir`.
    fn load(dir: &Path) -> Option<Sccache> {
        let text = fs::read(dir.join("settings")).ok()?;
        let mut lines = text.split(|&b| b == b'\n');
        let mut next = || {
            lines
                .next()
                .filter(|l| !l.is_empty())
                .map(|l| OsString::from_vec(l.to_vec()))
        };
        let program = PathBuf::from(next()?);
        let cache = PathBuf::from(next()?);
        let size = next()?.into_string().ok()?;
        Some(Sccache {
            program,
            dir: dir.to_path_buf(),
            cache,
            size,
        })
    }

    /// Creates `dir` with the settings and the wrapper link, changing only what differs.
    fn install(&self) -> Result<(), String> {
        let cannot = |what: &Path, e: io::Error| format!("cannot write {}: {e}", what.display());
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&self.dir)
            .map_err(|e| cannot(&self.dir, e))?;
        let settings = self.settings();
        let file = self.settings_file();
        if fs::read(&file).ok().as_deref() != Some(&settings[..]) {
            replace(&file, |temporary| fs::write(temporary, &settings))
                .map_err(|e| cannot(&file, e))?;
        }
        let exe = std::env::current_exe().map_err(|e| format!("cannot find berth itself: {e}"))?;
        let link = self.wrapper();
        if fs::read_link(&link).ok().as_ref() != Some(&exe) {
            replace(&link, |temporary| {
                std::os::unix::fs::symlink(&exe, temporary)
            })
            .map_err(|e| cannot(&link, e))?;
        }
        Ok(())
    }

    /// The environment of the server: its storage and its socket.
    fn server_env(&self) -> Vec<(&'static str, OsString)> {
        vec![
            ("SCCACHE_DIR", self.cache.clone().into_os_string()),
            ("SCCACHE_CACHE_SIZE", self.size.clone().into()),
            ("SCCACHE_SERVER_UDS", self.socket().into_os_string()),
            ("SCCACHE_IDLE_TIMEOUT", IDLE_TIMEOUT_SECS.to_string().into()),
            (
                "SCCACHE_MAX_FRAME_LENGTH",
                MAX_FRAME_BYTES.to_string().into(),
            ),
        ]
    }

    /// The environment of a compile. The server settings are there too, in case the server
    /// goes away and the client starts a new one itself.
    fn client_env(&self) -> Vec<(&'static str, OsString)> {
        let mut env = self.server_env();
        env.push(("SCCACHE_CLIENT_SIDE", "1".into()));
        env.push(("SCCACHE_IGNORE_SERVER_IO_ERROR", "1".into()));
        env
    }

    /// Makes sure the project's server answers on its socket, starting it if not. A lock
    /// lets one process at a time start it: two servers on one cache directory would race,
    /// and the second would take the socket from the first.
    fn ensure_server(&self) -> Result<(), String> {
        let socket = self.socket();
        if UnixStream::connect(&socket).is_ok() {
            return Ok(());
        }
        let lock_path = self.dir.join("lock");
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .mode(0o600)
            .open(&lock_path)
            .map_err(|e| format!("cannot open {}: {e}", lock_path.display()))?;
        flock(&lock).map_err(|e| format!("cannot lock {}: {e}", lock_path.display()))?;
        if UnixStream::connect(&socket).is_ok() {
            return Ok(());
        }
        self.start_server()?;
        UnixStream::connect(&socket).map(drop).map_err(|e| {
            format!(
                "the sccache server does not answer on {}: {e}",
                socket.display()
            )
        })
    }

    /// `sccache --start-server`, which returns once the server listens. The server outlives
    /// the command, so it gets a fresh environment rather than that of whichever compile
    /// happened to start it, and its output goes to `start.log`, not to a pipe that the server
    /// could keep open.
    fn start_server(&self) -> Result<(), String> {
        let log_path = self.dir.join("start.log");
        let log = File::create(&log_path)
            .map_err(|e| format!("cannot write {}: {e}", log_path.display()))?;
        let log_err = log
            .try_clone()
            .map_err(|e| format!("cannot write {}: {e}", log_path.display()))?;
        let mut command = Command::new(&self.program);
        command
            .arg("--start-server")
            .env_clear()
            .envs(
                ["HOME", "PATH", "TMPDIR"]
                    .into_iter()
                    .filter_map(|name| std::env::var_os(name).map(|value| (name, value))),
            )
            .envs(self.server_env())
            .current_dir("/")
            .stdin(Stdio::null())
            .stdout(log)
            .stderr(log_err);
        let mut child = command
            .spawn()
            .map_err(|e| format!("cannot start {}: {e}", self.program.display()))?;
        let deadline = Instant::now() + START_TIMEOUT;
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(5));
                }
                Ok(None) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(format!(
                        "the sccache server did not start within {} s",
                        START_TIMEOUT.as_secs()
                    ));
                }
                Err(e) => return Err(format!("cannot wait for sccache: {e}")),
            }
        };
        if status.success() {
            return Ok(());
        }
        let output = fs::read_to_string(&log_path).unwrap_or_default();
        let reason = output
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty() && !l.starts_with("Run with SCCACHE_LOG"))
            .filter(|l| *l != "sccache: Starting the server...")
            .collect::<Vec<_>>()
            .join("; ");
        Err(if reason.is_empty() {
            format!("sccache --start-server failed ({status})")
        } else {
            reason
        })
    }
}

/// `[cache].dir`, else `$XDG_CACHE_HOME/berth`, else `~/.cache/berth`.
fn cache_dir(cfg: &Config) -> Result<PathBuf, String> {
    if !cfg.cache.dir.is_empty() {
        let dir = PathBuf::from(&cfg.cache.dir);
        return if dir.is_absolute() {
            Ok(dir)
        } else {
            Err(format!(
                "cache.dir = {:?} is not an absolute path",
                cfg.cache.dir
            ))
        };
    }
    let absolute = |name: &str| {
        std::env::var_os(name)
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
    };
    absolute("XDG_CACHE_HOME")
        .or_else(|| absolute("HOME").map(|home| home.join(".cache")))
        .map(|base| base.join("berth"))
        .ok_or_else(|| "no cache directory (XDG_CACHE_HOME or HOME)".to_string())
}

/// A directory name for the project: the name itself where it is short and plain, else a
/// readable prefix and a hash, so that the socket path stays short.
fn dir_name(project: &str) -> String {
    let plain = !project.is_empty()
        && project.len() <= 40
        && !project.starts_with('.')
        && project
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b));
    if plain {
        return project.to_string();
    }
    let prefix: String = project
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || "._-".contains(*c))
        .skip_while(|&c| c == '.')
        .take(24)
        .collect();
    // FNV-1a: stable across versions and machines, unlike std's hasher.
    let hash = project.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3)
    });
    format!("{prefix}-{hash:016x}")
}

/// The first executable `name` in `PATH`.
fn find_program(name: &str) -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(name))
        .find(|p| fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0))
}

/// Replaces `path` by what `create` makes under a temporary name next to it, so that a reader
/// sees the old or the new version and never a part.
fn replace(path: &Path, create: impl FnOnce(&Path) -> io::Result<()>) -> io::Result<()> {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let temporary = path.with_file_name(format!(".{name}.{}", std::process::id()));
    let _ = fs::remove_file(&temporary);
    let result = create(&temporary).and_then(|()| fs::rename(&temporary, path));
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

fn flock(file: &File) -> io::Result<()> {
    loop {
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) } == 0 {
            return Ok(());
        }
        let e = io::Error::last_os_error();
        if e.kind() != io::ErrorKind::Interrupted {
            return Err(e);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_project_names_are_kept() {
        assert_eq!(dir_name("mara"), "mara");
        assert_eq!(dir_name("nx-rust.v2_x"), "nx-rust.v2_x");
    }

    #[test]
    fn other_project_names_get_a_hash() {
        let odd = dir_name("a b/ü");
        assert!(odd.starts_with("ab-") && odd.len() == 3 + 16, "{odd}");
        assert_ne!(dir_name("a b"), dir_name("a  b"));
        assert!(dir_name(".hidden").starts_with("hidden-"));
        let long = dir_name(&"x".repeat(100));
        assert_eq!(long.len(), 24 + 1 + 16);
        assert_eq!(dir_name(""), format!("-{:016x}", 0xcbf2_9ce4_8422_2325u64));
    }

    #[test]
    fn settings_survive_the_round_trip() {
        let dir = std::env::temp_dir().join(format!("berth-cache-unit-{}", std::process::id()));
        let sccache = Sccache {
            program: "/usr/bin/sccache".into(),
            dir: dir.clone(),
            cache: "/home/me/.cache/berth/sccache/mara".into(),
            size: "100G".into(),
        };
        fs::create_dir_all(&dir).unwrap();
        fs::write(sccache.settings_file(), sccache.settings()).unwrap();
        assert_eq!(Sccache::load(&dir), Some(sccache));
        fs::write(dir.join("settings"), "/usr/bin/sccache\n").unwrap();
        assert_eq!(Sccache::load(&dir), None);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn only_caching_wrappers_count() {
        assert!(is_cache_wrapper(OsStr::new(
            "/run/user/1/berth/sccache/x/berth-rustc"
        )));
        assert!(is_cache_wrapper(OsStr::new("/usr/bin/sccache")));
        assert!(is_cache_wrapper(OsStr::new("sccache")));
        assert!(!is_cache_wrapper(OsStr::new("/usr/bin/cachepot-like")));
        assert!(is_ours(OsStr::new("berth-rustc")));
        assert!(!is_ours(OsStr::new("/usr/bin/sccache")));
    }
}

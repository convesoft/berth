//! Machine configuration: one TOML file, every key optional. README.md documents the keys.

use serde::Deserialize;
use std::collections::BTreeMap;
use std::io::{self, Read};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    /// Heavy commands that may run at once, machine-wide.
    #[serde(deserialize_with = "positive_slots")]
    pub slots: u32,
    /// A shared-slot wait runs the command anyway after this many seconds.
    pub wait_shared_secs: u64,
    /// A measurement gives up with exit status 75 after waiting this many seconds.
    pub wait_exclusive_secs: u64,
    /// Parent systemd slice of all heavy work; project slices are `<slice>-<project>.slice`.
    pub slice: String,
    /// Soft and hard memory ceilings of the parent slice (systemd syntax, e.g. "10G"); empty = none.
    pub memory_high: String,
    pub memory_max: String,
    /// Slices of other managers (T3 Code's agents) whose limits heavy work must stay under: when
    /// berth starts inside one of them, its parent slice is `<that slice>-<slice>.slice`, a
    /// child of it, instead of the top-level `<slice>.slice`. Empty = always top-level.
    pub nest_under: Vec<String>,
    /// Environment added to every command berth runs.
    pub env: BTreeMap<String, String>,
    pub cache: Cache,
    #[serde(alias = "heavy")]
    pub shared: Vec<String>,
    #[serde(alias = "light")]
    pub skip: Vec<String>,
    pub exclusive: Vec<String>,
    pub no_cache: Vec<String>,
    /// Settings per project; the key `default` applies to projects without their own table.
    pub project: BTreeMap<String, Project>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Cache {
    /// sccache as the Rust compiler wrapper of the commands berth runs, when `sccache` is in
    /// `PATH`. Off by default: measured on a real project with sccache 0.18, worktrees share too
    /// little for the cost (README.md, "Caches").
    pub sccache: bool,
    /// Size limit of each project's sccache entries, in sccache's syntax ("100G").
    pub sccache_size: String,
    /// Where the caches live; empty = `$XDG_CACHE_HOME/berth`, else `~/.cache/berth`.
    pub dir: String,
}

impl Default for Cache {
    fn default() -> Self {
        Cache {
            sccache: false,
            sccache_size: "100G".into(),
            dir: String::new(),
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Project {
    /// Main repository paths that belong to this project, when the directory name is not enough.
    pub paths: Vec<String>,
    pub cpu_weight: Option<u32>,
    pub memory_high: Option<String>,
    /// Command patterns that are measurements: they run in exclusive mode.
    pub exclusive: Vec<String>,
    #[serde(alias = "heavy")]
    pub shared: Vec<String>,
    #[serde(alias = "light")]
    pub skip: Vec<String>,
    /// Command patterns that are cold-build measurements: the hook adds `--no-cache`.
    pub no_cache: Vec<String>,
}

fn positive_slots<'de, D: serde::Deserializer<'de>>(input: D) -> Result<u32, D::Error> {
    let slots = u32::deserialize(input)?;
    if slots == 0 {
        return Err(serde::de::Error::custom("slots must be at least 1"));
    }
    Ok(slots)
}

impl Default for Config {
    fn default() -> Self {
        Config {
            slots: 4,
            wait_shared_secs: 300,
            wait_exclusive_secs: 300,
            slice: "berth".into(),
            memory_high: String::new(),
            memory_max: String::new(),
            nest_under: vec!["app-t3code-agents.slice".into()],
            env: BTreeMap::from([("CARGO_BUILD_JOBS".to_string(), "8".to_string())]),
            cache: Cache::default(),
            shared: Vec::new(),
            skip: Vec::new(),
            exclusive: Vec::new(),
            no_cache: Vec::new(),
            project: BTreeMap::new(),
        }
    }
}

/// `$BERTH_CONFIG`, else `$XDG_CONFIG_HOME/berth/config.toml`, else `~/.config/berth/config.toml`.
pub fn path() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("BERTH_CONFIG") {
        return Some(PathBuf::from(p));
    }
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
    Some(base.join("berth/config.toml"))
}

/// Loads the configuration. A missing file gives the defaults; an unreadable or invalid file is
/// an error, which callers report on stderr before they fall back to `Config::default()`.
pub fn load() -> Result<Config, String> {
    let Some(path) = path() else {
        return Ok(Config::default());
    };
    match std::fs::read_to_string(&path) {
        Ok(text) => toml::from_str(&text).map_err(|e| format!("{}: {e}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Config::default()),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

/// `$BERTH_RUNTIME_DIR`, else `$XDG_RUNTIME_DIR/berth`: lock files, queue and sockets live here.
pub fn runtime_dir() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("BERTH_RUNTIME_DIR") {
        return Some(PathBuf::from(p));
    }
    std::env::var_os("XDG_RUNTIME_DIR").map(|d| PathBuf::from(d).join("berth"))
}

// @mara enforces REQ-CHECKOUT-RULES
/// Repositories can classify commands, never change the environment or resource limits.
#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CheckoutRules {
    pub shared: Vec<String>,
    pub skip: Vec<String>,
    pub exclusive: Vec<String>,
    pub no_cache: Vec<String>,
}

impl CheckoutRules {
    pub fn load(path: &Path) -> Result<Self, String> {
        // A checkout may be untrusted. Never follow a link, wait on a FIFO or read
        // unbounded input on the hook's critical path.
        const LIMIT: u64 = 64 * 1024;
        let file = match std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)
        {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(e.to_string()),
        };
        if !file
            .metadata()
            .is_ok_and(|m| m.is_file() && m.len() <= LIMIT)
        {
            return Err("expected a regular file of at most 64 KiB".into());
        }
        let mut text = String::new();
        file.take(LIMIT + 1)
            .read_to_string(&mut text)
            .map_err(|e| e.to_string())?;
        if text.len() as u64 > LIMIT {
            return Err("file exceeds 64 KiB".into());
        }
        toml::from_str(&text).map_err(|e| e.message().to_string())
    }
}

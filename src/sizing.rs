//! Estimate a starting budget at install time. Probing cgroups on the hook path would cost
//! every command, and a short-lived restriction in a single session must never resize a live queue.
use crate::config::Config;
use crate::launch::{self, Limit};
use std::fs;
use std::path::{Component, Path};

const MIB: u64 = 1 << 20;
const GIB: u64 = 1024 * MIB;

#[derive(Debug)]
struct Capacity {
    cpus: u64,
    ram: Option<u64>,
    high: Option<u64>,
    max: Option<u64>,
}

fn tighten(ceiling: &mut Option<u64>, value: u64) {
    *ceiling = Some(value.min(ceiling.unwrap_or(u64::MAX)));
}

impl Capacity {
    fn detect() -> Self {
        let mut capacity = Self {
            cpus: std::thread::available_parallelism().map_or(1, |n| n.get() as u64),
            ram: launch::physical_memory(),
            high: None,
            max: None,
        };
        if let Some(group) = launch::own_cgroup() {
            capacity.read_limits(Path::new("/sys/fs/cgroup"), Path::new(&group));
        }
        capacity
    }

    fn read_limits(&mut self, root: &Path, group: &Path) {
        let Ok(group) = group.strip_prefix("/") else {
            return;
        };
        // A cgroup namespace can report a path outside the visible mount as /../...
        if !group
            .components()
            .all(|c| matches!(c, Component::Normal(_)))
        {
            return;
        }
        for parent in group.ancestors() {
            let dir = root.join(parent);
            for (file, limit) in [
                ("memory.high", &mut self.high),
                ("memory.max", &mut self.max),
            ] {
                if let Ok(text) = fs::read_to_string(dir.join(file))
                    && let Ok(n) = text.trim().parse()
                {
                    tighten(limit, n);
                }
            }
            if let Ok(text) = fs::read_to_string(dir.join("cpu.max"))
                && let Some((quota, period)) = text.trim().split_once(' ')
                && let (Ok(quota), Ok(period)) = (quota.parse::<u64>(), period.parse::<u64>())
                && period > 0
            {
                self.cpus = self.cpus.min((quota / period).max(1));
            }
        }
    }

    fn recommendation(&self) -> String {
        // Leave headroom for the desktop. An enclosing cgroup has already reserved part
        // of the host's RAM, so avoid deducting the same reserve twice.
        let mut max = self.max;
        let mut high = self.high;
        if let Some(total) = self.ram {
            tighten(&mut max, total / 4 * 3);
            tighten(&mut high, total / 5 * 3);
        }
        if let Some(hard) = max {
            tighten(&mut high, hard / 5 * 4);
        }
        // The measured Nx suite used about 2 GiB per concurrent run at four slots.
        let slots = (self.cpus / 4)
            .min(high.map_or(1, |v| v / (2 * GIB)))
            .clamp(1, 4);
        let jobs = (self.cpus / slots).clamp(1, 8);
        let mut text = format!(
            "# Suggested for {} available CPU threads.\nslots = {slots}\n",
            self.cpus
        );
        // Never round a very small ceiling down to zero, which would stop all work.
        if let Some(n) = high.filter(|n| *n >= MIB) {
            text.push_str(&format!("memory_high = \"{}M\"\n", n / MIB));
        }
        if let Some(n) = max.filter(|n| *n >= MIB) {
            text.push_str(&format!("memory_max = \"{}M\"\n", n / MIB));
        }
        text.push_str(&format!("\n[env]\nCARGO_BUILD_JOBS = \"{jobs}\"\n"));
        if let Some(n) = high.filter(|n| *n >= 2 * MIB) {
            let per_project = if slots == 1 { n } else { n / 5 * 4 };
            text.push_str(&format!(
                "\n[project.default]\nmemory_high = \"{}M\"\n",
                per_project / MIB
            ));
        }
        text
    }

    fn warnings(&self, cfg: &Config) -> Vec<String> {
        let mut notes = Vec::new();
        if let Some(jobs) = cfg.env.get("CARGO_BUILD_JOBS")
            && let Ok(n) = jobs.parse::<u64>()
        {
            if n == 0 {
                notes.push("CARGO_BUILD_JOBS cannot be zero".into());
            } else if n.saturating_mul(u64::from(cfg.slots)) > self.cpus {
                notes.push(format!(
                    "{} slots × {n} Cargo jobs exceeds {} available CPU threads",
                    cfg.slots, self.cpus
                ));
            }
        }
        let mut check = |key: &str, value: &str, cap: Option<u64>| match launch::parse_limit(value)
        {
            Some(Limit::Bytes(bytes)) => {
                if let Some(limit) = cap
                    && bytes > limit
                {
                    notes.push(format!(
                        "{key} = {value} exceeds the available limit of {} MiB",
                        limit / MIB
                    ));
                }
                Some(bytes)
            }
            Some(Limit::Max) => None,
            None => {
                notes.push(format!("{key} = {value:?} is not a size"));
                None
            }
        };
        let maximum = self.ram.into_iter().chain(self.max).min();
        let hard = check("memory_max", &cfg.memory_max, maximum);
        let soft = maximum.into_iter().chain(hard).chain(self.high).min();
        let high = check("memory_high", &cfg.memory_high, soft);
        let project_cap = soft.into_iter().chain(high).min();
        for (name, project) in &cfg.project {
            if let Some(value) = &project.memory_high {
                check(&format!("project.{name}.memory_high"), value, project_cap);
            }
        }
        notes
    }
}

pub fn suggest() -> String {
    Capacity::detect().recommendation()
}

pub fn warnings(cfg: &Config) -> Vec<String> {
    Capacity::detect().warnings(cfg)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn machine(cpus: u64, gib: u64) -> Capacity {
        Capacity {
            cpus,
            ram: Some(gib * GIB),
            high: None,
            max: None,
        }
    }

    #[test]
    fn suggestions_fit_the_host() -> Result<(), String> {
        for (cpus, gib, slots, jobs) in [
            (32, 16, 4, "8"),
            (8, 8, 2, "4"),
            (1, 1, 1, "1"),
            (64, 4, 1, "8"),
        ] {
            let host = machine(cpus, gib);
            let config: Config =
                toml::from_str(&host.recommendation()).map_err(|e| e.to_string())?;
            assert_eq!(config.slots, slots);
            assert_eq!(config.env["CARGO_BUILD_JOBS"], jobs);
            assert!(host.warnings(&config).is_empty());
        }
        Ok(())
    }

    #[test]
    fn tightest_ancestor_wins() -> Result<(), Box<dyn std::error::Error>> {
        let dir = std::env::temp_dir().join(format!("berth-sizing-{}", std::process::id()));
        fs::create_dir(&dir)?;
        let result = (|| -> Result<_, std::io::Error> {
            fs::create_dir_all(dir.join("app/child"))?;
            fs::write(dir.join("app/memory.high"), (5 * GIB).to_string())?;
            fs::write(dir.join("app/memory.max"), "max")?;
            fs::write(dir.join("app/child/memory.max"), (7 * GIB).to_string())?;
            fs::write(dir.join("app/cpu.max"), "850000 100000")?;
            fs::write(dir.join("app/child/cpu.max"), "max 100000")?;
            let mut host = machine(32, 32);
            host.read_limits(&dir, Path::new("/app/child"));
            Ok(host)
        })();
        fs::remove_dir_all(dir)?;
        let host = result?;
        assert_eq!(host.cpus, 8);
        let cfg: Config = toml::from_str(&host.recommendation())?;
        assert_eq!(cfg.memory_high, "5120M");
        assert_eq!(cfg.memory_max, "7168M");
        assert_eq!(cfg.slots, 2);
        assert!(host.warnings(&cfg).is_empty());
        assert!(!host.warnings(&Config::default()).is_empty());
        Ok(())
    }

    #[test]
    fn unknown_memory_never_invents_a_hard_limit() -> Result<(), toml::de::Error> {
        let mut host = machine(16, 8);
        host.ram = None;
        let config: Config = toml::from_str(&host.recommendation())?;
        assert_eq!(config.slots, 1);
        assert!(config.memory_max.is_empty());
        Ok(())
    }
}

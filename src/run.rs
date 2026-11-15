//! `berth [-x] [--] <command>`: wait for a slot, run the command unchanged, return its status.
//! Skeleton: the seams are `slots::acquire` (queueing) and `launch::command` (cgroup, environment).

use crate::{config, launch, project, slots};
use std::process::ExitCode;

pub fn main(args: &[String]) -> ExitCode {
    let mut exclusive = false;
    let mut rest = args;
    while let Some(first) = rest.first() {
        match first.as_str() {
            "-x" | "--exclusive" => exclusive = true,
            "--" => {
                rest = &rest[1..];
                break;
            }
            _ => break,
        }
        rest = &rest[1..];
    }
    if rest.is_empty() {
        eprintln!("berth: no command given");
        return ExitCode::from(2);
    }
    let cfg = config::load().unwrap_or_else(|e| {
        eprintln!("berth: configuration ignored, using defaults: {e}");
        config::Config::default()
    });
    let cwd = std::env::current_dir().unwrap_or_default();
    let project = project::of_dir(&cfg, &cwd);
    let _slot = slots::acquire(&cfg, exclusive);
    let mut command = launch::command(&cfg, &project, rest);
    match command.status() {
        Ok(status) => ExitCode::from(status.code().unwrap_or(1) as u8),
        Err(e) => {
            eprintln!("berth: cannot run {}: {e}", rest[0]);
            ExitCode::from(127)
        }
    }
}

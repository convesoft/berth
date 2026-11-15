//! Builds the process that runs the command: systemd scope, slices, environment.
//! Skeleton: the command runs directly.

use crate::config::Config;
use std::process::Command;

pub fn command(cfg: &Config, _project: &str, argv: &[String]) -> Command {
    let mut command = Command::new(&argv[0]);
    command.args(&argv[1..]).envs(&cfg.env);
    command
}

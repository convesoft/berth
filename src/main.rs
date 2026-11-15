//! berth: a command prefix that queues heavy commands machine-wide.
//! The interface (CLI, configuration, environment, exit statuses) is specified in README.md.

mod config;
mod hook;
mod launch;
mod project;
mod run;
mod slots;

use std::process::ExitCode;

const USAGE: &str = "\
usage: berth [-x|--exclusive] [--] <command> [args...]   run a heavy command in a slot
       berth hook <claude|codex>                        PreToolUse hook: JSON on stdin and stdout
       berth status                                     show slots and queue
       berth --help | --version";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        None | Some("-h") | Some("--help") => {
            println!("{USAGE}");
            ExitCode::SUCCESS
        }
        Some("-V") | Some("--version") => {
            println!("berth {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        Some("hook") => hook::main(&args[1..]),
        Some("status") => slots::status(),
        Some(_) => run::main(&args),
    }
}

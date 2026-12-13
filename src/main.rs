//! berth: a command prefix that queues heavy commands machine-wide.
//! The interface (CLI, configuration, environment, exit statuses) is specified in README.md.

mod cache;
mod config;
mod hook;
mod install;
mod launch;
mod project;
mod run;
mod sizing;
mod slots;

use std::process::ExitCode;

const USAGE: &str = "\
usage: berth [-x|--exclusive] [--no-cache] [--] <command> [args...]
                                     run a heavy command in a slot
       berth hook <claude|codex|antigravity>
                                     agent hook: an event as JSON on stdin, the answer on stdout
       berth status                  show slots and queue
       berth install|sync|uninstall [--dry-run] [options]
                                     put berth into the user's configuration
       berth doctor [options]        check configuration, resources and hooks
       berth explain [--] <command> [args...]
                                     show how the hook would handle a command
       berth --help | --version";

fn main() -> ExitCode {
    let mut all = std::env::args_os();
    let argv0 = all.next().unwrap_or_default();
    let raw: Vec<std::ffi::OsString> = all.collect();
    // The `RUSTC_WRAPPER` link that berth sets for its commands is berth itself.
    if std::path::Path::new(&argv0).file_name() == Some(std::ffi::OsStr::new(cache::WRAPPER)) {
        return cache::wrapper_main(&argv0, &raw);
    }
    let utf8: Option<Vec<String>> = raw.iter().map(|a| a.to_str().map(String::from)).collect();
    let Some(args) = utf8 else {
        match raw.first().and_then(|s| s.to_str()) {
            Some("hook") => return ExitCode::SUCCESS,
            Some("install" | "uninstall" | "sync" | "doctor" | "explain" | "status") => {
                eprintln!("berth: expected UTF-8 arguments for this subcommand");
                return ExitCode::from(2);
            }
            _ => {}
        }
        return run::without_utf8(&raw);
    };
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
        Some("explain") => hook::explain(&args[1..]),
        Some("install") => install::install(&args[1..]),
        Some("doctor") => install::doctor(&args[1..]),
        Some("sync") => install::sync(&args[1..]),
        Some("uninstall") => install::uninstall(&args[1..]),
        Some("status") => slots::status(),
        Some(_) => run::main(&args),
    }
}

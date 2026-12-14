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
mod ui;

use std::process::ExitCode;

use ui::{Format, Tone, style};

const USAGE: &str = "\
Run a command
  berth [-x|--exclusive] [--no-cache] [--] <command> [args...]
  $ berth cargo test                     Take one slot
  $ berth --exclusive cargo bench        Wait to run alone

Inspect
  berth status                           Show running commands and the queue
  berth explain [--] <command> [args...] Preview the hook decision
  berth doctor                           Check settings, hooks and resources
  All three accept --plain and --json. Put the flag before the command.
  $ berth explain --json cargo test

Set up agents
  berth install                          Install the binary and agent hooks
  berth sync                             Find new profiles and update hooks
  berth uninstall                        Remove Berth and its registrations
  Use --dry-run to preview changes or --plain for unattended setup.
  Run berth install --help for paths and profile policies.

Other commands
  berth hook <claude|codex|antigravity>  Read a JSON event from stdin
  berth --help | --version";

// @mara implements REQ-CLI-OUTPUT
fn help(terminal: bool) {
    for line in USAGE.lines() {
        if terminal && line.starts_with(char::is_alphabetic) {
            println!("{}", style(Tone::Bold, line));
        } else {
            println!("{line}");
        }
    }
}

fn report(name: &str, args: &[String]) -> ExitCode {
    let (format, rest) = if let Some(format) = args.first().and_then(|a| Format::flag(a)) {
        (format, &args[1..])
    } else {
        (Format::auto(), args)
    };
    if matches!(rest, [flag] if flag == "-h" || flag == "--help") {
        help(format == Format::Terminal);
        return ExitCode::SUCCESS;
    }
    if rest.first().is_some_and(|arg| Format::flag(arg).is_some()) {
        eprintln!("berth: choose one of --plain or --json");
        return ExitCode::from(2);
    }
    if name == "explain" {
        hook::explain(rest, format)
    } else if rest.is_empty() {
        slots::status(format)
    } else {
        eprintln!("berth: usage: berth status [--plain|--json]");
        ExitCode::from(2)
    }
}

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
            help(Format::auto() == Format::Terminal && !args.iter().any(|a| a == "--plain"));
            ExitCode::SUCCESS
        }
        Some("-V") | Some("--version") => {
            println!("berth {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        Some("hook") => hook::main(&args[1..]),
        Some(name @ ("explain" | "status")) => report(name, &args[1..]),
        Some("install") => install::install(&args[1..]),
        Some("doctor") => install::doctor(&args[1..]),
        Some("sync") => install::sync(&args[1..]),
        Some("uninstall") => install::uninstall(&args[1..]),
        Some(_) => run::main(&args),
    }
}

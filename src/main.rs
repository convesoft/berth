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

use ui::{Format, print_help};

const USAGE: &str = "\
Run a command
  berth [-x|--exclusive] [--no-cache] [--] <command> [args...]

Inspect
  berth status                           Show running commands and the queue
  berth explain [--] <command> [args...] Preview the hook decision
  berth doctor                           Check settings, hooks and resources

Set up agents
  berth install                          Install the binary and agent hooks
  berth sync                             Find new profiles and update hooks
  berth uninstall                        Remove Berth and its registrations

Other commands
  berth hook <claude|codex|antigravity>  Read a JSON event from stdin
  berth --help | --version

Examples
  berth cargo test
  berth --exclusive cargo bench
  berth explain --json cargo test
  berth install --dry-run

Run berth <command> --help for command options and examples.";

const STATUS_HELP: &str = "\
Usage
  berth status [--plain|--json]

Show running commands, slot usage and waiting jobs without taking a lock.

Options
  --plain    Print plain text
  --json     Print one JSON object with slots, used, running and queue

Examples
  berth status
  berth status --plain
  berth status --json";

const EXPLAIN_HELP: &str = "\
Usage
  berth explain [--plain|--json] [--] <command> [args...]

Preview the hook decision and matching rules without taking a slot or running the command.

Options
  --plain    Print plain text (put before the command)
  --json     Print one JSON object with decision, rewrite, steps and warnings

Examples
  berth explain cargo test
  berth explain --json -- cargo test -- --ignored
  berth explain 'cd sub && pnpm test'";

// @mara implements REQ-CLI-OUTPUT
fn report(name: &str, args: &[String]) -> ExitCode {
    let (format, rest) = if let Some(format) = args.first().and_then(|a| Format::flag(a)) {
        (format, &args[1..])
    } else {
        (Format::auto(), args)
    };
    if matches!(
        rest,
        [flag] | [flag, _]
            if (flag == "-h" || flag == "--help")
                && (rest.len() == 1 || rest[1] == "--plain")
    ) {
        let text = if name == "explain" {
            EXPLAIN_HELP
        } else {
            STATUS_HELP
        };
        let terminal = format == Format::Terminal && rest.len() == 1;
        print_help(text, terminal);
        return ExitCode::SUCCESS;
    }
    if rest.first().is_some_and(|arg| Format::flag(arg).is_some()) {
        eprintln!("berth: choose one of --plain or --json\n  berth {name} --json");
        return ExitCode::from(2);
    }
    if name == "explain" {
        hook::explain(rest, format)
    } else if rest.is_empty() {
        slots::status(format)
    } else {
        eprintln!(
            "berth: usage: berth status [--plain|--json]\n  berth status --json\nRun berth status --help for options."
        );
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
            print_help(
                USAGE,
                Format::auto() == Format::Terminal && !args.iter().any(|a| a == "--plain"),
            );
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

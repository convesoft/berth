//! `berth hook <claude|codex>`: PreToolUse hook that puts `berth` in front of heavy commands.
//! Skeleton: no decision (exit 0 with no output lets the tool call continue unchanged).

use std::process::ExitCode;

pub fn main(_args: &[String]) -> ExitCode {
    ExitCode::SUCCESS
}

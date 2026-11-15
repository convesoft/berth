//! Machine-wide slots, the waiting queue and exclusive mode. Skeleton: nothing is queued yet.

use crate::config::{self, Config};
use std::process::ExitCode;

/// Held while the command runs; dropping it frees the slot.
pub struct Slot;

pub fn acquire(_cfg: &Config, _exclusive: bool) -> Slot {
    Slot
}

pub fn status() -> ExitCode {
    match config::runtime_dir() {
        Some(dir) => println!("runtime directory: {}", dir.display()),
        None => println!("runtime directory: none (XDG_RUNTIME_DIR is not set)"),
    }
    ExitCode::SUCCESS
}

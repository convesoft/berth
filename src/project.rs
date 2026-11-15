//! Which project a command belongs to: derived from the git repository of the working
//! directory, with a worktree mapped to its main repository. Skeleton: always `misc`.

use crate::config::Config;

pub fn of_current_dir(_cfg: &Config) -> String {
    "misc".into()
}

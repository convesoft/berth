//! Which project a directory belongs to: derived from its git repository, with a worktree mapped
//! to its main repository. Skeleton: always `misc`.

use crate::config::Config;
use std::path::Path;

/// The project of `dir`: the key of the `[project.<name>]` table whose `paths` hold the main
/// repository, else the main repository's directory name, else `misc` outside a repository.
pub fn of_dir(_cfg: &Config, _dir: &Path) -> String {
    "misc".into()
}

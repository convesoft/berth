//! Which project a directory belongs to: derived from its git repository, with a worktree mapped
//! to its main repository.
//!
//! The repository is found by reading `.git` entries the way git lays them out instead of
//! starting `git`, which would cost milliseconds on every command: a `.git` directory marks a
//! main repository; a `.git` file (`gitdir: <dir>`) marks a linked worktree when `<dir>` has a
//! `commondir` file, which leads to the main repository's git directory. Cases where this
//! differs from `git rev-parse`: `GIT_DIR`/`GIT_WORK_TREE` in the environment, a work tree set by
//! `core.worktree`, and git's refusal to cross a filesystem boundary while it searches.

use crate::config::Config;
use std::fs;
use std::path::{Path, PathBuf};

/// The project of `dir`: the key of the `[project.<name>]` table whose `paths` hold the main
/// repository, else the main repository's directory name, else `misc` outside a repository.
pub fn of_dir(cfg: &Config, dir: &Path) -> String {
    locate(cfg, dir).0
}

/// Worktrees share machine settings with their main repository but have their own rules file.
pub fn locate(cfg: &Config, dir: &Path) -> (String, Option<PathBuf>) {
    let Some((root, repository)) = main_repository(dir) else {
        return ("misc".into(), None);
    };
    (project_name(cfg, &repository), Some(root))
}

fn project_name(cfg: &Config, repository: &Repository) -> String {
    for (name, project) in &cfg.project {
        if project
            .paths
            .iter()
            .any(|p| same_dir(Path::new(p), &repository.path))
        {
            return name.clone();
        }
    }
    let name = repository
        .path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    // A bare repository is conventionally named `<project>.git`.
    let name = match name.strip_suffix(".git") {
        Some(stem) if repository.bare && !stem.is_empty() => stem.to_string(),
        _ => name,
    };
    if name.is_empty() { "misc".into() } else { name }
}

struct Repository {
    /// The main work tree, or the git directory of a bare repository.
    path: PathBuf,
    bare: bool,
}

fn main_repository(dir: &Path) -> Option<(PathBuf, Repository)> {
    let dir = if dir.is_absolute() {
        dir.to_path_buf()
    } else {
        std::env::current_dir().ok()?.join(dir)
    };
    for work_tree in dir.ancestors() {
        let dot_git = work_tree.join(".git");
        let Ok(meta) = fs::metadata(&dot_git) else {
            continue;
        };
        if meta.is_dir() && dot_git.join("HEAD").exists() {
            return Some((
                work_tree.to_path_buf(),
                Repository {
                    path: canonical(work_tree),
                    bare: false,
                },
            ));
        }
        if meta.is_file()
            && let Some(repo) = from_git_file(work_tree, &dot_git)
        {
            return Some((work_tree.to_path_buf(), repo));
        }
    }
    None
}

/// The main repository of a work tree whose `.git` is a file.
fn from_git_file(work_tree: &Path, dot_git: &Path) -> Option<Repository> {
    let own = || Repository {
        path: canonical(work_tree),
        bare: false,
    };
    let text = git_path_text(dot_git)?;
    let dir = text.strip_prefix("gitdir:")?.trim();
    if dir.is_empty() {
        return None;
    }
    let git_dir = work_tree.join(dir);
    let common = match git_path_text(&git_dir.join("commondir")) {
        Some(text) => git_dir.join(text.trim()),
        None => match pruned_worktree_common_dir(&git_dir) {
            Some(common) => common,
            // No commondir: a submodule or a `--separate-git-dir` repository, which is its own
            // repository rooted here.
            None => return Some(own()),
        },
    };
    let common = canonical(&common);
    Some(match common.file_name() {
        Some(name) if name == ".git" => Repository {
            path: common.parent().map_or(common.clone(), Path::to_path_buf),
            bare: false,
        },
        _ => Repository {
            path: common,
            bare: true,
        },
    })
}

// A checkout can supply both files. Avoid waiting on a pipe or reading an unbounded file.
fn git_path_text(path: &Path) -> Option<String> {
    use std::io::Read;
    use std::os::unix::fs::OpenOptionsExt;

    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)
        .ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut text = String::new();
    file.take(8193).read_to_string(&mut text).ok()?;
    (text.len() <= 8192).then_some(text)
}

/// A worktree whose administrative directory was pruned still names its main repository in the
/// path: `<main>/.git/worktrees/<name>`.
fn pruned_worktree_common_dir(git_dir: &Path) -> Option<PathBuf> {
    let parent = git_dir.parent()?;
    (!git_dir.exists() && parent.file_name()? == "worktrees")
        .then(|| parent.parent())?
        .map(Path::to_path_buf)
}

fn canonical(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

fn same_dir(configured: &Path, repository: &Path) -> bool {
    configured == repository || fs::canonicalize(configured).is_ok_and(|c| c == repository)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Project;
    use std::process::Command;

    /// A scratch directory under `$TMPDIR`, removed when dropped.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new(tag: &str) -> Scratch {
            let dir =
                std::env::temp_dir().join(format!("berth-project-{}-{tag}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Scratch(canonical(&dir))
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn git(dir: &Path, args: &[&str]) {
        let status = Command::new("git")
            .args(["-c", "user.name=berth", "-c", "user.email=berth@invalid"])
            .args(["-c", "init.defaultBranch=main", "-C"])
            .arg(dir)
            .args(args)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .status()
            .unwrap();
        assert!(status.success(), "git {args:?} failed");
    }

    /// A repository with one commit, so that worktrees can be added.
    fn repository(path: &Path) {
        fs::create_dir_all(path).unwrap();
        git(path, &["init", "-q"]);
        git(path, &["commit", "-q", "--allow-empty", "-m", "init"]);
    }

    /// What git itself says the main repository's git directory is.
    fn git_common_dir(dir: &Path) -> PathBuf {
        let out = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(["rev-parse", "--path-format=absolute", "--git-common-dir"])
            .output()
            .unwrap();
        PathBuf::from(String::from_utf8(out.stdout).unwrap().trim())
    }

    #[test]
    fn repository_nested_directory_and_worktree() {
        let s = Scratch::new("plain");
        let cfg = Config::default();
        let main = s.0.join("src/nx-rust.v2");
        repository(&main);
        let nested = main.join("crates/a/src");
        fs::create_dir_all(&nested).unwrap();
        git(
            &main,
            &[
                "worktree",
                "add",
                "-q",
                "../../worktrees/nx-rust/t3-1",
                "-b",
                "t",
            ],
        );
        let worktree = s.0.join("worktrees/nx-rust/t3-1");
        let worktree_nested = worktree.join("deep/er");
        fs::create_dir_all(&worktree_nested).unwrap();

        for dir in [&main, &nested, &worktree, &worktree_nested] {
            assert_eq!(of_dir(&cfg, dir), "nx-rust.v2", "{}", dir.display());
            assert_eq!(
                main_repository(dir).unwrap().1.path.join(".git"),
                git_common_dir(dir)
            );
        }
    }

    #[test]
    fn outside_any_repository_is_misc() {
        let s = Scratch::new("misc");
        let dir = s.0.join("not/a/repo");
        fs::create_dir_all(&dir).unwrap();
        assert_eq!(of_dir(&Config::default(), &dir), "misc");
        fs::write(dir.join(".git"), "unrelated file").unwrap();
        assert_eq!(locate(&Config::default(), &dir).1, None);
        // An empty `.git` directory is not a repository, for git either.
        fs::create_dir_all(s.0.join("not/.git")).unwrap();
        assert_eq!(of_dir(&Config::default(), &dir), "misc");
    }

    #[test]
    fn configured_paths_name_the_project() {
        let s = Scratch::new("paths");
        let main = s.0.join("checkout");
        repository(&main);
        git(&main, &["worktree", "add", "-q", "../wt", "-b", "t"]);
        let mut cfg = Config::default();
        cfg.project.insert(
            "mara".into(),
            Project {
                paths: vec![format!("{}/", main.display())],
                ..Project::default()
            },
        );
        assert_eq!(of_dir(&cfg, &main), "mara");
        assert_eq!(of_dir(&cfg, &s.0.join("wt")), "mara");
        // A path that reaches the repository through a symlink matches too.
        std::os::unix::fs::symlink(&main, s.0.join("link")).unwrap();
        cfg.project.get_mut("mara").unwrap().paths = vec![s.0.join("link").display().to_string()];
        assert_eq!(of_dir(&cfg, &s.0.join("wt")), "mara");
    }

    #[test]
    fn worktree_of_a_bare_repository() {
        let s = Scratch::new("bare");
        let bare = s.0.join("zban.git");
        repository(&s.0.join("seed"));
        git(&s.0, &["clone", "-q", "--bare", "seed", "zban.git"]);
        git(&bare, &["worktree", "add", "-q", "../wt"]);
        assert_eq!(of_dir(&Config::default(), &s.0.join("wt")), "zban");
    }

    #[test]
    fn pruned_worktree_still_maps_to_its_main_repository() {
        let s = Scratch::new("pruned");
        let main = s.0.join("main-repo");
        repository(&main);
        git(&main, &["worktree", "add", "-q", "../wt", "-b", "t"]);
        fs::remove_dir_all(main.join(".git/worktrees/wt")).unwrap();
        assert_eq!(of_dir(&Config::default(), &s.0.join("wt")), "main-repo");
    }

    #[test]
    fn submodule_is_its_own_repository() {
        let s = Scratch::new("sub");
        repository(&s.0.join("lib"));
        let main = s.0.join("app");
        repository(&main);
        git(
            &main,
            &[
                "-c",
                "protocol.file.allow=always",
                "submodule",
                "add",
                "-q",
                "../lib",
                "vendor/lib",
            ],
        );
        assert_eq!(of_dir(&Config::default(), &main.join("vendor/lib")), "lib");
    }
}

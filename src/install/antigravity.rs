//! A T3 profile may share all the user's hooks, or have a hook file of its own. Only a
//! missing file or an explicitly approved dangling link is eligible for a new link.
use super::*;
use std::os::unix::fs::symlink;

#[derive(Default)]
pub(super) struct Plan {
    main: Option<FileChange>,
    separate: Vec<FileChange>,
    links: Vec<Link>,
}

struct Link {
    path: PathBuf,
    target: PathBuf,
    broken: Option<PathBuf>,
}

impl Plan {
    pub(super) fn is_empty(&self) -> bool {
        self.main.is_none() && self.separate.is_empty() && self.links.is_empty()
    }

    pub(super) fn apply(self, run: &mut Run) -> bool {
        let main_ready = self.main.is_some_and(|change| change.apply(run));
        let mut installed = main_ready;
        for change in self.separate {
            installed |= change.apply(run);
        }
        for link in self.links {
            if !main_ready {
                run.problem(
                    "antigravity",
                    format!(
                        "{} skipped because the main hook file is unavailable",
                        link.path.display()
                    ),
                );
            } else if let Err(e) = link.apply() {
                run.problem("antigravity", format!("{}: {e}", link.path.display()));
            } else {
                run.say("antigravity", "linked", link.path.display());
            }
        }
        installed
    }
}

impl Link {
    fn apply(&self) -> Result<(), String> {
        if !self.target.is_file() {
            return Err("main hooks.json disappeared".into());
        }
        let Some(old) = &self.broken else {
            // symlink(2) fails safely if another process created a file after the prompt.
            return symlink(&self.target, &self.path).map_err(|e| e.to_string());
        };
        if fs::canonicalize(&self.path).is_ok_and(|p| p == identity(&self.target)) {
            return Ok(());
        }
        let tmp = self
            .path
            .with_file_name(format!(".berth-link-{}", std::process::id()));
        symlink(&self.target, &tmp).map_err(|e| e.to_string())?;
        let result = if fs::read_link(&self.path).is_ok_and(|p| p == *old)
            && fs::metadata(&self.path).is_err_and(|e| e.kind() == ErrorKind::NotFound)
        {
            fs::rename(&tmp, &self.path).map_err(|e| e.to_string())
        } else {
            Err("link changed since the plan was made".into())
        };
        if result.is_err() {
            let _ = fs::remove_file(tmp);
        }
        result
    }
}

fn file_change(file: &Path, command: &str, run: &mut Run) -> Option<FileChange> {
    let mut change = plan_hook_file(
        "antigravity",
        file,
        |old| edit::add_antigravity_hook(old, command),
        run,
    )?;
    if let Some(dir) = change.path.parent().filter(|dir| !dir.exists()) {
        change.note = format!("creates {}", dir.display());
    }
    Some(change)
}

// @mara implements REQ-SETUP-MENU
pub(super) fn plan(o: &Options, bin: &Path, run: &mut Run) -> Result<Plan, ExitCode> {
    let command = hook_command(bin, "antigravity");
    let mut plan = Plan::default();
    let main = o.gemini_dir.join("config/hooks.json");
    let mut main_planned = false;
    for file in run.targets(o, true) {
        if file == main {
            main_planned = true;
            if file.is_symlink() && !file.exists() {
                run.problem(
                    "antigravity",
                    format!(
                        "{} is a broken link, please repair it first",
                        file.display()
                    ),
                );
                continue;
            }
            plan.main = file_change(&main, &command, run).inspect(|c| c.show(run));
            continue;
        }
        if o.profiles == Profiles::Skip {
            run.say("antigravity", "skip", file.display());
            continue;
        }
        let broken = if file.is_symlink()
            && fs::metadata(&file).is_err_and(|e| e.kind() == ErrorKind::NotFound)
        {
            match fs::read_link(&file) {
                Ok(old) => Some(old),
                Err(e) => {
                    run.problem("antigravity", format!("{}: {e}", file.display()));
                    continue;
                }
            }
        } else {
            None
        };
        let change = if broken.is_some() {
            None
        } else {
            let Some(change) = file_change(&file, &command, run) else {
                continue;
            };
            if !change.changes() {
                change.show(run);
                plan.separate.push(change);
                continue;
            }
            Some(change)
        };
        let existing = change.as_ref().is_some_and(|c| c.old.is_some());
        let action = if o.profiles == Profiles::Auto {
            if existing {
                Profiles::Separate
            } else {
                Profiles::Symlink
            }
        } else if o.profiles == Profiles::Ask {
            let name = if o.interactive() {
                let profile = file
                    .strip_prefix(o.t3_dir.join("userdata/providers/antigravity"))
                    .ok()
                    .and_then(|path| path.components().next());
                match profile {
                    Some(id) => format!(
                        "T3 profile {} · hooks.json",
                        id.as_os_str().to_string_lossy()
                    ),
                    None => brief(&file.to_string_lossy()),
                }
            } else {
                file.display().to_string()
            };
            let destination = if o.interactive() {
                brief(&main.to_string_lossy())
            } else {
                main.display().to_string()
            };
            let (question, choices) = if let Some(target) = &broken {
                (
                    format!(
                        "{name} is a broken link to {}. Relink to {destination} and share all hooks and edits both ways?",
                        target.display()
                    ),
                    &[("Skip", Profiles::Skip), ("Repair link", Profiles::Symlink)][..],
                )
            } else if existing {
                (
                    if file.is_symlink() {
                        format!(
                            "{name} already exists. Add Berth to {} and keep existing hooks?",
                            real_path(&file).display()
                        )
                    } else {
                        format!("{name} already exists. Add Berth and keep existing hooks?")
                    },
                    &[
                        ("Skip", Profiles::Skip),
                        ("Update hooks", Profiles::Separate),
                    ][..],
                )
            } else {
                (
                    format!(
                        "{name} is missing. Linking to {destination} (recommended) shares all hooks and future edits both ways."
                    ),
                    &[
                        ("Link to main hooks", Profiles::Symlink),
                        ("Create separate file", Profiles::Separate),
                        ("Skip", Profiles::Skip),
                    ][..],
                )
            };
            if !o.interactive() {
                let policies = if broken.is_some() {
                    "symlink|auto|skip"
                } else if existing {
                    "separate|auto|skip"
                } else {
                    "symlink|separate|auto|skip"
                };
                let message = format!("{question} Pass --agy-profiles={policies}.");
                if o.dry_run {
                    run.say("antigravity", "pending", message);
                } else {
                    run.problem("antigravity", message);
                }
                continue;
            }
            menu::choose(&question, choices)?
        } else {
            o.profiles
        };
        match action {
            Profiles::Symlink if !existing => {
                // A user who only runs agy inside T3 may not have a Gemini directory yet.
                if !main_planned {
                    main_planned = true;
                    plan.main = file_change(&main, &command, run).inspect(|c| c.show(run));
                }
                if plan.main.is_none() {
                    run.problem(
                        "antigravity",
                        format!("{} needs a valid main hooks.json", file.display()),
                    );
                    continue;
                }
                run.say(
                    "antigravity",
                    "symlink",
                    format!("{} -> {}", file.display(), main.display()),
                );
                plan.links.push(Link {
                    path: file,
                    target: main.clone(),
                    broken,
                });
            }
            Profiles::Separate if let Some(change) = change => {
                change.show(run);
                plan.separate.push(change);
            }
            Profiles::Skip => run.say("antigravity", "skip", file.display()),
            Profiles::Symlink => run.problem(
                "antigravity",
                format!(
                    "{} cannot be replaced by --agy-profiles=symlink; pass --agy-profiles=separate or --agy-profiles=auto",
                    file.display()
                ),
            ),
            _ => run.problem(
                "antigravity",
                format!(
                    "{} cannot be replaced by --agy-profiles=separate; pass --agy-profiles=symlink or --agy-profiles=auto",
                    file.display()
                ),
            ),
        }
    }
    Ok(plan)
}

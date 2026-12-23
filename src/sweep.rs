//! `git cow cleanup` and `git cow tree`: the plan, the question and the output around
//! `git_cow::cleanup`, which does the judging and the removing

use std::io::{self, BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};

use git_cow::cleanup::{self, Action, Done, Item, Keep, Options, State};

use crate::{other, say};

// One tab separated line: what happens, how far the work landed, the branch, the worktree path
fn line(item: &Item) -> String {
    let verb = match (item.action(), item.path()) {
        (Action::Remove, Some(_)) if item.discards_changes() => {
            "remove (discards changes)".to_string()
        }
        (Action::Remove, Some(_)) if item.deletes_branch() || item.branch().is_none() => {
            "remove".to_string()
        }
        (Action::Remove, Some(_)) => "remove (keeps branch)".to_string(),
        (Action::Remove, None) => "delete".to_string(),
        (Action::Keep(Keep::NotLanded), _) => "keep".to_string(),
        (Action::Keep(why), _) => format!("keep ({why})"),
        _ => "keep".to_string(),
    };
    let branch = item.branch().unwrap_or("(detached)");
    let path = item
        .path()
        .map_or_else(String::new, |p| p.display().to_string());
    format!("{verb}\t{}\t{branch}\t{path}", item.state().label())
        .trim_end()
        .to_string()
}

fn short(oid: &str) -> &str {
    oid.get(..12).unwrap_or(oid)
}

struct Mode {
    dry_run: bool,
    yes: bool,
}

fn confirm(mode: &Mode) -> io::Result<bool> {
    if mode.dry_run {
        return Ok(false);
    }
    if mode.yes {
        return Ok(true);
    }
    if !io::stdin().is_terminal() {
        say("pass --yes to remove them");
        return Ok(false);
    }
    write!(io::stdout(), "remove them? [y/N] ")?;
    io::stdout().flush()?;
    let mut answer = String::new();
    io::stdin().lock().read_line(&mut answer)?;
    Ok(matches!(answer.trim(), "y" | "Y" | "yes"))
}

fn warn_without_squash_check() {
    if !cleanup::squash_check_works() {
        eprintln!(
            "git-cow: this git is older than 2.40, so squash-merged branches show as active and stay"
        );
    }
}

/// "1 worktree and 2 branches", leaving out a count of zero
fn counts(worktrees: usize, branches: usize) -> String {
    let count = |n: usize, one: &str, many: &str| match n {
        0 => None,
        1 => Some(format!("1 {one}")),
        _ => Some(format!("{n} {many}")),
    };
    let parts: Vec<String> = [
        count(worktrees, "worktree", "worktrees"),
        count(branches, "branch", "branches"),
    ]
    .into_iter()
    .flatten()
    .collect();
    parts.join(" and ")
}

/// Remove worktrees and delete local branches whose work is in the base, after showing the plan
pub(crate) fn cleanup(args: &[String]) -> io::Result<()> {
    let mut mode = Mode {
        dry_run: false,
        yes: false,
    };
    let mut opts = Options::default();
    for a in args {
        match a.as_str() {
            "-n" | "--dry-run" => mode.dry_run = true,
            "-y" | "--yes" => mode.yes = true,
            "-f" | "--force" => opts.force = true,
            s if s.starts_with('-') => return Err(other(format!("unknown option {s}"))),
            s if opts.base.is_none() => opts.base = Some(s.to_string()),
            _ => return Err(other("give at most one branch to compare with".into())),
        }
    }
    warn_without_squash_check();
    let plan = cleanup::plan(&std::env::current_dir()?, &opts)?;
    for item in plan.items() {
        say(&line(item));
    }
    let removals: Vec<&Item> = plan
        .items()
        .iter()
        .filter(|i| matches!(i.action(), Action::Remove))
        .collect();
    let base = format!("{} ({})", plan.base().name, short(&plan.base().oid));
    if removals.is_empty() {
        say(&format!("nothing to clean up against {base}"));
        return Ok(());
    }
    let worktrees = removals.iter().filter(|i| i.path().is_some()).count();
    let branches = removals.iter().filter(|i| i.deletes_branch()).count();
    say(&format!(
        "{} to remove, already merged or squashed into {base}",
        counts(worktrees, branches)
    ));
    if !confirm(&mode)? {
        return Ok(());
    }
    let mut failed = 0;
    for done in cleanup::execute(&plan) {
        match done {
            Done::Removed(path) => say(&format!("removed {}", path.display())),
            Done::Deleted {
                branch,
                oid,
                backup,
            } => say(&format!(
                "deleted {branch} (was {}, git branch {branch} {backup} restores it)",
                short(&oid)
            )),
            Done::Failed { what, why } => {
                eprintln!("git-cow: kept {what}: {why}");
                failed += 1;
            }
            _ => {}
        }
    }
    if failed > 0 {
        return Err(other(format!("{failed} could not be removed")));
    }
    Ok(())
}

// Repositories at or below `dir`, not looking inside one or inside hidden and build folders.
// Fails when `dir` cannot be read, and skips a folder below it that cannot
fn repositories(dir: &Path) -> io::Result<Vec<PathBuf>> {
    let mut found = Vec::new();
    let mut stack = vec![(dir.to_path_buf(), 0)];
    while let Some((d, depth)) = stack.pop() {
        let bare =
            d.join("HEAD").is_file() && d.join("objects").is_dir() && d.join("refs").is_dir();
        if d.join(".git").is_dir() || bare {
            found.push(d);
            continue;
        }
        if depth == 4 {
            continue;
        }
        let entries = match std::fs::read_dir(&d) {
            Ok(entries) => entries,
            Err(e) if depth == 0 => return Err(e),
            Err(_) => continue,
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            let is_dir = entry.file_type().is_ok_and(|t| t.is_dir());
            if is_dir && !name.starts_with('.') && name != "node_modules" && name != "target" {
                stack.push((entry.path(), depth + 1));
            }
        }
    }
    found.sort();
    Ok(found)
}

/// List the worktrees of every repository at or below a folder, with how far their work landed
pub(crate) fn tree(args: &[String]) -> io::Result<()> {
    let dir = match args {
        [] => std::env::current_dir()?,
        [d] if !d.starts_with('-') => PathBuf::from(d),
        _ => return Err(other("give one folder".into())),
    };
    // Git for Windows does not accept the verbatim paths returned by canonicalize
    #[cfg(windows)]
    let dir = std::path::absolute(dir)?;
    #[cfg(not(windows))]
    let dir = std::fs::canonicalize(dir)?;
    let repositories = repositories(&dir)?;
    warn_without_squash_check();
    for repo in repositories {
        let Ok(worktrees) = cleanup::survey(&repo) else {
            continue;
        };
        if worktrees.is_empty() {
            continue;
        }
        let landed = worktrees
            .iter()
            .filter(|w| w.state.is_some_and(State::landed))
            .count();
        let n = worktrees.len();
        let noun = if n == 1 { "worktree" } else { "worktrees" };
        say(&format!(
            "{}  ({n} {noun}, {landed} merged or squashed)",
            repo.display()
        ));
        for wt in worktrees {
            let label = wt.state.map_or("?", State::label);
            let branch = wt.branch.as_deref().unwrap_or("(detached)");
            say(&format!("  {label}\t{branch}\t{}", wt.path.display()));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_leave_out_zero() {
        assert_eq!(counts(0, 1), "1 branch");
        assert_eq!(counts(1, 0), "1 worktree");
        assert_eq!(counts(1, 13), "1 worktree and 13 branches");
        assert_eq!(counts(2, 2), "2 worktrees and 2 branches");
    }
}

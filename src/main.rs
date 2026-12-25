//! The `git cow` command line
#![expect(clippy::print_stderr, reason = "a CLI talks on stderr")]

use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};

use git_cow::BranchBefore;
use git_cow::cleanup::is_extra_checkout;

mod sweep;

const USAGE: &str = "usage: git cow add [<git worktree add options>] [<path>] [<commit-ish>]
       git cow remove [--warm] [--delete-branch] [-f] <worktree>   (or rm)
       git cow list | lock | unlock | move | prune | repair [<args>]
       git cow warm <worktree>
       git cow cleanup [-n] [--yes] [--force] [<branch>]
       git cow tree [<folder>]
       git cow share [--global] [<dir>...]

add     git worktree add, as a copy-on-write clone of the extra checkout. It takes the same options
        and prints the same. --orphan, --no-checkout and a place that cannot clone give a plain
        worktree. Without <path> it goes to <root>/<repo>/<last part of the -b or -B branch name>,
        <root> being the cow.root setting (default ~/.worktrees). -f also replaces an extra
        checkout path that holds files outside git. Never a checkout
remove  git worktree remove. --warm first gives its build output to the extra checkout.
        --delete-branch then deletes its branch with git branch -d, which keeps an unmerged one.
        Never removes the extra checkout or your main checkout
list, lock, unlock, move, prune, repair
        run git worktree with the same arguments. move never moves the extra checkout
warm    gives a worktree's gitignored directories to the extra checkout, run it after a merge
cleanup removes worktrees and deletes branches whose work is in <branch> (default origin/HEAD),
        merged or squash-merged, after showing the plan. -n only shows it, --yes skips the
        question, --force also removes worktrees with changes. Locked worktrees stay
tree    lists the worktrees of every repository in <folder>, and how far their work landed
share   lists the hidden directories shared with every worktree, or adds to them in git config.
        Ignored directories are shared, but a hidden one only when listed, the rest is tool config

git config ({repo} in a path is replaced by the repository's name):
  cow.root          where worktrees go when <path> is left out (default ~/.worktrees)
  cow.base          where the extra checkout lives (default <worktree's parent>/.git-cow/<repo>)
  cow.share         a hidden directory to share on top of the built-in caches, one per entry
  cow.warmInterval  how often add refreshes the extra checkout from your checkout: 0, 30m, 1h, never (default 1h)
GIT_COW=0 disables cloning";

const ADD_OPTIONS: &str = "git cow add [<options>] [<path>] [<commit-ish>]
--
f,force force
b= branch
B= branch
orphan orphan
d,detach detach
checkout checkout
lock lock
reason= reason
q,quiet quiet
track track
guess-remote guess-remote
relative-paths relative-paths
";

const MOVE_OPTIONS: &str = "git cow move [-f] <worktree> <new-path>
--
f,force force
relative-paths relative-paths
";

const REMOVE_OPTIONS: &str = "git cow remove [--warm] [--delete-branch] [-f] <worktree>
--
f,force force
warm warm
delete-branch delete-branch
";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let rest = args.get(1..).unwrap_or_default();
    let res = match args.first().map(String::as_str) {
        Some("add") => return add(rest),
        Some(sub @ ("list" | "lock" | "unlock" | "prune" | "repair")) => {
            return forward(sub, rest);
        }
        Some("move") => relocate(rest),
        Some("remove" | "rm") => remove(rest),
        Some("warm") if args.len() == 2 => warm(Path::new(&args[1])).map(|()| ExitCode::SUCCESS),
        Some("share") => share(rest).map(|()| ExitCode::SUCCESS),
        Some("cleanup") => sweep::cleanup(rest).map(|()| ExitCode::SUCCESS),
        Some("tree") => sweep::tree(rest).map(|()| ExitCode::SUCCESS),
        _ => return usage(),
    };
    match res {
        Ok(code) => code,
        Err(e) => {
            eprintln!("git-cow: {e}");
            ExitCode::FAILURE
        }
    }
}

pub(crate) fn say(line: &str) {
    let _ = writeln!(io::stdout(), "{line}");
}

fn usage() -> ExitCode {
    eprintln!("{USAGE}");
    ExitCode::from(2)
}

fn other(msg: String) -> io::Error {
    io::Error::other(msg)
}

fn share(args: &[String]) -> io::Result<()> {
    let repo = std::env::current_dir()?;
    let global = args.iter().any(|a| a == "--global");
    let have = git_cow::Options::from_repo(&repo).share;
    for d in args.iter().filter(|a| *a != "--global") {
        if !d.starts_with('.') || d.contains('/') {
            return Err(other(format!(
                "{d}: give a hidden directory name like .venv, other ignored directories are shared already"
            )));
        }
        if have.iter().any(|h| h == d) {
            continue;
        }
        let scope = if global { "--global" } else { "--local" };
        git_cow::git(&repo, &["config", scope, "--add", "cow.share", d])?;
    }
    for d in git_cow::Options::from_repo(&repo).share {
        say(&d);
    }
    Ok(())
}

fn template_for(repo: &Path, wt: &Path) -> io::Result<PathBuf> {
    // cow.template is the 0.1 name
    if let Some(t) = git_cow::config_path(repo, "cow.base")
        .or_else(|| git_cow::config_path(repo, "cow.template"))
    {
        return Ok(t);
    }
    let parent = wt.parent().unwrap_or(Path::new("."));
    Ok(parent.join(".git-cow").join(git_cow::repo_name(repo)?))
}

fn parsed(spec: &str, args: &[String]) -> Option<Vec<String>> {
    let mut child = Command::new("git")
        .args(["rev-parse", "--parseopt", "--"])
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    child.stdin.take()?.write_all(spec.as_bytes()).ok()?;
    let out = child.wait_with_output().ok()?;
    let printed = String::from_utf8(out.stdout).ok()?;
    let words = printed.strip_prefix("set -- ")?;
    out.status
        .success()
        .then(|| shell_words(words.trim_end_matches('\n')))
}

fn shell_words(line: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut quoted = false;
    let mut started = false;
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match c {
            '\'' => {
                quoted = !quoted;
                started = true;
            }
            '\\' if !quoted => {
                word.extend(chars.next());
                started = true;
            }
            ' ' if !quoted => {
                if started {
                    words.push(std::mem::take(&mut word));
                }
                started = false;
            }
            c => {
                word.push(c);
                started = true;
            }
        }
    }
    if started {
        words.push(word);
    }
    words
}

#[expect(
    clippy::too_many_lines,
    reason = "one add, from its arguments to the fallback, read top to bottom"
)]
fn add(args: &[String]) -> ExitCode {
    let repo = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let Some(words) = parsed(ADD_OPTIONS, args) else {
        return forward("add", args);
    };
    let mut opts = git_cow::Options {
        quiet: false,
        ..git_cow::Options::from_repo(&repo)
    };
    let mut created = None;
    let mut moved = None;
    let mut checkout = true;
    let mut orphan = false;
    let mut it = words.iter();
    while let Some(w) = it.next() {
        match w.as_str() {
            "--" => break,
            "-f" => opts.force = opts.force.saturating_add(1),
            "--no-force" => opts.force = 0,
            "-b" => created = it.next(),
            "-B" => moved = it.next(),
            "--checkout" => checkout = true,
            "--no-checkout" => checkout = false,
            "--orphan" => orphan = true,
            "--no-orphan" => orphan = false,
            other => {
                match other {
                    "-q" => opts.quiet = true,
                    "--no-quiet" => opts.quiet = false,
                    _ => {}
                }
                opts.git_args.push(w.clone());
                if other == "--reason" {
                    opts.git_args.extend(it.next().cloned());
                }
            }
        }
    }
    let mut rest: Vec<String> = it.cloned().collect();
    if rest.len() > 2 || (created.is_some() && moved.is_some()) {
        return forward("add", args);
    }
    let mut git_args = words[..words.len() - rest.len()].to_vec();
    opts.reset_branch = moved.is_some();
    let new_branch = moved.or(created).map(String::as_str);
    if rest.is_empty() {
        let (Some(b), Ok(name)) = (new_branch, git_cow::repo_name(&repo)) else {
            return usage();
        };
        let leaf = b.rsplit('/').next().unwrap_or(b);
        let path = match git_cow::git(&repo, &["config", "--get", "cow.root"]) {
            // a root with {repo} already names the repository's folder
            Ok(r) if r.contains("{repo}") => git_cow::config_path(&repo, "cow.root")
                .unwrap_or_default()
                .join(leaf),
            _ => git_cow::config_path(&repo, "cow.root")
                .unwrap_or_else(|| std::env::home_dir().unwrap_or_default().join(".worktrees"))
                .join(name)
                .join(leaf),
        };
        rest.push(path.to_string_lossy().into_owned());
    }
    // what git worktree add gets if cloning is off or fails, with the path filled in
    git_args.extend(rest.iter().cloned());
    let commitish = rest.get(1).map(String::as_str);
    let fallback = |why: &str| {
        let before = BranchBefore::of(&repo, Path::new(&rest[0]), new_branch, commitish, &opts);
        let code = forward("add", &git_args);
        if code == ExitCode::SUCCESS {
            if !opts.quiet || why.starts_with("warning") {
                eprintln!("git-cow: {why}, using git worktree add");
            }
        } else if let Some(b) = &before
            && code != ExitCode::from(255)
        {
            b.restore(&repo);
        }
        code
    };
    if orphan || !checkout {
        return fallback("an option git-cow does not handle");
    }
    if std::env::var("GIT_COW").is_ok_and(|v| v == "0") {
        return fallback("GIT_COW=0");
    }

    let res = std::path::absolute(&rest[0]).and_then(|wt| {
        let template = template_for(&repo, &wt)?;
        // the template follows the default branch, where most worktrees start from
        let start = if git_cow::git(&repo, &["rev-parse", "--verify", "-q", "origin/HEAD"]).is_ok()
        {
            "origin/HEAD"
        } else {
            "HEAD"
        };
        git_cow::add_with(&repo, &template, start, &wt, new_branch, commitish, &opts)
    });
    match res {
        Ok(()) => {
            let hook = git_cow::post_checkout(&repo, Path::new(&rest[0]));
            ExitCode::from(u8::try_from(hook).unwrap_or(1))
        }
        // a path git-cow leaves alone needs the user, any clone error still makes the worktree
        Err(e) if git_cow::is_refused(&e) => {
            let inner = e.get_ref();
            if let Some(failed) = inner.and_then(|i| i.downcast_ref::<git_cow::BranchFailed>()) {
                eprint!("{}", failed.0);
                return ExitCode::from(255);
            }
            let hint = match inner.and_then(|i| i.downcast_ref::<git_cow::Foreign>()) {
                Some(git_cow::Foreign::Files(_)) => ". Run git cow add --force to replace it",
                Some(_) => ". Set cow.base to another path",
                None => "",
            };
            eprintln!("git-cow: {e}{hint}");
            ExitCode::FAILURE
        }
        Err(e) if git_cow::is_unsupported(&e) => fallback(&e.to_string()),
        Err(e) => fallback(&format!(
            "warning: cloning failed ({e}), so this worktree is not a copy-on-write clone"
        )),
    }
}

fn forward(sub: &str, args: &[String]) -> ExitCode {
    let mut git = Command::new("git");
    for var in git_cow::REPO_ENV {
        git.env_remove(var);
    }
    match git.args(["worktree", sub]).args(args).status() {
        Ok(status) => status
            .code()
            .and_then(|code| u8::try_from(code).ok())
            .map_or(ExitCode::FAILURE, ExitCode::from),
        Err(e) => {
            eprintln!("git-cow: git: {e}");
            ExitCode::FAILURE
        }
    }
}

fn worktrees(repo: &Path) -> io::Result<Vec<PathBuf>> {
    let out = git_cow::git(repo, &["worktree", "list", "--porcelain"])?;
    let mut list = Vec::new();
    for line in out.lines() {
        if let Some(p) = line.strip_prefix("worktree ") {
            list.push(PathBuf::from(p));
        }
    }
    Ok(list)
}

fn branch_of(repo: &Path, wt: &Path) -> io::Result<Option<String>> {
    let out = git_cow::git(repo, &["worktree", "list", "--porcelain"])?;
    let mut here = false;
    for line in out.lines() {
        if let Some(p) = line.strip_prefix("worktree ") {
            here = Path::new(p) == wt;
        } else if here && let Some(b) = line.strip_prefix("branch refs/heads/") {
            return Ok(Some(b.to_string()));
        }
    }
    Ok(None)
}

fn real(path: &Path) -> PathBuf {
    let path = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    if let Ok(real) = std::fs::canonicalize(&path) {
        return real;
    }
    match (path.parent().map(std::fs::canonicalize), path.file_name()) {
        (Some(Ok(dir)), Some(name)) => dir.join(name),
        _ => path,
    }
}

fn target(repo: &Path, arg: &str, verb: &str) -> io::Result<(PathBuf, bool)> {
    let all = worktrees(repo)?;
    let mut ending = all.iter().filter(|p| {
        p.to_string_lossy()
            .strip_suffix(arg)
            .is_some_and(|head| head.is_empty() || head.ends_with(std::path::is_separator))
    });
    let listed = if let (Some(p), None) = (ending.next(), ending.next()) {
        Some(p)
    } else {
        let wanted = real(Path::new(arg));
        all.iter().find(|p| real(p) == wanted)
    };
    let wt = match listed {
        Some(p) => p.clone(),
        None => std::path::absolute(arg)?,
    };
    if is_extra_checkout(repo, &wt) {
        return Err(other(format!(
            "{} is the git-cow extra checkout, not {verb}",
            wt.display()
        )));
    }
    Ok((wt, listed.is_some()))
}

fn relocate(args: &[String]) -> io::Result<ExitCode> {
    let repo = std::env::current_dir()?;
    let Some(mut words) = parsed(MOVE_OPTIONS, args) else {
        return Ok(forward("move", args));
    };
    let split = words.iter().position(|w| w == "--").unwrap_or(words.len());
    if let Some(arg) = words.get_mut(split + 1) {
        let (wt, _) = target(&repo, arg, "moved")?;
        *arg = wt.to_string_lossy().into_owned();
    }
    Ok(forward("move", &words))
}

fn remove(args: &[String]) -> io::Result<ExitCode> {
    let repo = std::env::current_dir()?;
    let words = parsed(REMOVE_OPTIONS, args).unwrap_or_default();
    let split = words.iter().position(|w| w == "--").unwrap_or(words.len());
    let [path] = words.get(split + 1..).unwrap_or_default() else {
        let rest: Vec<String> = args
            .iter()
            .filter(|a| *a != "--warm" && *a != "--delete-branch")
            .cloned()
            .collect();
        return Ok(forward("remove", &rest));
    };
    let mut warm_first = false;
    let mut delete_branch = false;
    let mut pass = Vec::new();
    for w in &words[..split] {
        match w.as_str() {
            "--warm" => warm_first = true,
            "--no-warm" => warm_first = false,
            "--delete-branch" => delete_branch = true,
            "--no-delete-branch" => delete_branch = false,
            _ => pass.push(w.clone()),
        }
    }
    let (wt, listed) = target(&repo, path, "removed")?;
    if warm_first {
        if !listed || !wt.exists() {
            return Err(other(format!(
                "{} has no files to warm the extra checkout with",
                wt.display()
            )));
        }
        warm_into(&wt, &template_for(&repo, &wt)?, &repo)?;
    }
    let branch = if delete_branch {
        branch_of(&repo, &wt)?
    } else {
        None
    };
    pass.push(wt.to_string_lossy().into_owned());
    let code = forward("remove", &pass);
    if code == ExitCode::SUCCESS
        && let Some(b) = branch
        && let Err(e) = git_cow::git(&repo, &["branch", "-d", &b])
    {
        eprintln!("git-cow: kept branch {b}: {e}");
    }
    Ok(code)
}

fn warm_into(wt: &Path, template: &Path, repo: &Path) -> io::Result<()> {
    if !template.join(".git").exists() {
        return Err(other(format!(
            "no extra checkout at {}. git cow add makes one beside its worktrees, and cow.base names one place for all of them",
            template.display()
        )));
    }
    git_cow::warm_with(wt, template, &git_cow::Options::from_repo(repo))
}

fn warm(wt: &Path) -> io::Result<()> {
    let wt = std::path::absolute(wt)?;
    warm_into(&wt, &template_for(&wt, &wt)?, &wt)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shell_words_reads_what_parseopt_quotes() {
        assert_eq!(
            shell_words(r"-f -b 'it'\''s a b'\!'' --reason '' -- 'my path' 'c'"),
            [
                "-f",
                "-b",
                "it's a b!",
                "--reason",
                "",
                "--",
                "my path",
                "c"
            ]
        );
        assert_eq!(shell_words("--"), ["--"]);
    }
}

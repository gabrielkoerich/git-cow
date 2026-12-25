//! Git worktrees cloned from a per-repository template checkout, sharing disk blocks until written.
//! macOS uses clonefile(2), Linux uses `cp --reflink=always`, and Windows uses `ReFS` block cloning.

use std::collections::HashMap;
#[cfg(target_os = "macos")]
use std::ffi::{CString, c_char, c_int};
use std::fs::{self, File};
use std::io::{self, Write};
#[cfg(target_os = "macos")]
use std::os::unix::ffi::OsStrExt;
#[cfg(unix)]
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{LazyLock, Mutex, PoisonError};

pub mod cleanup;
#[cfg(windows)]
mod refs;
#[cfg(windows)]
use refs::{clone_into, clone_moved};

/// A path from git config `key` in `repo`, with `~/` and `{repo}` expanded
pub fn config_path(repo: &Path, key: &str) -> Option<PathBuf> {
    let v = git(repo, &["config", "--get", key]).ok()?;
    let v = match repo_name(repo) {
        Ok(name) => v.replace("{repo}", &name),
        Err(_) => v,
    };
    Some(match v.strip_prefix("~/") {
        Some(rest) => std::env::home_dir().unwrap_or_default().join(rest),
        None => PathBuf::from(v),
    })
}

/**
 * The repository's name: the folder of its main checkout, or a bare repository's name without
 * `.git`
 *
 * # Errors
 *
 * When `dir` is not in a repository
 **/
pub fn repo_name(dir: &Path) -> io::Result<String> {
    let common = git(
        dir,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )?;
    let common = Path::new(&common);
    let named = if common.file_name().is_some_and(|n| n == ".git") {
        common.parent().unwrap_or(common)
    } else {
        common
    };
    let name = named.file_name().unwrap_or_default().to_string_lossy();
    Ok(name.strip_suffix(".git").unwrap_or(&name).to_string())
}

/// Hidden directories that hold only build caches, so they are shared like any other ignored
/// directory. Every other path with a hidden component is tool or agent config and stays out
pub const DEFAULT_SHARE: &[&str] = &[
    ".uv-cache",
    ".next",
    ".turbo",
    ".nuxt",
    ".svelte-kit",
    ".parcel-cache",
    ".gradle",
    ".mypy_cache",
    ".ruff_cache",
    ".pytest_cache",
];

// Clone support per (source dir, destination dir), probed once per process
static PROBES: LazyLock<Mutex<HashMap<(PathBuf, PathBuf), bool>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn err(msg: String) -> io::Error {
    io::Error::other(msg)
}

/// What to share and how often to refresh the template from the checkout
#[derive(Clone, Debug)]
pub struct Options {
    /// Hidden directories shared like any other ignored directory
    pub share: Vec<String>,
    /// [`add_with`] and [`warm_if_due`] warm the template at most this often, zero means every time
    /// and `Duration::MAX` never
    pub warm_interval: std::time::Duration,
    /// How many times to pass `--force` to `git worktree add`, which counts it like `-f -f`. Any
    /// count also lets [`add_with`] replace [`Foreign::Files`], and never another kind
    pub force: u8,
    /// `git worktree add -B`: `new_branch` may exist, and moves to the worktree's commit
    pub reset_branch: bool,
    /// More options for `git worktree add`, such as `--detach`, `--lock` or `--track`. An add with
    /// `--orphan` fails, since a clone needs a commit
    pub git_args: Vec<String>,
    /// Hide what `git worktree add` prints, "Preparing worktree" on stderr and "HEAD is now at" on
    /// stdout. On by default
    pub quiet: bool,
    /// Run the `post-checkout` hook in the new worktree and ignore its exit status. Off by
    /// default. A caller that wants the status leaves this off and calls [`post_checkout`]
    pub hook: bool,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            share: DEFAULT_SHARE.iter().map(ToString::to_string).collect(),
            warm_interval: std::time::Duration::from_secs(3600),
            force: 0,
            reset_branch: false,
            git_args: Vec::new(),
            quiet: true,
            hook: false,
        }
    }
}

impl Options {
    /// The defaults plus every `cow.share` entry and `cow.warmInterval` from `repo`'s git config
    pub fn from_repo(repo: &Path) -> Options {
        let mut opts = Options::default();
        let extra = git(repo, &["config", "--get-all", "cow.share"]).unwrap_or_default();
        for d in extra.lines().map(str::trim).filter(|d| !d.is_empty()) {
            if !opts.share.iter().any(|l| l == d) {
                opts.share.push(d.to_string());
            }
        }
        if let Some(i) = git(repo, &["config", "--get", "cow.warmInterval"])
            .ok()
            .and_then(|v| parse_interval(&v))
        {
            opts.warm_interval = i;
        }
        opts
    }
}

// "0", "90" (seconds), "30m", "1h", "never"
fn parse_interval(v: &str) -> Option<std::time::Duration> {
    let v = v.trim();
    if v == "never" {
        return Some(std::time::Duration::MAX);
    }
    let (n, unit) = match v.strip_suffix('h') {
        Some(n) => (n, 3600),
        None => match v.strip_suffix('m') {
            Some(n) => (n, 60),
            None => (v.strip_suffix('s').unwrap_or(v), 1),
        },
    };
    n.trim()
        .parse::<u64>()
        .ok()
        .map(|n| std::time::Duration::from_secs(n * unit))
}

// Clone `src`, a file or a whole directory, to `dst_dir/<its name>` in one call
#[cfg(target_os = "macos")]
fn clone_into(src: &Path, dst_dir: &Path) -> io::Result<()> {
    unsafe extern "C" {
        fn clonefile(src: *const c_char, dst: *const c_char, flags: u32) -> c_int;
    }
    const CLONE_NOFOLLOW: u32 = 1;
    let name = src
        .file_name()
        .ok_or_else(|| err(format!("{} has no name", src.display())))?;
    let s = CString::new(src.as_os_str().as_bytes()).map_err(io::Error::other)?;
    let d = CString::new(dst_dir.join(name).as_os_str().as_bytes()).map_err(io::Error::other)?;
    // SAFETY: both pointers come from CStrings that outlive the call, and clonefile only reads them
    if unsafe { clonefile(s.as_ptr(), d.as_ptr(), CLONE_NOFOLLOW) } != 0 {
        let e = io::Error::last_os_error();
        return Err(err(format!("clonefile {}: {e}", src.display())));
    }
    Ok(())
}

#[cfg(not(any(target_os = "macos", windows)))]
fn clone_into(src: &Path, dst_dir: &Path) -> io::Result<()> {
    // fails instead of copying when the volume cannot clone
    let out = Command::new("cp")
        .args(["-a", "--reflink=always"])
        .arg(src)
        .arg(dst_dir)
        .output()?;
    if !out.status.success() {
        return Err(err(format!(
            "cp {}: {}",
            src.display(),
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }
    Ok(())
}

/**
 * [`clone_into`] for a tree that then moves so `to` takes the place of `from`. Windows points a
 * junction inside `from` at its place under `to`, other systems copy links as they are
 **/
#[cfg(not(windows))]
fn clone_moved(src: &Path, dst_dir: &Path, _from: &Path, _to: &Path) -> io::Result<()> {
    clone_into(src, dst_dir)
}

/// Variables that point git at another repository or index than `-C` names, set by hooks or
/// `git --git-dir`. git-cow's own calls would read or rewrite the user's repository through them
pub const REPO_ENV: &[&str] = &[
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_COMMON_DIR",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_PREFIX",
];

/**
 * Runs git in `dir`, without [`REPO_ENV`], and returns its trimmed stdout
 *
 * # Errors
 *
 * When git cannot start, or exits with an error that holds its stderr
 **/
pub fn git(dir: &Path, args: &[&str]) -> io::Result<String> {
    let out = git_output(dir, args)?;
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

fn git_command() -> Command {
    let mut cmd = Command::new("git");
    for var in REPO_ENV {
        cmd.env_remove(var);
    }
    cmd
}

fn git_output(dir: &Path, args: &[&str]) -> io::Result<std::process::Output> {
    let out = git_command().arg("-C").arg(dir).args(args).output()?;
    if !out.status.success() {
        return Err(err(format!(
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }
    Ok(out)
}

fn report(out: &std::process::Output, opts: &Options) {
    if !opts.quiet {
        let _ = io::stderr().write_all(&out.stderr);
        let _ = io::stdout().write_all(&out.stdout);
    }
}

/// Runs the `post-checkout` hook in `wt` with the arguments `git worktree add` gives it after a
/// checkout, and returns the hook's exit status: 0 with no hook, and 0 on a git before 2.36, which
/// has no `git hook run` and says so on stderr. The hook comes from the hooks folder of `repo`, the
/// checkout the add runs in, and writes to stderr
pub fn post_checkout(repo: &Path, wt: &Path) -> i32 {
    let Ok(head) = git(wt, &["rev-parse", "HEAD"]) else {
        return 1;
    };
    let null = "0".repeat(head.len());
    let mut cmd = git_command();
    let hooks = ["rev-parse", "--path-format=absolute", "--git-path", "hooks"];
    if let Ok(dir) = git(repo, &hooks)
        && git(wt, &hooks).ok().as_ref() != Some(&dir)
    {
        cmd.arg("-c").arg(format!("core.hooksPath={dir}"));
    }
    let status = cmd
        .arg("-C")
        .arg(wt)
        .args(["hook", "run", "--ignore-missing", "post-checkout", "--"])
        .args([&null, &head, "1"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .status();
    let code = status.ok().and_then(|s| s.code()).unwrap_or(1);
    let has_hook = |cmds: String| cmds.lines().any(|cmd| cmd == "hook");
    if code != 0 && !git(wt, &["--list-cmds=main"]).is_ok_and(has_hook) {
        return 0;
    }
    code
}

/// Whether a file in `src_dir` clones into `dst_dir`: both on one volume that supports it.
/// Probed with one small file, since filesystem names miss mount options like XFS without reflink
pub fn can_clone(src_dir: &Path, dst_dir: &Path) -> bool {
    probe(src_dir, dst_dir).unwrap_or(false)
}

// `can_clone`, with an error when the probe file cannot be written, such as no permission or a
// full disk, since the user can fix that and the volume may clone fine
fn probe(src_dir: &Path, dst_dir: &Path) -> io::Result<bool> {
    let key = (src_dir.to_path_buf(), dst_dir.to_path_buf());
    // Held through the probe, since threads probing at once would share its file names
    // a panic elsewhere while holding it leaves only cached probe results, still valid
    let mut probes = PROBES.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(known) = probes.get(&key) {
        return Ok(*known);
    }
    let id = std::process::id();
    let src = src_dir.join(format!(".cow-probe-{id}"));
    let into = dst_dir.join(format!(".cow-probe-dir-{id}"));
    let res = fs::write(&src, b"x")
        .and_then(|()| fs::create_dir_all(&into))
        .map(|()| clone_into(&src, &into).is_ok());
    let _ = fs::remove_file(&src);
    let _ = fs::remove_dir_all(&into);
    if let Ok(ok) = res {
        probes.insert(key, ok);
    }
    res.map_err(|e| {
        err(format!(
            "cannot write in {} or {}: {e}",
            src_dir.display(),
            dst_dir.display()
        ))
    })
}

#[cfg(unix)]
fn same_volume(a: &fs::Metadata, b: &fs::Metadata) -> bool {
    a.dev() == b.dev()
}

#[cfg(not(unix))]
fn same_volume(_: &fs::Metadata, _: &fs::Metadata) -> bool {
    true
}

// Where to probe a checkout from: its git directory when that is on the checkout's volume, so the
// probe file never shows up in the working copy that editors and build tools watch
fn probe_dir(top: &Path) -> PathBuf {
    let inside = top.join(".git");
    let git_dir = if fs::symlink_metadata(&inside).is_ok_and(|m| m.is_dir()) {
        Some(inside)
    } else if cfg!(unix) {
        // a linked worktree keeps its git directory in the main checkout, maybe on another volume
        git(top, &["rev-parse", "--absolute-git-dir"])
            .ok()
            .map(PathBuf::from)
    } else {
        None
    };
    match (git_dir, fs::metadata(top)) {
        (Some(g), Ok(t)) if fs::metadata(&g).is_ok_and(|m| m.is_dir() && same_volume(&m, &t)) => g,
        _ => top.to_path_buf(),
    }
}

// A file next to the template, `.<name>.<ext>`
fn beside(template: &Path, ext: &str) -> PathBuf {
    let name = template.file_name().unwrap_or_default().to_string_lossy();
    template.with_file_name(format!(".{name}.{ext}"))
}

// Held while a template changes, so a clone never sees it half updated, across processes too
fn lock_template(template: &Path) -> io::Result<File> {
    let file = File::options()
        .write(true)
        .create(true)
        .truncate(false)
        .open(beside(template, "lock"))?;
    file.lock()?;
    Ok(file)
}

fn real(dir: &Path, args: &[&str]) -> Option<PathBuf> {
    git(dir, args).ok().and_then(|p| fs::canonicalize(p).ok())
}

fn remove_any(path: &Path) {
    #[cfg(windows)]
    use std::os::windows::fs::FileTypeExt;

    match fs::symlink_metadata(path) {
        // Windows directory symlinks and junctions are links, not ordinary directories
        #[cfg(windows)]
        Ok(m) if m.file_type().is_symlink_dir() => {
            let _ = fs::remove_dir(path);
        }
        Ok(m) if m.is_dir() => {
            let _ = fs::remove_dir_all(path);
        }
        Ok(_) => {
            let _ = fs::remove_file(path);
        }
        Err(_) => {}
    }
}

// Move `template` aside, then delete it, so a delete cut short never leaves files at its path
fn discard(template: &Path) {
    let aside = beside(template, "trash");
    remove_any(&aside);
    if fs::rename(template, &aside).is_ok() {
        remove_any(&aside);
    } else {
        remove_any(template);
    }
}

// Every git-cow version takes this lock before it makes a template, so a path with the lock
// beside it holds what is left of git-cow's own template
fn made_by_git_cow(template: &Path) -> bool {
    beside(template, "lock").exists()
}

/**
 * A template path that is not a git-cow extra checkout, inside the `io::Error` that [`add_with`],
 * [`warm_with`] and [`remove_template`] return. They leave it alone, and only [`Options::force`]
 * in [`add_with`] replaces [`Foreign::Files`]. The message names the path, the advice is the caller's
 **/
#[derive(Debug)]
#[non_exhaustive]
pub enum Foreign {
    /// A file, or a directory with files outside git
    Files(PathBuf),
    /// A main checkout, which git-cow would reset or delete
    Checkout(PathBuf),
    /// A worktree on this branch, while extra checkouts are always detached
    Branch(PathBuf, String),
    /// A git repository itself, bare or a `.git` directory
    Repository(PathBuf),
    /// A directory with files tracked by the checkout at the second path
    Inside(PathBuf, PathBuf),
    /// A worktree git cannot read, for this reason, that git-cow did not make
    Unreadable(PathBuf, String),
    /// A detached worktree with no git-cow lock beside it, or one in a rebase, merge or bisect
    Detached(PathBuf),
    /// A directory holding the checkout or repository at the second path
    Nested(PathBuf, PathBuf),
    /// The home folder, or a folder above it
    Home(PathBuf),
}

impl std::fmt::Display for Foreign {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let elsewhere = "so git-cow never uses it as its extra checkout";
        match self {
            Foreign::Files(p) => write!(
                f,
                "'{}' holds files and is not a git-cow extra checkout, so it is left alone",
                p.display()
            ),
            Foreign::Checkout(p) => write!(f, "'{}' is a main checkout, {elsewhere}", p.display()),
            Foreign::Branch(p, b) => write!(
                f,
                "'{}' is a worktree on branch {b}, {elsewhere}",
                p.display()
            ),
            Foreign::Repository(p) => {
                write!(f, "'{}' is a git repository, {elsewhere}", p.display())
            }
            Foreign::Inside(p, top) => write!(
                f,
                "'{}' holds files tracked by the checkout at '{}', {elsewhere}",
                p.display(),
                top.display()
            ),
            Foreign::Unreadable(p, why) => write!(
                f,
                "git cannot read the worktree at '{}' ({why}), {elsewhere}",
                p.display()
            ),
            Foreign::Detached(p) => write!(
                f,
                "'{}' is a worktree git-cow did not make or one in the middle of a rebase, merge or bisect, {elsewhere}",
                p.display()
            ),
            Foreign::Nested(p, inner) => write!(
                f,
                "'{}' holds the checkout or repository at '{}', {elsewhere}",
                p.display(),
                inner.display()
            ),
            Foreign::Home(p) => write!(
                f,
                "'{}' is or holds the home folder, {elsewhere}",
                p.display()
            ),
        }
    }
}

impl std::error::Error for Foreign {}

// What git-cow never made a template of. Templates are detached linked worktrees, of this or
// another repository with the same name
fn foreign(template: &Path) -> Option<Foreign> {
    let made = made_by_git_cow(template);
    let path = template.to_path_buf();
    if !occupied(template) {
        return None;
    }
    if template.join("HEAD").is_file()
        && template.join("objects").is_dir()
        && template.join("refs").is_dir()
    {
        return Some(Foreign::Repository(path));
    }
    let dot = template.join(".git");
    // a template's `.git` is always a file, and only an empty `.git` directory is no repository
    if dot.is_dir() && occupied(&dot) {
        return Some(Foreign::Checkout(path));
    }
    if dot.is_file() {
        let gitdir = git(template, &["rev-parse", "--absolute-git-dir"]);
        let common = real(
            template,
            &["rev-parse", "--path-format=absolute", "--git-common-dir"],
        );
        match (gitdir, common) {
            (Ok(gitdir), Some(common))
                if real(template, &["rev-parse", "--show-toplevel"])
                    == fs::canonicalize(template).ok() =>
            {
                if fs::canonicalize(&gitdir).ok().as_ref() == Some(&common) {
                    return Some(Foreign::Checkout(path));
                }
                if let Ok(b) = git(template, &["symbolic-ref", "-q", "--short", "HEAD"]) {
                    return Some(Foreign::Branch(path, b));
                }
                // a detached HEAD is git-cow's only with its lock, and never while a user is mid-rebase
                let busy = [
                    "rebase-merge",
                    "rebase-apply",
                    "MERGE_HEAD",
                    "BISECT_LOG",
                    "CHERRY_PICK_HEAD",
                    "REVERT_HEAD",
                    "sequencer",
                ]
                .iter()
                .any(|f| Path::new(&gitdir).join(f).exists());
                return (!made || busy).then_some(Foreign::Detached(path));
            }
            // what is left of git-cow's own template is rebuilt, as before
            (Err(_), _) if made => return None,
            (Err(e), _) => return Some(Foreign::Unreadable(path, e.to_string())),
            // a `.git` git reads as some other checkout's, so it is files inside that one
            _ => {}
        }
    }
    // before the scan, which would walk all of home
    let home = std::env::home_dir().and_then(|h| fs::canonicalize(h).ok());
    if let (Some(home), Ok(real)) = (home, fs::canonicalize(template))
        && home.starts_with(&real)
    {
        return Some(Foreign::Home(path));
    }
    if git(template, &["ls-files"]).is_ok_and(|o| !o.is_empty()) {
        let top = real(template, &["rev-parse", "--show-toplevel"]).unwrap_or_default();
        return Some(Foreign::Inside(path, top));
    }
    if let Some(inner) = nested_repository(template) {
        return Some(Foreign::Nested(path, inner));
    }
    // the lock outlives the template, so without a `.git` it proves nothing and --force decides
    Some(Foreign::Files(path))
}

// The first checkout or repository below `dir`, without following symlinks. An empty `.git`
// directory holds nothing, so it does not count
fn nested_repository(dir: &Path) -> Option<PathBuf> {
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(entries) = fs::read_dir(&d) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if entry.file_name() == ".git" && (kind.is_file() || occupied(&path)) {
                return Some(d);
            }
            if kind.is_dir() {
                if path.join("HEAD").is_file() && path.join("objects").is_dir() {
                    return Some(path);
                }
                stack.push(path);
            }
        }
    }
    None
}

// Create the template checkout, or move it to `start`
fn refresh_template(repo: &Path, template: &Path, start: &str) -> io::Result<()> {
    remove_any(&beside(template, "trash"));
    let no_folder = "core.hooksPath=/dev/null";
    let no_config = "hook.post-checkout.enabled=false";
    let checkout = [
        "-c", no_folder, "-c", no_config, "checkout", "--detach", "--force", start,
    ];
    if template.join(".git").exists() && git(template, &checkout).is_ok() {
        return Ok(());
    }
    discard(template);
    if clone_checkout(repo, template, start, &[]).is_ok() {
        return Ok(());
    }
    discard(template);
    git(
        repo,
        &[
            "-c",
            no_folder,
            "-c",
            no_config,
            "worktree",
            "add",
            "-f",
            "--detach",
            &template.to_string_lossy(),
            start,
        ],
    )?;
    Ok(())
}

// The `git clean -e` pattern for one directory, a gitignore pattern anchored at the top
fn keep_pattern(dir: &str) -> String {
    let mut pattern = String::from("/");
    for c in dir.chars() {
        if matches!(c, '\\' | '*' | '?' | '[' | ']') {
            pattern.push('\\');
        }
        pattern.push(c);
    }
    pattern.push('/');
    pattern
}

// Which of `dirs` the clone already holds as build output: a real directory inside `template`
// with no file its commit tracks
fn cloned_dirs(template: &Path, dirs: &[String]) -> Vec<String> {
    // More would not fit a command line, and the warm-up clones them again as before
    const MAX_ARGS: usize = 100_000;
    // On Windows the warm-up checks every junction of a directory, so it clones them all itself
    if cfg!(windows) {
        return Vec::new();
    }
    let Ok(root) = fs::canonicalize(template) else {
        return Vec::new();
    };
    let kept: Vec<String> = dirs
        .iter()
        .filter(|dir| {
            let dst = template.join(dir);
            fs::symlink_metadata(&dst).is_ok_and(|m| m.is_dir())
                && within(&root, &dst)
                && git(template, &["ls-files", "--", dir]).is_ok_and(|tracked| tracked.is_empty())
        })
        .cloned()
        .collect();
    if kept.iter().map(|d| d.len() + 24).sum::<usize>() > MAX_ARGS {
        return Vec::new();
    }
    kept
}

/**
 * Make the extra checkout by cloning the user's checkout, so only files that differ from `start`
 * take disk. Edits, untracked and ignored files are cleaned out, and the warm-up adds build output
 * back. The clone of a tracked folder brings the ignored directories inside it. Those named in
 * `keep` stay and are returned, so no one deletes them file by file to clone them again
 **/
fn clone_checkout(
    repo: &Path,
    template: &Path,
    start: &str,
    keep: &[String],
) -> io::Result<Vec<String>> {
    let top = PathBuf::from(git(repo, &["rev-parse", "--show-toplevel"])?);
    let parent = template
        .parent()
        .ok_or_else(|| err("template has no parent".into()))?;
    if !can_clone(&probe_dir(&top), parent) {
        return Err(err("checkout and template cannot share blocks".into()));
    }
    git(
        repo,
        &[
            "worktree",
            "add",
            "-f",
            "--no-checkout",
            "--detach",
            &template.to_string_lossy(),
            start,
        ],
    )?;
    for name in git(&top, &["ls-tree", "--name-only", "HEAD"])?.lines() {
        let src = top.join(name);
        if src.symlink_metadata().is_ok() {
            clone_into(&src, template)?;
        }
    }
    let src_git = git(&top, &["rev-parse", "--absolute-git-dir"])?;
    let tpl_git = git(template, &["rev-parse", "--absolute-git-dir"])?;
    fs::copy(
        Path::new(&src_git).join("index"),
        Path::new(&tpl_git).join("index"),
    )?;
    let _ = git(template, &["update-index", "-q", "--refresh"]);
    git(template, &["reset", "--hard", "-q"])?;
    let kept = cloned_dirs(template, keep);
    let patterns: Vec<String> = kept.iter().map(|d| keep_pattern(d)).collect();
    let mut clean = vec!["clean", "-fdxq"];
    for pattern in &patterns {
        clean.extend(["-e", pattern]);
    }
    if !kept.is_empty() && git(template, &clean).is_ok() {
        return Ok(kept);
    }
    // with nothing kept, or a clean the patterns broke, everything goes as it always did
    git(template, &["clean", "-fdxq"])?;
    Ok(Vec::new())
}

// Gitignored directories of a checkout at any depth, which hold whatever its tooling produced.
// A hidden component must be in `share`, anything else hidden is tool or agent config
fn ignored_dirs(src: &Path, share: &[String]) -> io::Result<Vec<String>> {
    let out = git(
        src,
        &[
            "ls-files",
            "--others",
            "--ignored",
            "--exclude-standard",
            "--directory",
        ],
    )?;
    Ok(out
        .lines()
        .filter_map(|l| l.strip_suffix('/'))
        .filter(|n| {
            !n.is_empty()
                && n.split('/')
                    .all(|c| !c.starts_with('.') || share.iter().any(|s| s == c))
        })
        .map(String::from)
        .collect())
}

// Whether `path`, or the nearest part of it that exists, resolves inside `root`
fn within(root: &Path, path: &Path) -> bool {
    path.ancestors()
        .skip(1)
        .find_map(|a| fs::canonicalize(a).ok())
        .is_some_and(|a| a.starts_with(root))
}

// `std::path::absolute` with `..` resolved by name, so `repo/..` is never a path git-cow deletes
fn absolute(path: &Path) -> io::Result<PathBuf> {
    let mut out = PathBuf::new();
    for c in std::path::absolute(path)?.components() {
        match c {
            std::path::Component::ParentDir => {
                out.pop();
            }
            std::path::Component::CurDir => {}
            c => out.push(c),
        }
    }
    Ok(out)
}

// Swap a clone of each ignored directory of `src` into the template. Loose ignored files stay
// out, so local secrets such as .env never reach a worktree
fn warm_template(src: &Path, template: &Path, share: &[String]) -> io::Result<()> {
    warm_dirs(src, template, &ignored_dirs(src, share)?)
}

// Swap a clone of each of `dirs`, ignored directories of `src`, into the template
fn warm_dirs(src: &Path, template: &Path, dirs: &[String]) -> io::Result<()> {
    let staging = beside(template, "warm");
    let root = fs::canonicalize(template)?;
    for dir in dirs {
        // A directory the template commit tracks is not build output
        if !git(template, &["ls-files", "--", dir])
            .unwrap_or_default()
            .is_empty()
        {
            continue;
        }
        let _ = fs::remove_dir_all(&staging);
        fs::create_dir_all(&staging)?;
        // One directory that cannot be cloned only costs that directory's sharing
        let _ = (|| {
            clone_moved(&src.join(dir), &staging, src, template)?;
            let dst = template.join(dir);
            // a tracked symlink on the way would lead the swap out of the template
            if !within(&root, &dst) {
                return Ok(());
            }
            let _ = fs::remove_dir_all(&dst);
            if let Some(parent) = dst.parent() {
                fs::create_dir_all(parent)?;
            }
            let base = Path::new(dir).file_name().unwrap_or_default();
            fs::rename(staging.join(base), dst)
        })();
        let _ = fs::remove_dir_all(&staging);
    }
    Ok(())
}

/**
 * Refresh an existing `template` with the gitignored directories of `src`, a checkout or a
 * worktree whose work merged. Shares the hidden directories in [`DEFAULT_SHARE`]
 *
 * # Errors
 *
 * As [`warm_with`]
 **/
pub fn warm(src: &Path, template: &Path) -> io::Result<()> {
    warm_with(src, template, &Options::default())
}

/**
 * [`warm`] with your own [`Options`]. It always warms, the interval only applies to [`add_with`]
 * and [`warm_if_due`]
 *
 * # Errors
 *
 * When `template` is no extra checkout or is [`Foreign`], or its lock or a git call fails
 **/
pub fn warm_with(src: &Path, template: &Path, opts: &Options) -> io::Result<()> {
    let template = &absolute(template)?;
    if !template.join(".git").exists() {
        return Err(err(format!("no template at {}", template.display())));
    }
    if let Some(f) = foreign(template) {
        return Err(io::Error::other(f));
    }
    let _lock = lock_template(template)?;
    warm_template(src, template, &opts.share)?;
    stamp(template)
}

/**
 * [`warm_with`] only when the last warm of `template` is older than [`Options::warm_interval`], as
 * [`add_with`] decides it, and returns whether it warmed. A warm deletes the template's old copy of
 * every gitignored directory file by file, so a caller that warms after each job calls this.
 * Every warm counts, also the one [`add_with`] does from the checkout. A caller that wants its
 * worktrees' build output passes `Duration::MAX` to [`add_with`], or that warm takes the turn
 *
 * # Errors
 *
 * As [`warm_with`]
 **/
pub fn warm_if_due(src: &Path, template: &Path, opts: &Options) -> io::Result<bool> {
    let template = &absolute(template)?;
    if !template.join(".git").exists() {
        return Err(err(format!("no template at {}", template.display())));
    }
    if let Some(f) = foreign(template) {
        return Err(io::Error::other(f));
    }
    // before the lock, so a caller never waits for another one's warm only to skip its own
    if !warm_due(template, opts.warm_interval) {
        return Ok(false);
    }
    let _lock = lock_template(template)?;
    if !warm_due(template, opts.warm_interval) {
        return Ok(false);
    }
    warm_template(src, template, &opts.share)?;
    stamp(template)?;
    Ok(true)
}

/**
 * Remove `template`, its registration in `repo`, and the lock, stamp and staging files next to it.
 * A path that is not an extra checkout git-cow made fails with [`Foreign`] and stays. Call it
 * only when no [`add`] or [`warm`] on this template can run: one waiting for the lock would get a
 * deleted file, and the next caller a new one
 *
 * # Errors
 *
 * When `template` is [`Foreign`], or `git worktree remove` or deleting a file fails
 **/
pub fn remove_template(repo: &Path, template: &Path) -> io::Result<()> {
    let template = &absolute(template)?;
    if template.parent().is_none_or(|p| !p.exists()) {
        return Ok(());
    }
    if let Some(f) = foreign(template) {
        return Err(io::Error::other(f));
    }
    let _lock = lock_template(template)?;
    let registered = template.join(".git").exists();
    let aside = beside(template, "trash");
    remove_any(&aside);
    // aside before git deletes it in place, so a delete cut short never leaves files at the path
    let moved = fs::rename(template, &aside).is_ok();
    if registered
        && let Err(e) = git(
            repo,
            &["worktree", "remove", "--force", &template.to_string_lossy()],
        )
    {
        if moved {
            let _ = fs::rename(&aside, template);
        }
        return Err(e);
    }
    remove_any(&aside);
    remove_any(template);
    let _ = fs::remove_dir_all(beside(template, "warm"));
    for ext in ["warmed", "lock"] {
        match fs::remove_file(beside(template, ext)) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
    }
    Ok(())
}

// Marks when the template was last warmed, so add_with can skip a warm-up it did recently
fn stamp_path(template: &Path) -> PathBuf {
    beside(template, "warmed")
}

fn stamp(template: &Path) -> io::Result<()> {
    let file = File::create(stamp_path(template))?;
    // ReFS keeps the old time when an empty file is written again, so the time is set too.
    // Only the file's owner may set it, and elsewhere the write already did
    let _ = file.set_modified(std::time::SystemTime::now());
    Ok(())
}

// Whether a warm is due: every time for a zero interval, never for `Duration::MAX`
fn warm_due(template: &Path, interval: std::time::Duration) -> bool {
    interval != std::time::Duration::MAX
        && (interval.is_zero() || !warmed_within(template, interval))
}

fn warmed_within(template: &Path, interval: std::time::Duration) -> bool {
    fs::metadata(stamp_path(template))
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.elapsed().ok())
        .is_some_and(|age| age < interval)
}

/// The error inside the [`io::ErrorKind::AlreadyExists`] that [`add_with`] returns for a `wt` that
/// exists and is not empty. Test for it with [`is_occupied`]
#[derive(Debug)]
pub struct Occupied(pub PathBuf);

impl std::fmt::Display for Occupied {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "'{}' already exists", self.0.display())
    }
}

impl std::error::Error for Occupied {}

/// Whether `e` is [`add_with`] refusing a `wt` that exists and is not empty, where a plain
/// `git worktree add` would fail too
pub fn is_occupied(e: &io::Error) -> bool {
    matches!(e.get_ref(), Some(inner) if inner.is::<Occupied>())
}

/// The error inside the `io::Error` when git-cow cannot clone here at all: the volume has no
/// clone support or the repository has submodules. Test for it with [`is_unsupported`]
#[derive(Debug)]
pub struct Unsupported(pub &'static str);

impl std::fmt::Display for Unsupported {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for Unsupported {}

/// Whether `e` is [`Unsupported`], where a plain `git worktree add` is expected. Any other clone
/// error also falls back in [`add_or_plain`], and a caller may warn that cloning failed
pub fn is_unsupported(e: &io::Error) -> bool {
    matches!(e.get_ref(), Some(inner) if inner.is::<Unsupported>())
}

/// The error inside the `io::Error` when git could not make or move the branch of an add, with what
/// git wrote to stderr. The branch stays as git left it, since it may be another add's, and a plain
/// `git worktree add` would fail on it too
#[derive(Debug)]
pub struct BranchFailed(pub String);

impl std::fmt::Display for BranchFailed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "git worktree add: {}", self.0.trim())
    }
}

impl std::error::Error for BranchFailed {}

/// Whether `e` is [`Occupied`] or [`Foreign`], a path git-cow leaves alone, or [`BranchFailed`]. A
/// plain `git worktree add` must not run instead, since the path or branch needs the user first
pub fn is_refused(e: &io::Error) -> bool {
    e.get_ref()
        .is_some_and(|i| i.is::<Occupied>() || i.is::<Foreign>() || i.is::<BranchFailed>())
}

/// The branch a `git worktree add` creates or, with [`Options::reset_branch`], moves, noted before
/// the add. git changes the branch before it checks the path, so a failed add calls
/// [`BranchBefore::restore`]. One that exits with 255 does not: git could not create or move the
/// branch, so a branch of that name is another add's
#[derive(Debug)]
pub struct BranchBefore {
    name: String,
    was: Option<String>,
}

impl BranchBefore {
    /// The branch an add with these arguments changes: `new_branch`, or without a commit-ish and
    /// `--detach` one named after `wt`. None for a branch that exists and stays where it is
    pub fn of(
        repo: &Path,
        wt: &Path,
        new_branch: Option<&str>,
        commitish: Option<&str>,
        opts: &Options,
    ) -> Option<BranchBefore> {
        let detach = ["-d", "--detach", "--no-detach"];
        let last = opts.git_args.iter().rfind(|a| detach.contains(&a.as_str()));
        let detached = last.is_some_and(|a| a != "--no-detach");
        let name = match (new_branch, commitish) {
            (Some(b), _) => b.to_string(),
            (None, None) if !detached => wt.file_name()?.to_string_lossy().into_owned(),
            _ => return None,
        };
        let name = git(repo, &["check-ref-format", "--branch", &name]).ok()?;
        let was = git(
            repo,
            &["rev-parse", "--verify", "-q", &format!("refs/heads/{name}")],
        )
        .ok();
        if was.is_some() && !(opts.reset_branch && new_branch.is_some()) {
            return None;
        }
        Some(BranchBefore { name, was })
    }

    /// Delete the branch the add created, or move a reset branch back to where it was. A branch
    /// some worktree has checked out stays as it is: the add made its worktree after all, and only
    /// its hook failed
    pub fn restore(&self, repo: &Path) {
        let head = format!("refs/heads/{}", self.name);
        let Some(oid) = &self.was else {
            let _ = git(repo, &["branch", "-D", &self.name]);
            return;
        };
        let used = git(repo, &["for-each-ref", "--format=%(worktreepath)", &head]);
        if used.is_ok_and(|path| path.is_empty()) {
            let _ = git(repo, &["update-ref", &head, oid]);
        }
    }
}

// Something git worktree add refuses: anything but a missing path or an empty directory
fn occupied(wt: &Path) -> bool {
    match fs::symlink_metadata(wt) {
        Err(_) => false,
        Ok(m) if m.is_dir() => fs::read_dir(wt).map_or(true, |mut d| d.next().is_some()),
        Ok(_) => true,
    }
}

// Fill `wt`, already a worktree with no files, from the template
fn populate(template: &Path, wt: &Path) -> io::Result<std::process::Output> {
    for entry in fs::read_dir(template)? {
        let entry = entry?;
        if entry.file_name() == ".git" {
            continue;
        }
        clone_into(&entry.path(), wt)?;
    }

    // The template index describes the cloned files. Refresh its stat data for the new inodes,
    // then reset only the files where the worktree's commit differs from the template's
    let tpl_git = git(template, &["rev-parse", "--absolute-git-dir"])?;
    let wt_git = git(wt, &["rev-parse", "--absolute-git-dir"])?;
    fs::copy(
        Path::new(&tpl_git).join("index"),
        Path::new(&wt_git).join("index"),
    )?;
    let _ = git(wt, &["update-index", "-q", "--refresh"]);
    git_output(wt, &["reset", "--hard"])
}

/**
 * Create `wt` by cloning `template`, refreshed to `template_start` and warmed from `repo` first.
 * `new_branch` and `commitish` are `git worktree add`'s. Like it, refuses a `wt` that exists and
 * is not empty, and on error removes only the worktree and branch this call created
 *
 * # Errors
 *
 * As [`add_with`]
 **/
pub fn add(
    repo: &Path,
    template: &Path,
    template_start: &str,
    wt: &Path,
    new_branch: Option<&str>,
    commitish: Option<&str>,
) -> io::Result<()> {
    add_with(
        repo,
        template,
        template_start,
        wt,
        new_branch,
        commitish,
        &Options::default(),
    )
}

/**
 * [`add`] with your own [`Options`]
 *
 * # Errors
 *
 * When `wt` is [`Occupied`], the template path is [`Foreign`], cloning is [`Unsupported`], or a git or file call fails. [`is_refused`] and [`is_unsupported`] tell them apart
 **/
pub fn add_with(
    repo: &Path,
    template: &Path,
    template_start: &str,
    wt: &Path,
    new_branch: Option<&str>,
    commitish: Option<&str>,
    opts: &Options,
) -> io::Result<()> {
    // git resolves a relative path against `repo` and the file calls against the current directory
    let wt = &absolute(wt)?;
    let template = &absolute(template)?;
    if occupied(wt) {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            Occupied(wt.clone()),
        ));
    }
    let wt_parent = wt
        .parent()
        .ok_or_else(|| err("worktree has no parent".into()))?;
    let tpl_parent = template
        .parent()
        .ok_or_else(|| err("template has no parent".into()))?;
    fs::create_dir_all(wt_parent)?;
    fs::create_dir_all(tpl_parent)?;
    if !probe(tpl_parent, wt_parent)? {
        return Err(io::Error::other(Unsupported("volume cannot clone files")));
    }

    // checked before the lock, so a refused path gets no lock file beside it
    let replace = match foreign(template) {
        Some(Foreign::Files(_)) if opts.force > 0 => true,
        Some(f) => return Err(io::Error::other(f)),
        None => false,
    };
    let _lock = lock_template(template)?;
    if replace {
        discard(template);
    }
    refresh_template(repo, template, template_start)?;
    if template.join(".gitmodules").exists() {
        // A cloned submodule `.git` file would point into the template's gitdir
        return Err(io::Error::other(Unsupported(
            "submodules are not supported",
        )));
    }
    // Re-cloning big caches on every add costs seconds, and a template an hour old only means a
    // little more rebuilding. Bare repositories have no ignored files, so nothing changes for them
    if warm_due(template, opts.warm_interval) {
        let _ = warm_template(repo, template, &opts.share);
        let _ = stamp(template);
    }

    // Only a branch this call creates or moves is put back on failure
    let before = BranchBefore::of(repo, wt, new_branch, commitish, opts);
    // --no-checkout creates the gitdir entry and the `.git` file, so git state stays per worktree.
    // Until it succeeds `wt` is not ours, so a failure here only puts the branch back
    let wt_s = wt.to_string_lossy();
    let mut args = add_args(opts, new_branch);
    args.push("--no-checkout");
    args.push(&wt_s);
    args.extend(commitish);
    let was_dir = wt.is_dir();
    let added = run_add(repo, &args, before.as_ref())?;
    let reset = match populate(template, wt) {
        Ok(out) => out,
        Err(e) => {
            let _ = git(repo, &["worktree", "remove", "-f", "-f", &wt_s]);
            let _ = fs::remove_dir_all(wt);
            if was_dir {
                let _ = fs::create_dir(wt);
            }
            if let Some(b) = &before {
                b.restore(repo);
            }
            return Err(e);
        }
    };
    report(&added, opts);
    report(&reset, opts);
    if opts.hook {
        post_checkout(repo, wt);
    }
    Ok(())
}

fn run_add(
    repo: &Path,
    args: &[&str],
    before: Option<&BranchBefore>,
) -> io::Result<std::process::Output> {
    let out = git_command().arg("-C").arg(repo).args(args).output()?;
    if out.status.success() {
        return Ok(out);
    }
    let said = String::from_utf8_lossy(&out.stderr).into_owned();
    if out.status.code() == Some(255) {
        return Err(io::Error::other(BranchFailed(said)));
    }
    if let Some(b) = before {
        b.restore(repo);
    }
    Err(err(format!("git worktree add: {}", said.trim())))
}

fn add_args<'a>(opts: &'a Options, new_branch: Option<&'a str>) -> Vec<&'a str> {
    let mut args = vec!["worktree", "add"];
    args.extend(std::iter::repeat_n("--force", opts.force.into()));
    args.extend(opts.git_args.iter().map(String::as_str));
    if let Some(b) = new_branch {
        args.extend([if opts.reset_branch { "-B" } else { "-b" }, b]);
    }
    args
}

/**
 * Create `wt` as a detached worktree at `commitish`, cloned from the checkout `repo` is in, with
 * that checkout's gitignored directories as [`Options::share`] allows. It makes and reads no
 * template, so [`Options::warm_interval`], [`Options::force`], [`Options::git_args`],
 * [`Options::reset_branch`] and [`Options::quiet`] do nothing here. Like [`add_with`], refuses
 * a `wt` that exists and is not empty, and on error removes only the worktree this call created
 *
 * # Errors
 *
 * When `wt` is [`Occupied`], cloning is [`Unsupported`], which here is also a repository with no
 * checkout, or a git or file call fails
 **/
pub fn add_from_checkout(
    repo: &Path,
    wt: &Path,
    commitish: &str,
    opts: &Options,
) -> io::Result<()> {
    let wt = &absolute(wt)?;
    if occupied(wt) {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            Occupied(wt.clone()),
        ));
    }
    let Ok(top) = git(repo, &["rev-parse", "--show-toplevel"]).map(PathBuf::from) else {
        return Err(io::Error::other(Unsupported("repository has no checkout")));
    };
    let wt_parent = wt
        .parent()
        .ok_or_else(|| err("worktree has no parent".into()))?;
    fs::create_dir_all(wt_parent)?;
    if !probe(&probe_dir(&top), wt_parent)? {
        return Err(io::Error::other(Unsupported("volume cannot clone files")));
    }
    // A cloned submodule `.git` file would point into the checkout's gitdir
    let tracks_modules =
        |rev: &str| git(&top, &["cat-file", "-e", &format!("{rev}:.gitmodules")]).is_ok();
    if top.join(".gitmodules").exists() || tracks_modules("HEAD") || tracks_modules(commitish) {
        return Err(io::Error::other(Unsupported(
            "submodules are not supported",
        )));
    }

    let was_dir = wt.is_dir();
    let dirs = ignored_dirs(&top, &opts.share).unwrap_or_default();
    match clone_checkout(&top, wt, commitish, &dirs) {
        Ok(kept) => {
            let rest: Vec<String> = dirs.into_iter().filter(|d| !kept.contains(d)).collect();
            // as in add_with, a worktree with no build output is still the worktree asked for
            let _ = warm_dirs(&top, wt, &rest);
            if opts.hook {
                post_checkout(&top, wt);
            }
            Ok(())
        }
        Err(e) => {
            let _ = git(
                &top,
                &["worktree", "remove", "--force", &wt.to_string_lossy()],
            );
            let _ = fs::remove_dir_all(wt);
            if was_dir {
                let _ = fs::create_dir(wt);
            }
            Err(e)
        }
    }
}

/// How [`add_or_plain`] made the worktree
#[derive(Debug)]
#[expect(
    clippy::exhaustive_enums,
    reason = "a clone or a plain worktree is the whole answer, and #[non_exhaustive] would break callers that match it"
)]
pub enum Added {
    /// Cloned from the template
    Cloned,
    /// With `git worktree add`, since cloning failed for this reason, [`Unsupported`] or not
    Plain(io::Error),
}

/**
 * [`add_with`], or `git worktree add` with the same `wt`, `new_branch` and `commitish` when
 * cloning fails. An error that [`is_refused`] is returned with no plain add. git runs the
 * `post-checkout` hook of a plain add itself, whatever [`Options::hook`] says, and a hook that
 * fails there still gives [`Added::Plain`]
 *
 * # Errors
 *
 * When the add [`is_refused`], or the plain `git worktree add` fails too
 **/
pub fn add_or_plain(
    repo: &Path,
    template: &Path,
    template_start: &str,
    wt: &Path,
    new_branch: Option<&str>,
    commitish: Option<&str>,
    opts: &Options,
) -> io::Result<Added> {
    let wt = &absolute(wt)?;
    let Err(why) = add_with(
        repo,
        template,
        template_start,
        wt,
        new_branch,
        commitish,
        opts,
    ) else {
        return Ok(Added::Cloned);
    };
    if is_refused(&why) {
        return Err(why);
    }

    let wt_s = wt.to_string_lossy();
    let mut args = add_args(opts, new_branch);
    args.push(&wt_s);
    args.extend(commitish);
    let before = BranchBefore::of(repo, wt, new_branch, commitish, opts);
    match run_add(repo, &args, before.as_ref()) {
        Ok(out) => report(&out, opts),
        Err(_) if wt.join(".git").exists() => {}
        Err(e) => return Err(err(format!("{e}, after cloning failed: {why}"))),
    }
    Ok(Added::Plain(why))
}

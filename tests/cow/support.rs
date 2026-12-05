//! Repositories, links and commands the tests share

#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;

pub(crate) fn sh(dir: &Path, args: &[&str]) {
    let st = Command::new("git")
        .args(args)
        .current_dir(dir)
        .status()
        .unwrap();
    assert!(st.success(), "git {args:?}");
}

pub(crate) fn clean(dir: &Path) -> bool {
    let out = Command::new("git")
        .args(["status", "--porcelain"])
        .current_dir(dir)
        .output()
        .unwrap();
    out.stdout.is_empty()
}

// A link at `link` to the folder `target`: a symlink on Unix, a junction on Windows, which needs no
// privilege
pub(crate) fn dir_link(target: &Path, link: &Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, link).unwrap();
    #[cfg(windows)]
    {
        let out = Command::new("cmd.exe")
            .args(["/D", "/C", "mklink", "/J"])
            .args([link, target].map(|p| std::path::absolute(p).unwrap()))
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "mklink: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
}

// Take away the right to create files in `dir`. A Windows deny entry binds administrators too,
// unlike the read-only attribute
pub(crate) fn deny_writes(dir: &Path) {
    #[cfg(unix)]
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o555)).unwrap();
    #[cfg(windows)]
    icacls(dir, &["/deny", "*S-1-1-0:(WD,AD)"]);
}

pub(crate) fn allow_writes(dir: &Path) {
    #[cfg(unix)]
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    #[cfg(windows)]
    icacls(dir, &["/remove:d", "*S-1-1-0"]);
}

#[cfg(windows)]
pub(crate) fn icacls(dir: &Path, change: &[&str]) {
    let out = Command::new("icacls")
        .arg(dir)
        .args(change)
        .output()
        .unwrap();
    assert!(out.status.success(), "icacls {change:?}");
}

// A remote, a clone of it with two committed files, and a scratch dir for templates and worktrees
pub(crate) fn setup() -> (tempfile::TempDir, tempfile::TempDir, tempfile::TempDir) {
    let remote = tempfile::tempdir().unwrap();
    sh(remote.path(), &["init", "-q", "--bare", "-b", "main"]);
    let project = tempfile::tempdir().unwrap();
    sh(
        project.path(),
        &["clone", "-q", remote.path().to_str().unwrap(), "."],
    );
    sh(project.path(), &["config", "user.email", "t@t.com"]);
    sh(project.path(), &["config", "user.name", "T"]);
    // Keep signing and Windows line-ending conversion out of test fixtures
    sh(project.path(), &["config", "commit.gpgsign", "false"]);
    sh(project.path(), &["config", "core.autocrlf", "false"]);
    std::fs::write(project.path().join("a.txt"), "a\n").unwrap();
    std::fs::write(project.path().join("d.txt"), "d\n").unwrap();
    std::fs::write(
        project.path().join(".gitignore"),
        "out/\n.env\n.local/\nnode/\n.uv-cache/\n.venv/\n",
    )
    .unwrap();
    sh(project.path(), &["add", "."]);
    sh(project.path(), &["commit", "-q", "-m", "init"]);
    sh(project.path(), &["push", "-q", "origin", "HEAD:main"]);
    sh(project.path(), &["fetch", "-q", "origin"]);
    let scratch = tempfile::tempdir().unwrap();
    (remote, project, scratch)
}

pub(crate) fn supported(scratch: &Path) -> bool {
    let ok = git_cow::can_clone(scratch, scratch);
    // CI pins the expected capability so a broken probe cannot make the tests silently skip
    if let Ok(expect) = std::env::var("GIT_COW_EXPECT_CLONE") {
        assert_eq!(
            ok,
            expect == "1",
            "clone capability does not match GIT_COW_EXPECT_CLONE={expect}"
        );
    }
    ok
}

// git-cow refuses submodules on every volume, so this fails the clone wherever the test runs
pub(crate) fn with_gitmodules(p: &Path) {
    std::fs::write(p.join(".gitmodules"), "").unwrap();
    sh(p, &["add", ".gitmodules"]);
    sh(p, &["commit", "-q", "-m", "gitmodules"]);
    sh(p, &["push", "-q", "origin", "HEAD:main"]);
    sh(p, &["fetch", "-q", "origin"]);
}

pub(crate) fn has_branch(repo: &Path, b: &str) -> bool {
    let out = Command::new("git")
        .args(["branch", "--list", b])
        .current_dir(repo)
        .output()
        .unwrap();
    !out.stdout.is_empty()
}

// Worktrees and branches in every state cleanup tells apart, against origin/main
pub(crate) struct Sweep {
    pub(crate) remote: tempfile::TempDir,
    pub(crate) project: tempfile::TempDir,
    pub(crate) scratch: tempfile::TempDir,
}

impl Sweep {
    pub(crate) fn wt(&self, name: &str) -> std::path::PathBuf {
        self.scratch.path().join(name)
    }
}

pub(crate) fn commit_on(dir: &Path, file: &str) {
    std::fs::write(dir.join(file), format!("{file}\n")).unwrap();
    sh(dir, &["add", file]);
    sh(dir, &["commit", "-q", "-m", file]);
}

pub(crate) fn sweep_setup() -> Sweep {
    let (r, project, scratch) = setup();
    let p = project.path();
    let s = scratch.path();
    let add_wt = |name: &str| {
        let wt = s.join(name);
        sh(
            p,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                name,
                wt.to_str().unwrap(),
                "main",
            ],
        );
        commit_on(&wt, &format!("{name}.txt"));
        wt
    };
    let merged = add_wt("feat-merged");
    let squashed = add_wt("feat-squashed");
    add_wt("feat-active");
    let dirty = add_wt("feat-dirty");
    let gone = add_wt("feat-gone");
    let locked = add_wt("locked-merged");
    for b in ["only-merged", "only-squashed", "only-active"] {
        sh(p, &["branch", b, "main"]);
        sh(p, &["checkout", "-q", b]);
        commit_on(p, &format!("{b}.txt"));
        sh(p, &["checkout", "-q", "main"]);
    }
    sh(p, &["merge", "-q", "--ff-only", "feat-merged"]);
    for b in ["feat-dirty", "locked-merged", "only-merged"] {
        sh(p, &["merge", "-q", "--no-edit", b]);
    }
    for b in ["feat-squashed", "only-squashed"] {
        sh(p, &["merge", "-q", "--squash", b]);
        sh(p, &["commit", "-q", "-m", &format!("squash {b}")]);
    }
    sh(p, &["push", "-q", "origin", "main"]);
    sh(&gone, &["push", "-q", "-u", "origin", "feat-gone"]);
    sh(p, &["push", "-q", "origin", "--delete", "feat-gone"]);
    sh(p, &["fetch", "-q", "--prune", "origin"]);
    std::fs::write(dirty.join("notes.txt"), "keep\n").unwrap();
    sh(p, &["worktree", "lock", locked.to_str().unwrap()]);
    sh(
        p,
        &[
            "worktree",
            "add",
            "-q",
            "--detach",
            s.join("det").to_str().unwrap(),
            "origin/main",
        ],
    );
    let _ = (merged, squashed);
    Sweep {
        remote: r,
        project,
        scratch,
    }
}

pub(crate) fn cow(dir: &Path, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_git-cow"))
        .args(args)
        .current_dir(dir)
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap()
}

pub(crate) fn ok(out: &std::process::Output) -> String {
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

pub(crate) fn rev(dir: &Path, r: &str) -> String {
    let out = Command::new("git")
        .args(["rev-parse", r])
        .current_dir(dir)
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

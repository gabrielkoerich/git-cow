//! `add_from_checkout`, a worktree cloned from the checkout with no template

use std::path::Path;
use std::process::Command;

#[cfg(windows)]
use crate::support::dir_link;
use crate::support::{
    allow_writes, clean, deny_writes, rev, setup, sh, supported, with_gitmodules,
};

fn worktrees(repo: &Path) -> usize {
    let out = Command::new("git")
        .args(["worktree", "list", "--porcelain"])
        .current_dir(repo)
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter(|l| l.starts_with("worktree "))
        .count()
}

#[test]
fn add_from_checkout_shares_build_output_and_makes_no_template() {
    let (_r, project, scratch) = setup();
    let p = project.path();
    std::fs::create_dir_all(p.join("pkg/a")).unwrap();
    std::fs::write(p.join("pkg/a/x.txt"), "x\n").unwrap();
    sh(p, &["add", "."]);
    sh(p, &["commit", "-q", "-m", "pkg"]);
    std::fs::create_dir_all(p.join("out/sub")).unwrap();
    std::fs::write(p.join("out/sub/dep.bin"), "dep\n").unwrap();
    std::fs::create_dir_all(p.join("pkg/a/node")).unwrap();
    std::fs::write(p.join("pkg/a/node/dep.bin"), "nested\n").unwrap();
    std::fs::create_dir_all(p.join(".local")).unwrap();
    std::fs::write(p.join(".local/settings"), "x\n").unwrap();
    std::fs::create_dir_all(p.join(".uv-cache/wheels")).unwrap();
    std::fs::write(p.join(".uv-cache/wheels/w.whl"), "wheel\n").unwrap();
    std::fs::write(p.join(".env"), "secret\n").unwrap();
    std::fs::write(p.join("pkg/a/.env"), "secret\n").unwrap();
    // what the user has in progress stays in the checkout and out of the worktree
    std::fs::write(p.join("a.txt"), "edited\n").unwrap();
    std::fs::write(p.join("pkg/a/untracked.txt"), "u\n").unwrap();
    std::fs::write(p.join("staged.txt"), "s\n").unwrap();
    sh(p, &["add", "staged.txt"]);

    let wt = scratch.path().join("w");
    let res = git_cow::add_from_checkout(p, &wt, "HEAD", &git_cow::Options::default());
    if !supported(scratch.path()) {
        assert!(git_cow::is_unsupported(&res.unwrap_err()));
        assert!(!wt.exists(), "a refused add must leave no directory");
        assert_eq!(worktrees(p), 1);
        return;
    }
    res.unwrap();
    assert!(clean(&wt), "the worktree must match its commit");
    assert_eq!(std::fs::read_to_string(wt.join("a.txt")).unwrap(), "a\n");
    assert_eq!(
        std::fs::read_to_string(wt.join("pkg/a/x.txt")).unwrap(),
        "x\n"
    );
    assert!(!wt.join("staged.txt").exists());
    assert!(!wt.join("pkg/a/untracked.txt").exists());
    assert_eq!(
        std::fs::read_to_string(wt.join("out/sub/dep.bin")).unwrap(),
        "dep\n"
    );
    assert_eq!(
        std::fs::read_to_string(wt.join("pkg/a/node/dep.bin")).unwrap(),
        "nested\n"
    );
    assert_eq!(
        std::fs::read_to_string(wt.join(".uv-cache/wheels/w.whl")).unwrap(),
        "wheel\n"
    );
    assert!(!wt.join(".env").exists(), "loose ignored file was copied");
    assert!(!wt.join("pkg/a/.env").exists(), "nested secret was copied");
    assert!(!wt.join(".local").exists(), "hidden dir was copied");
    assert!(
        Command::new("git")
            .args(["symbolic-ref", "-q", "HEAD"])
            .current_dir(&wt)
            .output()
            .unwrap()
            .stdout
            .is_empty(),
        "the worktree must be detached"
    );

    let left: Vec<_> = std::fs::read_dir(scratch.path())
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(left, ["w"], "only the worktree may be left");
    assert_eq!(worktrees(p), 2);

    assert_eq!(
        std::fs::read_to_string(p.join("a.txt")).unwrap(),
        "edited\n"
    );
    assert!(p.join("pkg/a/untracked.txt").exists());
    assert!(p.join(".env").exists());
    let staged = Command::new("git")
        .args(["diff", "--cached", "--name-only"])
        .current_dir(p)
        .output()
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&staged.stdout).trim(), "staged.txt");

    // the build output is a clone, so a job writing in it never reaches the checkout
    std::fs::write(wt.join("out/sub/dep.bin"), "rebuilt\n").unwrap();
    assert_eq!(
        std::fs::read_to_string(p.join("out/sub/dep.bin")).unwrap(),
        "dep\n"
    );
}

#[test]
fn add_from_checkout_takes_a_commit_the_checkout_is_not_on() {
    let (_r, project, scratch) = setup();
    if !supported(scratch.path()) {
        return;
    }
    let p = project.path();
    sh(p, &["checkout", "-q", "-b", "task", "origin/main"]);
    std::fs::write(p.join("a.txt"), "changed\n").unwrap();
    std::fs::write(p.join("b.txt"), "b\n").unwrap();
    std::fs::remove_file(p.join("d.txt")).unwrap();
    sh(p, &["add", "-A"]);
    sh(p, &["commit", "-q", "-m", "task"]);
    sh(p, &["checkout", "-q", "--detach", "origin/main"]);
    std::fs::create_dir_all(p.join("out")).unwrap();
    std::fs::write(p.join("out/dep.bin"), "dep\n").unwrap();

    let wt = scratch.path().join("w");
    git_cow::add_from_checkout(p, &wt, "task", &git_cow::Options::default()).unwrap();
    assert!(clean(&wt));
    assert_eq!(
        std::fs::read_to_string(wt.join("a.txt")).unwrap(),
        "changed\n"
    );
    assert_eq!(std::fs::read_to_string(wt.join("b.txt")).unwrap(), "b\n");
    assert!(!wt.join("d.txt").exists());
    assert_eq!(
        std::fs::read_to_string(wt.join("out/dep.bin")).unwrap(),
        "dep\n"
    );
    assert_eq!(rev(&wt, "HEAD"), rev(p, "task"));
}

// Every case must fail and leave the path and the repository as they were
#[test]
fn add_from_checkout_refuses_what_it_cannot_clone() {
    let (remote, project, scratch) = setup();
    let p = project.path();
    let opts = git_cow::Options::default();

    let taken = scratch.path().join("taken");
    std::fs::create_dir_all(&taken).unwrap();
    std::fs::write(taken.join("mine"), "m\n").unwrap();
    let e = git_cow::add_from_checkout(p, &taken, "HEAD", &opts).unwrap_err();
    assert!(git_cow::is_occupied(&e), "{e}");
    assert_eq!(std::fs::read_to_string(taken.join("mine")).unwrap(), "m\n");

    let empty = scratch.path().join("empty");
    std::fs::create_dir_all(&empty).unwrap();
    assert!(git_cow::add_from_checkout(p, &empty, "no-such-commit", &opts).is_err());
    assert!(empty.is_dir(), "an empty directory that was there stays");
    assert!(std::fs::read_dir(&empty).unwrap().next().is_none());

    let wt = scratch.path().join("w");
    let e = git_cow::add_from_checkout(remote.path(), &wt, "main", &opts).unwrap_err();
    assert!(git_cow::is_unsupported(&e), "a bare repository: {e}");

    with_gitmodules(p);
    let e = git_cow::add_from_checkout(p, &wt, "HEAD", &opts).unwrap_err();
    assert!(git_cow::is_unsupported(&e), "submodules: {e}");
    // the commit asked for has them, even when the checkout does not
    sh(p, &["checkout", "-q", "--detach", "HEAD~1"]);
    let e = git_cow::add_from_checkout(p, &wt, "origin/main", &opts).unwrap_err();
    assert!(git_cow::is_unsupported(&e), "submodules in the commit: {e}");

    assert!(!wt.exists());
    assert_eq!(worktrees(p), 1);
}

// A junction out of the checkout is a refusal a caller falls back from, not a failed clone, and
// the failed add leaves no worktree behind and the junction's target as it was
#[cfg(windows)]
#[test]
fn add_from_checkout_refuses_a_junction_out_of_the_checkout_as_unsupported() {
    let (_r, project, scratch) = setup();
    let p = project.path();
    let outside = scratch.path().join("outside");
    std::fs::create_dir(&outside).unwrap();
    std::fs::write(outside.join("keep"), "keep\n").unwrap();
    std::fs::create_dir(p.join("src")).unwrap();
    std::fs::write(p.join("src/main.txt"), "m\n").unwrap();
    sh(p, &["add", "src"]);
    sh(p, &["commit", "-q", "-m", "src"]);
    dir_link(&outside, &p.join("src/linked"));

    let wt = scratch.path().join("w");
    let e = git_cow::add_from_checkout(p, &wt, "HEAD", &git_cow::Options::default()).unwrap_err();
    assert!(git_cow::is_unsupported(&e), "{e}");
    assert!(!wt.exists());
    assert_eq!(worktrees(p), 1);
    assert_eq!(
        std::fs::read_to_string(outside.join("keep")).unwrap(),
        "keep\n"
    );
}

// The probe finds out whether the volume clones by writing a file, which must be gone afterwards
#[test]
fn add_from_checkout_leaves_no_probe_file() {
    let (_r, project, scratch) = setup();
    let p = project.path();
    let wt = scratch.path().join("w");
    let _ = git_cow::add_from_checkout(p, &wt, "HEAD", &git_cow::Options::default());
    for dir in [
        p.to_path_buf(),
        p.join(".git"),
        scratch.path().to_path_buf(),
    ] {
        let left: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|n| n.starts_with(".cow-probe"))
            .collect();
        assert!(left.is_empty(), "{left:?} left in {}", dir.display());
    }
}

// Editors and build tools watch the working copy, so the probe must not create a file in its root
#[test]
fn add_from_checkout_never_writes_in_the_checkout_root() {
    #[cfg(unix)]
    {
        let uid = Command::new("id").arg("-u").output().unwrap();
        // root writes through mode 555
        if String::from_utf8_lossy(&uid.stdout).trim() == "0" {
            return;
        }
    }
    let (_r, project, scratch) = setup();
    if !supported(scratch.path()) {
        return;
    }
    let p = project.path();
    let wt = scratch.path().join("w");
    deny_writes(p);
    let res = git_cow::add_from_checkout(p, &wt, "HEAD", &git_cow::Options::default());
    allow_writes(p);
    res.unwrap();
    assert!(clean(&wt));
}

// A linked worktree has a `.git` file, and its git directory is in the main checkout
#[cfg(unix)]
#[test]
fn add_from_a_linked_worktree_never_writes_in_its_root() {
    let uid = Command::new("id").arg("-u").output().unwrap();
    if String::from_utf8_lossy(&uid.stdout).trim() == "0" {
        return;
    }
    let (_r, project, scratch) = setup();
    if !supported(scratch.path()) {
        return;
    }
    let linked = scratch.path().join("linked");
    sh(
        project.path(),
        &[
            "worktree",
            "add",
            "-q",
            "--detach",
            linked.to_str().unwrap(),
        ],
    );
    let wt = scratch.path().join("w");
    deny_writes(&linked);
    let res = git_cow::add_from_checkout(&linked, &wt, "HEAD", &git_cow::Options::default());
    allow_writes(&linked);
    res.unwrap();
    assert!(clean(&wt));
}

// A nested build folder comes with the clone of its tracked parent and stays. Cleaning it out to
// clone it again deletes every file in it, and fails on a folder a tool made read-only
#[cfg(unix)]
#[test]
fn add_from_checkout_keeps_the_nested_build_output_it_cloned() {
    let uid = Command::new("id").arg("-u").output().unwrap();
    if String::from_utf8_lossy(&uid.stdout).trim() == "0" {
        return;
    }
    let (_r, project, scratch) = setup();
    if !supported(scratch.path()) {
        return;
    }
    let p = project.path();
    std::fs::create_dir_all(p.join("pkg/a")).unwrap();
    std::fs::write(p.join("pkg/a/x.txt"), "x\n").unwrap();
    sh(p, &["add", "."]);
    sh(p, &["commit", "-q", "-m", "pkg"]);
    std::fs::create_dir_all(p.join("pkg/a/node/mod")).unwrap();
    std::fs::write(p.join("pkg/a/node/mod/dep.bin"), "nested\n").unwrap();
    // a name git reads as a pattern
    std::fs::create_dir_all(p.join("pkg/b[1]*/node/mod")).unwrap();
    std::fs::write(p.join("pkg/b[1]*/node/mod/dep.bin"), "odd\n").unwrap();
    std::fs::create_dir_all(p.join("pkg/a/.local")).unwrap();
    std::fs::write(p.join("pkg/a/.local/settings"), "x\n").unwrap();
    std::fs::write(p.join("pkg/a/.env"), "secret\n").unwrap();
    std::fs::write(p.join("pkg/a/untracked.txt"), "u\n").unwrap();
    // as a Go module cache does
    deny_writes(&p.join("pkg/a/node/mod"));
    deny_writes(&p.join("pkg/b[1]*/node/mod"));

    let wt = scratch.path().join("w");
    let res = git_cow::add_from_checkout(p, &wt, "HEAD", &git_cow::Options::default());
    for dir in [p, wt.as_path()] {
        for locked in ["pkg/a/node/mod", "pkg/b[1]*/node/mod"] {
            if dir.join(locked).exists() {
                allow_writes(&dir.join(locked));
            }
        }
    }
    res.unwrap();
    assert!(clean(&wt), "the worktree must match its commit");
    assert_eq!(
        std::fs::read_to_string(wt.join("pkg/a/node/mod/dep.bin")).unwrap(),
        "nested\n"
    );
    assert_eq!(
        std::fs::read_to_string(wt.join("pkg/b[1]*/node/mod/dep.bin")).unwrap(),
        "odd\n"
    );
    assert!(!wt.join("pkg/a/.local").exists(), "hidden dir was copied");
    assert!(!wt.join("pkg/a/.env").exists(), "nested secret was copied");
    assert!(!wt.join("pkg/a/untracked.txt").exists());
}

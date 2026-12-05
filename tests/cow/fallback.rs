//! A failed add leaves nothing behind, and `add_or_plain` falls back to git

use std::process::Command;

use crate::support::{clean, has_branch, setup, sh, supported, with_gitmodules};

#[test]
fn plain_worktree_add_works_after_a_failed_add() {
    let (_r, project, scratch) = setup();
    let p = project.path();
    with_gitmodules(p);
    let wt = scratch.path().join("w1");
    let res = git_cow::add(
        p,
        &scratch.path().join(".git-cow/p"),
        "origin/main",
        &wt,
        Some("w1"),
        Some("origin/main"),
    );
    assert!(res.is_err());
    sh(
        p,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "w1",
            wt.to_str().unwrap(),
            "origin/main",
        ],
    );
    assert!(clean(&wt));
}

#[test]
fn add_or_plain_clones_or_falls_back() {
    let (_r, project, scratch) = setup();
    let p = project.path();
    let tpl = scratch.path().join(".git-cow/p");
    let opts = git_cow::Options::default();
    let add = |name: &str| {
        git_cow::add_or_plain(
            p,
            &tpl,
            "origin/main",
            &scratch.path().join(name),
            Some(name),
            Some("origin/main"),
            &opts,
        )
    };
    let first = add("w1").unwrap();
    if supported(scratch.path()) {
        assert!(matches!(first, git_cow::Added::Cloned), "{first:?}");
    } else {
        assert!(matches!(first, git_cow::Added::Plain(_)), "{first:?}");
    }
    assert!(clean(&scratch.path().join("w1")));

    with_gitmodules(p);
    match add("w2").unwrap() {
        git_cow::Added::Plain(why) => assert!(
            why.to_string().contains("submodules") || !supported(scratch.path()),
            "{why}"
        ),
        git_cow::Added::Cloned => panic!("expected the plain fallback, got a clone"),
    }
    assert!(clean(&scratch.path().join("w2")));
    sh(p, &["rev-parse", "--verify", "-q", "refs/heads/w2"]);

    // -b with a branch that exists fails both ways, and nothing is left
    sh(p, &["branch", "w2-again", "origin/main"]);
    assert!(add("w2-again").is_err());
    assert!(!scratch.path().join("w2-again").exists());
    sh(p, &["rev-parse", "--verify", "-q", "refs/heads/w2-again"]);
}

// Every case must fail and leave the path as it was, like git worktree add does
#[test]
fn add_never_deletes_an_existing_path() {
    let (_r, project, scratch) = setup();
    let tpl = scratch.path().join(".git-cow/p");
    let taken = scratch.path().join("taken");
    sh(
        project.path(),
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "first",
            taken.to_str().unwrap(),
        ],
    );
    std::fs::write(taken.join("uncommitted.txt"), "work\n").unwrap();
    let dir = project.path().join("notes");
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join("untracked.md"), "notes\n").unwrap();
    std::fs::write(project.path().join("untracked.txt"), "work\n").unwrap();

    for (wt, branch) in [
        (&taken, Some("second")),
        (&dir, None),
        (&project.path().to_path_buf(), Some("x")),
    ] {
        let res = git_cow::add(project.path(), &tpl, "origin/main", wt, branch, None);
        assert!(res.is_err(), "add into {} must fail", wt.display());
        let plain = git_cow::add_or_plain(
            project.path(),
            &tpl,
            "origin/main",
            wt,
            branch,
            None,
            &git_cow::Options::default(),
        );
        assert!(
            plain.is_err(),
            "add_or_plain into {} must fail",
            wt.display()
        );
    }
    assert_eq!(
        std::fs::read_to_string(taken.join("uncommitted.txt")).unwrap(),
        "work\n"
    );
    sh(&taken, &["rev-parse", "--verify", "-q", "refs/heads/first"]);
    assert_eq!(
        std::fs::read_to_string(dir.join("untracked.md")).unwrap(),
        "notes\n"
    );
    assert_eq!(
        std::fs::read_to_string(project.path().join("untracked.txt")).unwrap(),
        "work\n"
    );
    assert!(project.path().join(".git").is_dir());
    for b in ["second", "x"] {
        let out = Command::new("git")
            .args(["branch", "--list", b])
            .current_dir(project.path())
            .output()
            .unwrap();
        assert!(
            out.stdout.is_empty(),
            "failed add must not leave branch {b}"
        );
    }
}

#[test]
fn cli_fails_when_the_default_path_is_another_worktree() {
    let (_r, project, scratch) = setup();
    let root = scratch.path().join("wts");
    sh(
        project.path(),
        &["config", "cow.root", root.to_str().unwrap()],
    );
    let bin = env!("CARGO_BIN_EXE_git-cow");
    let st = Command::new(bin)
        .args(["add", "-b", "feat/login"])
        .current_dir(project.path())
        .status()
        .unwrap();
    assert!(st.success());
    let wt = root.join(project.path().file_name().unwrap()).join("login");
    std::fs::write(wt.join("uncommitted.txt"), "work\n").unwrap();
    let st = Command::new(bin)
        .args(["add", "-b", "fix/login"])
        .current_dir(project.path())
        .status()
        .unwrap();
    assert!(!st.success(), "a second add into the same path must fail");
    assert_eq!(
        std::fs::read_to_string(wt.join("uncommitted.txt")).unwrap(),
        "work\n"
    );
    assert!(!has_branch(project.path(), "fix/login"));
    sh(
        &wt,
        &["rev-parse", "--verify", "-q", "refs/heads/feat/login"],
    );
}

#[test]
fn add_into_an_empty_directory_works_like_git() {
    let (_r, project, scratch) = setup();
    let wt = scratch.path().join("empty");
    std::fs::create_dir(&wt).unwrap();
    let res = git_cow::add_or_plain(
        project.path(),
        &scratch.path().join(".git-cow/p"),
        "origin/main",
        &wt,
        Some("empty"),
        None,
        &git_cow::Options::default(),
    );
    res.expect("an empty directory is a valid target");
    assert_eq!(std::fs::read_to_string(wt.join("a.txt")).unwrap(), "a\n");
    assert!(clean(&wt));
}

// git worktree add creates the -b branch before it refuses a registered path whose directory is gone
#[test]
fn failed_add_into_a_missing_worktree_leaves_no_branch() {
    let (_r, project, scratch) = setup();
    let tpl = scratch.path().join(".git-cow/p");
    let wt = scratch.path().join("moved");
    sh(
        project.path(),
        &["worktree", "add", "-q", "-b", "first", wt.to_str().unwrap()],
    );
    std::fs::rename(&wt, scratch.path().join("elsewhere")).unwrap();

    let res = git_cow::add(
        project.path(),
        &tpl,
        "origin/main",
        &wt,
        Some("second"),
        None,
    );
    assert!(res.is_err());
    assert!(!has_branch(project.path(), "second"), "add left its branch");
    let res = git_cow::add_or_plain(
        project.path(),
        &tpl,
        "origin/main",
        &wt,
        Some("third"),
        None,
        &git_cow::Options::default(),
    );
    assert!(res.is_err());
    assert!(
        !has_branch(project.path(), "third"),
        "add_or_plain left its branch"
    );
    assert!(has_branch(project.path(), "first"));
}

#[test]
fn cli_failed_add_into_a_missing_worktree_leaves_no_branch() {
    let (_r, project, scratch) = setup();
    let root = scratch.path().join("wts");
    sh(
        project.path(),
        &["config", "cow.root", root.to_str().unwrap()],
    );
    let bin = env!("CARGO_BIN_EXE_git-cow");
    let st = Command::new(bin)
        .args(["add", "-b", "feat/login"])
        .current_dir(project.path())
        .status()
        .unwrap();
    assert!(st.success());
    let wt = root.join(project.path().file_name().unwrap()).join("login");
    std::fs::rename(&wt, scratch.path().join("elsewhere")).unwrap();
    let st = Command::new(bin)
        .args(["add", "-b", "fix/login"])
        .current_dir(project.path())
        .status()
        .unwrap();
    assert!(!st.success());
    assert!(!has_branch(project.path(), "fix/login"));
    assert!(has_branch(project.path(), "feat/login"));
}

// A clone error falls back to a plain worktree and says why, only a refused path stops the add
#[test]
fn add_or_plain_falls_back_when_the_template_parent_is_a_file() {
    let (_r, project, scratch) = setup();
    let file = scratch.path().join("not-a-dir");
    std::fs::write(&file, "x").unwrap();
    let wt = scratch.path().join("wt");
    let res = git_cow::add_or_plain(
        project.path(),
        &file.join("p"),
        "origin/main",
        &wt,
        Some("plain"),
        None,
        &git_cow::Options::default(),
    );
    match res {
        Ok(git_cow::Added::Plain(why)) => assert!(!git_cow::is_unsupported(&why), "{why}"),
        other => panic!("expected a plain add, got {other:?}"),
    }
    assert_eq!(std::fs::read_to_string(wt.join("a.txt")).unwrap(), "a\n");
}

#[test]
fn cli_warns_and_falls_back_when_cloning_errors() {
    let (_r, project, scratch) = setup();
    let file = scratch.path().join("not-a-dir");
    std::fs::write(&file, "x").unwrap();
    sh(
        project.path(),
        &["config", "cow.base", file.join("p").to_str().unwrap()],
    );
    let wt = scratch.path().join("wt");
    let out = Command::new(env!("CARGO_BIN_EXE_git-cow"))
        .args(["add", "-b", "plain"])
        .arg(&wt)
        .current_dir(project.path())
        .output()
        .unwrap();
    assert!(out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("warning"), "no warning in: {stderr}");
    assert!(stderr.contains("not a copy-on-write clone"), "{stderr}");
    assert_eq!(std::fs::read_to_string(wt.join("a.txt")).unwrap(), "a\n");
}

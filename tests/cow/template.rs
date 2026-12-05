//! Which paths git-cow takes as the extra checkout, refuses, or replaces with force

use std::process::Command;

use crate::support::{allow_writes, clean, deny_writes, has_branch, setup, sh, supported};

// A template path that git-cow did not make must never be reset, cleaned or deleted
#[test]
fn add_never_takes_over_a_template_path_it_did_not_make() {
    let (_r, project, scratch) = setup();
    if !supported(scratch.path()) {
        return;
    }
    let p = project.path();
    std::fs::write(p.join("a.txt"), "edited\n").unwrap();
    let user_wt = scratch.path().join("mine");
    sh(
        p,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "mine",
            user_wt.to_str().unwrap(),
        ],
    );
    std::fs::write(user_wt.join("a.txt"), "mine\n").unwrap();
    let dir = scratch.path().join("notes");
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join("n.md"), "notes\n").unwrap();

    for (i, tpl) in [p.to_path_buf(), user_wt.clone(), dir.clone()]
        .iter()
        .enumerate()
    {
        let wt = scratch.path().join(format!("wt-{i}"));
        let b = format!("b-{i}");
        let res = git_cow::add(p, tpl, "origin/main", &wt, Some(&b), None);
        let e = res.expect_err("not a template");
        assert!(no_cli_advice(&e), "{e}");
        assert!(!wt.exists());
        assert!(
            git_cow::warm_with(p, tpl, &git_cow::Options::default()).is_err(),
            "warm into {}",
            tpl.display()
        );
        assert!(
            git_cow::remove_template(p, tpl).is_err(),
            "remove {}",
            tpl.display()
        );
    }
    assert_eq!(
        std::fs::read_to_string(p.join("a.txt")).unwrap(),
        "edited\n"
    );
    assert_eq!(
        std::fs::read_to_string(user_wt.join("a.txt")).unwrap(),
        "mine\n"
    );
    sh(&user_wt, &["symbolic-ref", "-q", "HEAD"]);
    assert_eq!(
        std::fs::read_to_string(dir.join("n.md")).unwrap(),
        "notes\n"
    );
}

// A template made outside git-cow, a detached worktree of the repo, is used as before
#[test]
fn add_uses_a_detached_worktree_as_the_template() {
    let (_r, project, scratch) = setup();
    if !supported(scratch.path()) {
        return;
    }
    let tpl = scratch.path().join(".git-cow/p");
    sh(
        project.path(),
        &[
            "worktree",
            "add",
            "-q",
            "--detach",
            tpl.to_str().unwrap(),
            "origin/main",
        ],
    );
    std::fs::write(tpl.join("a.txt"), "user edit\n").unwrap();
    let wt = scratch.path().join("wt");
    let res = git_cow::add(project.path(), &tpl, "origin/main", &wt, Some("wt"), None);
    assert!(
        res.is_err(),
        "a detached worktree without git-cow's lock is the user's"
    );
    assert_eq!(
        std::fs::read_to_string(tpl.join("a.txt")).unwrap(),
        "user edit\n"
    );
    // every git-cow version takes its lock beside the template, so with it the path is git-cow's
    std::fs::write(scratch.path().join(".git-cow/.p.lock"), "").unwrap();
    git_cow::add(project.path(), &tpl, "origin/main", &wt, Some("wt"), None)
        .expect("a detached worktree with the lock is a template");
    assert!(clean(&wt));
}

// An old template keeps the old behavior: an edit in it is reset, never a reason to refuse it
#[test]
fn add_still_resets_an_edited_template() {
    let (_r, project, scratch) = setup();
    if !supported(scratch.path()) {
        return;
    }
    let tpl = scratch.path().join(".git-cow/p");
    sh(
        project.path(),
        &[
            "worktree",
            "add",
            "-q",
            "--detach",
            tpl.to_str().unwrap(),
            "origin/main",
        ],
    );
    std::fs::write(tpl.join("a.txt"), "stray\n").unwrap();
    std::fs::write(scratch.path().join(".git-cow/.p.lock"), "").unwrap();
    let wt = scratch.path().join("wt");
    git_cow::add(project.path(), &tpl, "origin/main", &wt, Some("wt"), None)
        .expect("an edited template is reset");
    assert_eq!(std::fs::read_to_string(wt.join("a.txt")).unwrap(), "a\n");
    assert!(clean(&wt));
}

#[test]
fn force_replaces_a_template_path_git_cow_did_not_make() {
    let (_r, project, scratch) = setup();
    if !supported(scratch.path()) {
        return;
    }
    let tpl = scratch.path().join("notes");
    std::fs::create_dir(&tpl).unwrap();
    std::fs::write(tpl.join("n.md"), "notes\n").unwrap();
    let wt = scratch.path().join("wt");
    let force = git_cow::Options {
        force: 1,
        ..Default::default()
    };
    git_cow::add_with(
        project.path(),
        &tpl,
        "origin/main",
        &wt,
        Some("wt"),
        None,
        &force,
    )
    .expect("--force takes the path over");
    assert!(!tpl.join("n.md").exists());
    assert!(tpl.join(".git").is_file());
    assert!(clean(&wt));
}

#[test]
fn cli_refusal_names_force_and_force_takes_the_base_over() {
    let (_r, project, scratch) = setup();
    if !supported(scratch.path()) {
        return;
    }
    let base = scratch.path().join("notes");
    std::fs::create_dir(&base).unwrap();
    std::fs::write(base.join("n.md"), "notes\n").unwrap();
    sh(
        project.path(),
        &["config", "cow.base", base.to_str().unwrap()],
    );
    let bin = env!("CARGO_BIN_EXE_git-cow");
    let out = Command::new(bin)
        .args(["add", "-b", "one"])
        .arg(scratch.path().join("one"))
        .current_dir(project.path())
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("--force"), "no hint in: {stderr}");
    assert!(
        !scratch.path().join(".notes.lock").exists(),
        "a refused add left a lock file"
    );
    assert!(
        !out.status.success(),
        "a refused base must not fall back to git worktree add"
    );
    assert!(!scratch.path().join("one").exists());
    assert!(base.join("n.md").exists());
    let plain = git_cow::add_or_plain(
        project.path(),
        &base,
        "origin/main",
        &scratch.path().join("three"),
        Some("three"),
        None,
        &git_cow::Options::default(),
    );
    assert!(plain.is_err(), "add_or_plain fell back: {plain:?}");
    assert!(!scratch.path().join("three").exists());

    let st = Command::new(bin)
        .args(["add", "--force", "-b", "two"])
        .arg(scratch.path().join("two"))
        .current_dir(project.path())
        .status()
        .unwrap();
    assert!(st.success());
    assert!(!base.join("n.md").exists());
    assert!(
        base.join(".git").is_file(),
        "--force did not make the extra checkout"
    );
}

// --force keeps git's meaning: a branch checked out elsewhere is allowed
#[test]
fn cli_force_passes_through_to_git() {
    let (_r, project, scratch) = setup();
    let st = Command::new(env!("CARGO_BIN_EXE_git-cow"))
        .args(["add", "--force"])
        .arg(scratch.path().join("again"))
        .arg("main")
        .current_dir(project.path())
        .status()
        .unwrap();
    assert!(st.success());
    assert_eq!(
        std::fs::read_to_string(scratch.path().join("again/a.txt")).unwrap(),
        "a\n"
    );
    // old -f skipped cloning, so the extra checkout shows that git-cow cloned
    if supported(scratch.path()) {
        let name = project.path().file_name().unwrap();
        assert!(
            scratch
                .path()
                .join(".git-cow")
                .join(name)
                .join(".git")
                .is_file()
        );
    }
}

// --force only replaces a directory of files, a checkout git-cow would reset or delete is never taken
#[test]
fn force_never_takes_a_checkout_or_a_branch_worktree() {
    let (_r, project, scratch) = setup();
    if !supported(scratch.path()) {
        return;
    }
    let p = project.path();
    sh(p, &["checkout", "-q", "-b", "feature"]);
    std::fs::write(p.join("a.txt"), "edited\n").unwrap();
    let user_wt = scratch.path().join("mine");
    sh(
        p,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "mine",
            user_wt.to_str().unwrap(),
        ],
    );
    std::fs::write(user_wt.join("a.txt"), "mine\n").unwrap();
    let force = git_cow::Options {
        force: 1,
        ..Default::default()
    };
    for (i, base) in [p.to_path_buf(), user_wt.clone()].iter().enumerate() {
        let wt = scratch.path().join(format!("wt-{i}"));
        let b = format!("b-{i}");
        let res = git_cow::add_with(p, base, "origin/main", &wt, Some(&b), None, &force);
        let e = res.expect_err("--force must not take a checkout");
        assert!(refused_for_good(&e), "{e}");
        assert!(no_cli_advice(&e), "{e}");
        assert!(!wt.exists());
    }
    sh(p, &["config", "cow.base", p.to_str().unwrap()]);
    let out = Command::new(env!("CARGO_BIN_EXE_git-cow"))
        .args(["add", "--force", "-b", "z"])
        .arg(scratch.path().join("z"))
        .current_dir(p)
        .output()
        .unwrap();
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("cow.base") && !stderr.contains("--force"),
        "{stderr}"
    );
    assert_eq!(
        std::fs::read_to_string(p.join("a.txt")).unwrap(),
        "edited\n"
    );
    assert_eq!(
        std::fs::read_to_string(user_wt.join("a.txt")).unwrap(),
        "mine\n"
    );
    let head = Command::new("git")
        .args(["symbolic-ref", "HEAD"])
        .current_dir(p)
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&head.stdout).trim(),
        "refs/heads/feature"
    );
    sh(&user_wt, &["symbolic-ref", "-q", "HEAD"]);
}

// Clones with one directory name share the default extra checkout path, as they did before
#[test]
fn two_repositories_share_one_template_path() {
    let (_r1, one, scratch) = setup();
    let (_r2, two, _s2) = setup();
    if !supported(scratch.path()) {
        return;
    }
    let tpl = scratch.path().join(".git-cow/api");
    for (i, repo) in [one.path(), two.path()].iter().enumerate() {
        let wt = scratch.path().join(format!("wt-{i}"));
        git_cow::add(
            repo,
            &tpl,
            "origin/main",
            &wt,
            Some(&format!("b-{i}")),
            None,
        )
        .expect("a template of another repository is rebuilt");
        assert!(clean(&wt));
        let common = Command::new("git")
            .args(["rev-parse", "--path-format=absolute", "--git-common-dir"])
            .current_dir(&wt)
            .output()
            .unwrap();
        let common = std::fs::canonicalize(String::from_utf8_lossy(&common.stdout).trim()).unwrap();
        assert_eq!(common, std::fs::canonicalize(repo.join(".git")).unwrap());
    }
}

// A probe that cannot write is a clone error, not a volume without cloning, and falls back
#[test]
fn unwritable_template_parent_falls_back_with_the_reason() {
    #[cfg(unix)]
    {
        let uid = Command::new("id").arg("-u").output().unwrap();
        // root writes through mode 555
        if String::from_utf8_lossy(&uid.stdout).trim() == "0" {
            return;
        }
    }
    let (_r, project, scratch) = setup();
    let parent = scratch.path().join("ro");
    std::fs::create_dir(&parent).unwrap();
    deny_writes(&parent);
    let wt = scratch.path().join("wt");
    let res = git_cow::add_or_plain(
        project.path(),
        &parent.join("p"),
        "origin/main",
        &wt,
        Some("ro"),
        None,
        &git_cow::Options::default(),
    );
    allow_writes(&parent);
    match res {
        Ok(git_cow::Added::Plain(why)) => assert!(!git_cow::is_unsupported(&why), "{why}"),
        other => panic!("expected a plain add, got {other:?}"),
    }
    assert!(wt.join("a.txt").exists());
}

// git-cow moves a template aside before deleting it, so a delete cut short never leaves files at the path
#[test]
fn a_template_set_aside_for_deletion_never_blocks_an_add() {
    let (_r, project, scratch) = setup();
    if !supported(scratch.path()) {
        return;
    }
    let tpl = scratch.path().join(".git-cow/p");
    let aside = scratch.path().join(".git-cow/.p.trash");
    std::fs::create_dir_all(aside.join("src")).unwrap();
    std::fs::write(aside.join("src/half.txt"), "x").unwrap();
    let wt = scratch.path().join("wt");
    git_cow::add(project.path(), &tpl, "origin/main", &wt, Some("wt"), None).unwrap();
    assert!(!aside.exists(), "the leftover was not cleaned");
    git_cow::remove_template(project.path(), &tpl).unwrap();
    assert!(!tpl.exists() && !aside.exists());
}

// A refusal --force does not lift
fn refused_for_good(e: &std::io::Error) -> bool {
    e.get_ref()
        .and_then(|i| i.downcast_ref::<git_cow::Foreign>())
        .is_some_and(|f| !matches!(f, git_cow::Foreign::Files(_)))
}

// The library leaves the advice to its caller, the CLI or another tool
fn no_cli_advice(e: &std::io::Error) -> bool {
    let m = e.to_string();
    !m.contains("--force") && !m.contains("cow.base")
}

fn forced() -> git_cow::Options {
    git_cow::Options {
        force: 1,
        ..Default::default()
    }
}

// --force deletes the template path before any checkout runs, and never one with tracked files
#[test]
fn force_never_touches_a_checkout_around_the_template() {
    let (_r, project, scratch) = setup();
    if !supported(scratch.path()) {
        return;
    }
    let p = project.path();
    std::fs::create_dir_all(p.join("src")).unwrap();
    std::fs::write(p.join("src/lib.txt"), "lib\n").unwrap();
    sh(p, &["add", "src"]);
    sh(p, &["commit", "-q", "-m", "src"]);
    std::fs::write(p.join("a.txt"), "edited\n").unwrap();
    std::fs::create_dir_all(p.join("sub/.git")).unwrap();

    let res = git_cow::add_with(
        p,
        &p.join("sub"),
        "origin/main",
        &scratch.path().join("w1"),
        Some("w1"),
        None,
        &forced(),
    );
    assert!(
        res.is_ok(),
        "an empty junk .git is a directory of files: {res:?}"
    );
    assert_eq!(
        std::fs::read_to_string(p.join("a.txt")).unwrap(),
        "edited\n"
    );
    sh(p, &["symbolic-ref", "-q", "HEAD"]);

    let res = git_cow::add_with(
        p,
        &p.join("src"),
        "origin/main",
        &scratch.path().join("w2"),
        Some("w2"),
        None,
        &forced(),
    );
    let e = res.expect_err("tracked files are never replaced");
    assert!(refused_for_good(&e), "{e}");
    assert_eq!(
        std::fs::read_to_string(p.join("src/lib.txt")).unwrap(),
        "lib\n"
    );
}

#[test]
fn force_never_replaces_a_bare_repository() {
    let (remote, project, scratch) = setup();
    if !supported(scratch.path()) {
        return;
    }
    let res = git_cow::add_with(
        project.path(),
        remote.path(),
        "origin/main",
        &scratch.path().join("w"),
        Some("w"),
        None,
        &forced(),
    );
    let e = res.expect_err("a bare repository is never replaced");
    assert!(refused_for_good(&e), "{e}");
    assert!(remote.path().join("HEAD").is_file());
    sh(
        remote.path(),
        &["rev-parse", "--verify", "-q", "refs/heads/main"],
    );
}

// The lock file next to a path shows git-cow made a template there, so what is left of it is rebuilt
#[test]
fn a_folder_with_a_stale_lock_needs_force() {
    let (_r, project, scratch) = setup();
    if !supported(scratch.path()) {
        return;
    }
    let tpl = scratch.path().join(".git-cow/p");
    std::fs::create_dir_all(tpl.join("src")).unwrap();
    std::fs::write(tpl.join("src/half.txt"), "x").unwrap();
    std::fs::write(scratch.path().join(".git-cow/.p.lock"), "").unwrap();
    // the lock outlives the template, so beside a folder with no `.git` it proves nothing
    let wt = scratch.path().join("wt");
    let res = git_cow::add(project.path(), &tpl, "origin/main", &wt, Some("wt"), None);
    assert!(
        res.is_err(),
        "a stale lock let git-cow take a folder of files"
    );
    assert!(git_cow::remove_template(project.path(), &tpl).is_err());
    assert!(tpl.join("src/half.txt").exists());
    git_cow::add_with(
        project.path(),
        &tpl,
        "origin/main",
        &wt,
        Some("wt"),
        None,
        &forced(),
    )
    .expect("--force replaces it");
    assert!(!tpl.join("src/half.txt").exists());
    assert!(clean(&wt));
}

// A checkout git cannot read is never treated as a broken template and deleted
#[test]
fn a_checkout_git_cannot_read_is_left_alone() {
    let (_r, project, scratch) = setup();
    if !supported(scratch.path()) {
        return;
    }
    let odd = scratch.path().join("odd");
    std::fs::create_dir(&odd).unwrap();
    sh(&odd, &["init", "-q"]);
    sh(&odd, &["config", "core.repositoryformatversion", "1"]);
    sh(&odd, &["config", "extensions.zzzunknown", "true"]);
    std::fs::write(odd.join("u.txt"), "u\n").unwrap();

    let other = scratch.path().join("other");
    std::fs::create_dir(&other).unwrap();
    sh(&other, &["init", "-q", "-b", "main"]);
    sh(
        &other,
        &[
            "-c",
            "user.email=t@t.com",
            "-c",
            "user.name=T",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "i",
        ],
    );
    let mine = scratch.path().join("mine");
    sh(
        &other,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "mine",
            mine.to_str().unwrap(),
        ],
    );
    std::fs::write(mine.join("mine.txt"), "mine\n").unwrap();
    std::fs::rename(&other, scratch.path().join("moved")).unwrap();

    for (i, base) in [&odd, &mine].iter().enumerate() {
        let res = git_cow::add_with(
            project.path(),
            base,
            "origin/main",
            &scratch.path().join(format!("w{i}")),
            Some(&format!("w{i}")),
            None,
            &forced(),
        );
        assert!(res.is_err(), "{} was taken", base.display());
    }
    assert_eq!(std::fs::read_to_string(odd.join("u.txt")).unwrap(), "u\n");
    assert_eq!(
        std::fs::read_to_string(mine.join("mine.txt")).unwrap(),
        "mine\n"
    );
}

#[test]
fn force_replaces_a_file_at_the_template_path_and_leaves_nothing_aside() {
    let (_r, project, scratch) = setup();
    if !supported(scratch.path()) {
        return;
    }
    let tpl = scratch.path().join("tfile");
    std::fs::write(&tpl, "x").unwrap();
    git_cow::add_with(
        project.path(),
        &tpl,
        "origin/main",
        &scratch.path().join("w"),
        Some("w"),
        None,
        &forced(),
    )
    .unwrap();
    assert!(tpl.join(".git").is_file());
    assert!(!scratch.path().join(".tfile.trash").exists());
}

// -f -f is git's way to add over a locked missing worktree, and git-cow passes it through
#[test]
fn cli_double_force_reaches_git() {
    let (_r, project, scratch) = setup();
    let lk = scratch.path().join("lk");
    sh(
        project.path(),
        &[
            "worktree",
            "add",
            "-q",
            "--lock",
            "-b",
            "lk",
            lk.to_str().unwrap(),
        ],
    );
    std::fs::rename(&lk, scratch.path().join("lk-gone")).unwrap();
    let st = Command::new(env!("CARGO_BIN_EXE_git-cow"))
        .args(["add", "-f", "-f", "-b", "lk2"])
        .arg(&lk)
        .current_dir(project.path())
        .status()
        .unwrap();
    assert!(st.success());
    assert_eq!(std::fs::read_to_string(lk.join("a.txt")).unwrap(), "a\n");
}

// Without -b, git makes a branch named after the path, and a failed add deletes it too
#[test]
fn failed_add_without_b_leaves_no_branch() {
    let (_r, project, scratch) = setup();
    let wt = scratch.path().join("gone");
    sh(
        project.path(),
        &["worktree", "add", "-q", "-b", "first", wt.to_str().unwrap()],
    );
    std::fs::rename(&wt, scratch.path().join("elsewhere")).unwrap();
    let res = git_cow::add_or_plain(
        project.path(),
        &scratch.path().join(".git-cow/p"),
        "origin/main",
        &wt,
        None,
        None,
        &git_cow::Options::default(),
    );
    assert!(res.is_err());
    assert!(
        !has_branch(project.path(), "gone"),
        "a failed add left the branch git named after the path"
    );
}

// A folder of files is only replaced when no checkout or repository sits anywhere inside it.
// Every path here is inside `scratch`, so a regression can only delete test folders
#[test]
fn force_never_deletes_checkouts_below_the_template_path() {
    let (_r, project, scratch) = setup();
    if !supported(scratch.path()) {
        return;
    }
    let outer = scratch.path().join("outer");
    let repo = outer.join("repo");
    std::fs::create_dir_all(&outer).unwrap();
    sh(
        &outer,
        &["clone", "-q", project.path().to_str().unwrap(), "repo"],
    );
    std::fs::write(outer.join("marker.txt"), "m\n").unwrap();
    let folder = scratch.path().join("wts");
    let inner = folder.join("feat");
    std::fs::create_dir_all(&folder).unwrap();
    sh(
        &repo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "feat",
            inner.to_str().unwrap(),
        ],
    );
    std::fs::write(inner.join("a.txt"), "edit\n").unwrap();
    let projects = scratch.path().join("projects");
    std::fs::create_dir_all(projects.join("other")).unwrap();
    sh(&projects.join("other"), &["init", "-q"]);
    std::fs::write(projects.join("other/o.txt"), "o\n").unwrap();
    // `..` names `outer`, which holds the repository
    let dotdot = repo.join("..");

    for (i, base) in [&folder, &projects, &dotdot].iter().enumerate() {
        let wt = scratch.path().join(format!("w{i}"));
        let res = git_cow::add_with(
            &repo,
            base,
            "origin/main",
            &wt,
            Some(&format!("w{i}")),
            None,
            &forced(),
        );
        let e = res.expect_err("a folder holding checkouts is never replaced");
        assert!(refused_for_good(&e), "{e}");
    }
    assert_eq!(
        std::fs::read_to_string(inner.join("a.txt")).unwrap(),
        "edit\n"
    );
    assert_eq!(
        std::fs::read_to_string(projects.join("other/o.txt")).unwrap(),
        "o\n"
    );
    assert_eq!(
        std::fs::read_to_string(outer.join("marker.txt")).unwrap(),
        "m\n"
    );
    assert!(repo.join(".git").is_dir() && repo.join("a.txt").exists());
}

// A worktree mid-rebase is detached, and still the user's even with a lock beside it
#[test]
fn a_worktree_in_a_rebase_is_never_a_template() {
    let (_r, project, scratch) = setup();
    if !supported(scratch.path()) {
        return;
    }
    let tpl = scratch.path().join(".git-cow/p");
    sh(
        project.path(),
        &[
            "worktree",
            "add",
            "-q",
            "--detach",
            tpl.to_str().unwrap(),
            "origin/main",
        ],
    );
    std::fs::write(tpl.join("a.txt"), "resolving\n").unwrap();
    let gitdir = Command::new("git")
        .args(["rev-parse", "--absolute-git-dir"])
        .current_dir(&tpl)
        .output()
        .unwrap();
    let gitdir = std::path::PathBuf::from(String::from_utf8_lossy(&gitdir.stdout).trim());
    std::fs::write(scratch.path().join(".git-cow/.p.lock"), "").unwrap();
    for marker in [
        "CHERRY_PICK_HEAD",
        "REVERT_HEAD",
        "MERGE_HEAD",
        "BISECT_LOG",
    ] {
        std::fs::write(gitdir.join(marker), "").unwrap();
        let res = git_cow::add(
            project.path(),
            &tpl,
            "origin/main",
            &scratch.path().join("wt"),
            Some("wt"),
            None,
        );
        assert!(res.is_err(), "{marker} in progress");
        std::fs::remove_file(gitdir.join(marker)).unwrap();
    }
    for marker in ["sequencer", "rebase-apply"] {
        std::fs::create_dir(gitdir.join(marker)).unwrap();
        let res = git_cow::add(
            project.path(),
            &tpl,
            "origin/main",
            &scratch.path().join("wt"),
            Some("wt"),
            None,
        );
        assert!(res.is_err(), "{marker} in progress");
        std::fs::remove_dir(gitdir.join(marker)).unwrap();
    }
    std::fs::create_dir(gitdir.join("rebase-merge")).unwrap();
    let res = git_cow::add(
        project.path(),
        &tpl,
        "origin/main",
        &scratch.path().join("wt"),
        Some("wt"),
        None,
    );
    assert!(res.is_err());
    assert_eq!(
        std::fs::read_to_string(tpl.join("a.txt")).unwrap(),
        "resolving\n"
    );
}

// Any `.git` directory with something in it is a repository, even without HEAD
#[test]
fn force_never_deletes_a_checkout_missing_head() {
    let (_r, project, scratch) = setup();
    if !supported(scratch.path()) {
        return;
    }
    let other = scratch.path().join("other");
    sh(
        scratch.path(),
        &[
            "clone",
            "-q",
            project.path().to_str().unwrap(),
            other.to_str().unwrap(),
        ],
    );
    std::fs::rename(other.join(".git/HEAD"), scratch.path().join("HEAD-aside")).unwrap();
    let res = git_cow::add_with(
        project.path(),
        &other,
        "origin/main",
        &scratch.path().join("w"),
        Some("w"),
        None,
        &forced(),
    );
    assert!(res.is_err());
    assert!(other.join(".git/objects").is_dir() && other.join("a.txt").exists());
}

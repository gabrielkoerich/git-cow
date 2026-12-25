//! `git cow` where `git worktree` is expected: its subcommands, options, output and hook

#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Output, Stdio};

use crate::support::{clean, commit_on, cow, has_branch, ok, rev, setup, sh, supported};

fn git(dir: &Path, args: &[&str]) -> Output {
    Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap()
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn s(path: &Path) -> &str {
    path.to_str().unwrap()
}

fn porcelain(repo: &Path) -> String {
    text(&git(repo, &["worktree", "list", "--porcelain"]).stdout)
}

fn plain_worktree(repo: &Path, wt: &Path, branch: &str) {
    sh(repo, &["worktree", "add", "-q", "-b", branch, s(wt)]);
}

fn post_checkout_hook(dir: &Path, body: &str) {
    let hook = dir.join("post-checkout");
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(&hook, format!("#!/bin/sh\n{body}\n")).unwrap();
    #[cfg(unix)]
    std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
}

fn with_failing_checkout(p: &Path) {
    sh(p, &["config", "filter.boom.smudge", "false"]);
    sh(p, &["config", "filter.boom.clean", "cat"]);
    sh(p, &["config", "filter.boom.required", "true"]);
    sh(p, &["checkout", "-q", "-b", "clash", "origin/main"]);
    std::fs::write(p.join(".gitattributes"), "*.dat filter=boom\n").unwrap();
    std::fs::write(p.join("x.dat"), "x\n").unwrap();
    sh(p, &["add", "-A"]);
    sh(p, &["commit", "-q", "-m", "clash"]);
    sh(p, &["checkout", "-q", "--detach", "origin/main"]);
}

#[test]
fn list_prints_what_git_worktree_list_prints() {
    let (_r, project, scratch) = setup();
    let p = project.path();
    let wt = scratch.path().join("wts/a");
    ok(&cow(p, &["add", "-b", "feat/a", s(&wt)]));
    for args in [&["list"][..], &["list", "--porcelain"], &["list", "-v"]] {
        let mut same = vec!["worktree"];
        same.extend(args);
        assert_eq!(
            text(&cow(p, args).stdout),
            text(&git(p, &same).stdout),
            "{args:?}"
        );
    }
    assert!(text(&cow(p, &["list"]).stdout).contains("feat/a"));
    assert_eq!(
        cow(p, &["list", "--bogus"]).status.code(),
        git(p, &["worktree", "list", "--bogus"]).status.code()
    );
}

#[test]
fn lock_unlock_move_prune_and_repair_run_git_worktree() {
    let (_r, project, scratch) = setup();
    let p = project.path();
    let wt = scratch.path().join("a");
    plain_worktree(p, &wt, "a");
    ok(&cow(p, &["lock", "--reason", "busy", s(&wt)]));
    assert!(porcelain(p).contains("locked busy"));
    let again = cow(p, &["lock", "a"]);
    assert!(!again.status.success(), "a second lock fails as in git");
    assert_eq!(
        again.status.code(),
        git(p, &["worktree", "lock", "a"]).status.code()
    );
    ok(&cow(p, &["unlock", "a"]));
    assert!(!porcelain(p).contains("locked"));
    let moved = scratch.path().join("b");
    ok(&cow(p, &["move", "a", s(&moved)]));
    assert!(moved.join("a.txt").exists() && !wt.exists());
    ok(&cow(p, &["repair"]));
    std::fs::remove_dir_all(&moved).unwrap();
    ok(&cow(p, &["prune"]));
    assert!(!porcelain(p).contains("/b\n"), "prune left the worktree");
}

#[test]
fn move_and_remove_refuse_the_extra_checkout() {
    let (_r, project, scratch) = setup();
    if !supported(scratch.path()) {
        return;
    }
    let p = project.path();
    let wts = scratch.path().join("wts");
    ok(&cow(p, &["add", "-b", "feat/a", s(&wts.join("a"))]));
    let tpl = wts.join(".git-cow").join(p.file_name().unwrap());
    let elsewhere = scratch.path().join("elsewhere");
    let name = p.file_name().unwrap().to_str().unwrap();
    let other_case = format!(".GIT-COW/{}", name.to_uppercase());
    for args in [
        &["move", s(&tpl), s(&elsewhere)][..],
        &["move", s(&tpl), "--", s(&elsewhere)],
        &["move", "--force", s(&tpl), "-f", "--", s(&elsewhere)],
        &["remove", s(&tpl)],
        &["remove", "-f", "-f", s(&tpl)],
    ] {
        let out = cow(p, args);
        assert!(!out.status.success(), "{args:?}");
        let said = text(&out.stderr);
        assert!(said.contains("extra checkout"), "{said}");
    }
    let moved = cow(p, &["move", &other_case, s(&elsewhere)]);
    assert!(
        !moved.status.success(),
        "the suffix in another case moved it"
    );
    assert!(tpl.join("a.txt").exists() && !elsewhere.exists());

    ok(&cow(p, &["add", "-b", "dashed", "--", "-wts/a"]));
    let dashed = format!("-wts/.git-cow/{name}");
    for mark in ["--", "--end-of-options"] {
        let out = cow(p, &["move", mark, &dashed, s(&elsewhere)]);
        let said = text(&out.stderr);
        assert!(!out.status.success(), "{mark}");
        assert!(said.contains("extra checkout"), "{mark}: {said}");
    }
    assert!(p.join(&dashed).join("a.txt").exists() && !elsewhere.exists());

    let built = wts.join("a/out");
    std::fs::create_dir(&built).unwrap();
    std::fs::write(built.join("o.txt"), "o\n").unwrap();
    ok(&cow(p, &["remove", "--warm", s(&wts.join("a"))]));
    assert!(!wts.join("a").exists() && has_branch(p, "feat/a"));
    assert_eq!(
        std::fs::read_to_string(tpl.join("out/o.txt")).unwrap(),
        "o\n"
    );
}

#[test]
fn remove_keeps_the_branch_as_git_does() {
    let (_r, project, scratch) = setup();
    let p = project.path();
    let wt = scratch.path().join("a");
    plain_worktree(p, &wt, "merged-already");
    let out = cow(p, &["remove", s(&wt)]);
    assert!(ok(&out).is_empty() && out.stderr.is_empty());
    assert!(!wt.exists());
    assert!(has_branch(p, "merged-already"), "remove deleted the branch");
}

#[test]
fn remove_delete_branch_deletes_only_a_merged_branch() {
    let (_r, project, scratch) = setup();
    let p = project.path();
    let merged = scratch.path().join("merged");
    let unmerged = scratch.path().join("unmerged");
    plain_worktree(p, &merged, "feat/a");
    plain_worktree(p, &unmerged, "feat/b");
    commit_on(&unmerged, "b.txt");

    let dirty = merged.join("notes.txt");
    std::fs::write(&dirty, "keep\n").unwrap();
    let out = cow(p, &["remove", "--delete-branch", s(&merged)]);
    assert!(!out.status.success() && merged.exists());
    assert!(
        has_branch(p, "feat/a"),
        "a failed remove deleted the branch"
    );
    std::fs::remove_file(&dirty).unwrap();

    let out = cow(p, &["remove", "--delete-branch", s(&merged)]);
    assert!(ok(&out).is_empty() && out.stderr.is_empty());
    assert!(!merged.exists() && !has_branch(p, "feat/a"));

    let out = cow(p, &["remove", "--delete-branch", s(&unmerged)]);
    ok(&out);
    assert!(text(&out.stderr).contains("kept branch feat/b"));
    assert!(!unmerged.exists() && has_branch(p, "feat/b"));
}

#[test]
fn remove_takes_a_locked_worktree_only_with_two_f() {
    let (_r, project, scratch) = setup();
    let p = project.path();
    let wt = scratch.path().join("a");
    plain_worktree(p, &wt, "a");
    sh(p, &["worktree", "lock", s(&wt)]);
    assert!(!cow(p, &["remove", "-f", s(&wt)]).status.success());
    assert!(wt.exists(), "one -f removed a locked worktree");
    ok(&cow(p, &["remove", "-f", "--force", s(&wt)]));
    assert!(!wt.exists());

    plain_worktree(p, &wt, "b");
    sh(p, &["worktree", "lock", s(&wt)]);
    ok(&cow(p, &["remove", "-ff", s(&wt)]));
    assert!(!wt.exists(), "-ff is -f -f");
    for args in [&["remove"][..], &["remove", "--bogus", "a"]] {
        let mut same = vec!["worktree"];
        same.extend(args);
        let (ours, gits) = (cow(p, args), git(p, &same));
        assert_eq!(ours.status.code(), gits.status.code(), "{args:?}");
        assert_eq!(text(&ours.stderr), text(&gits.stderr), "{args:?}");
    }
    let warm = cow(p, &["remove", "--warm", "--bogus", "a"]);
    assert_eq!(warm.status.code(), Some(129));
    assert!(text(&warm.stderr).contains("bogus"));
}

#[test]
fn remove_finds_a_worktree_by_suffix_and_with_its_folder_gone() {
    let (_r, project, scratch) = setup();
    let p = project.path();
    let deep = scratch.path().join("deep/login");
    plain_worktree(p, &deep, "login");
    ok(&cow(p, &["remove", "login"]));
    assert!(!deep.exists());

    plain_worktree(p, &deep, "again");
    std::fs::create_dir(p.join("login")).unwrap();
    for arg in ["login/", s(p)] {
        let (ours, gits) = (
            cow(p, &["remove", arg]),
            git(p, &["worktree", "remove", arg]),
        );
        assert!(!ours.status.success(), "{arg}");
        assert_eq!(ours.status.code(), gits.status.code(), "{arg}");
    }
    assert!(deep.join("a.txt").exists() && p.join("a.txt").exists());

    let gone = scratch.path().join("gone");
    plain_worktree(p, &gone, "gone");
    std::fs::remove_dir_all(&gone).unwrap();
    let out = cow(p, &["remove", "--warm", s(&gone)]);
    assert!(!out.status.success(), "nothing is left to warm from");
    assert!(porcelain(p).contains("/gone\n"));
    ok(&cow(p, &["remove", s(&gone)]));
    assert!(!porcelain(p).contains("/gone\n"));
}

#[test]
fn add_prints_what_git_worktree_add_prints() {
    let (_r, project, scratch) = setup();
    let p = project.path();
    let wts = scratch.path().join("wts");
    let ours = cow(p, &["add", "-b", "loud", s(&wts.join("loud"))]);
    let gits = git(
        p,
        &["worktree", "add", "-b", "plain", s(&wts.join("plain"))],
    );
    assert!(ours.status.success());
    assert!(text(&gits.stdout).starts_with("HEAD is now at "));
    assert_eq!(text(&ours.stdout), text(&gits.stdout));
    let preparing = text(&gits.stderr).replace("plain", "loud");
    let said = text(&ours.stderr);
    assert!(said.contains(preparing.trim()), "{said}");

    let quiet = cow(p, &["add", "-q", "-b", "quiet", s(&wts.join("quiet"))]);
    assert!(quiet.status.success() && quiet.stdout.is_empty());
    let said = text(&quiet.stderr);
    assert!(!said.contains("quiet'"), "{said}");
}

#[test]
fn add_clones_for_every_option_and_spelling() {
    let (_r, project, scratch) = setup();
    let p = project.path();
    let cloned = supported(scratch.path());
    let wts = scratch.path().join("wts");
    commit_on(p, "ahead.txt");
    sh(p, &["branch", "reset", "HEAD"]);
    std::fs::create_dir(p.join("out")).unwrap();
    std::fs::write(p.join("out/o.txt"), "o\n").unwrap();
    let cases: [(&str, &[&str]); 9] = [
        ("glued", &["-bglued"]),
        ("combined", &["-fb", "combined"]),
        ("abbreviated", &["--det"]),
        ("locked", &["--lock", "--reason=why", "-b", "locked"]),
        ("reset", &["-B", "reset"]),
        ("tracked", &["--track", "-b", "tracked"]),
        ("checkout", &["--checkout", "-b", "checkout"]),
        ("unforced", &["-f", "--no-force", "-b", "unforced"]),
        ("dashes", &["--lock", "--reason", "--", "-b", "dashes"]),
    ];
    for (name, options) in cases {
        let wt = wts.join(name);
        let mut args = vec!["add"];
        args.extend(options);
        args.extend([s(&wt), "origin/main"]);
        let out = cow(p, &args);
        let said = text(&out.stderr);
        assert!(out.status.success(), "{name}: {said}");
        assert_eq!(std::fs::read_to_string(wt.join("a.txt")).unwrap(), "a\n");
        assert!(!wt.join("ahead.txt").exists() && clean(&wt), "{name}");
        assert_eq!(wt.join("out/o.txt").exists(), cloned, "{name}: {said}");
    }
    let held = cow(
        p,
        &["add", "-f", "--no-force", s(&wts.join("held")), "main"],
    );
    assert!(!held.status.success(), "--no-force left the force on");
    let late = wts.join("late");
    ok(&cow(p, &["add", s(&late), "-b", "late"]));
    assert!(late.join("ahead.txt").exists() && has_branch(p, "late"));

    let detached = git(&wts.join("abbreviated"), &["symbolic-ref", "-q", "HEAD"]);
    assert!(
        !detached.status.success(),
        "--det left a branch checked out"
    );
    assert!(porcelain(p).contains("locked why"));
    assert_eq!(rev(p, "reset"), rev(p, "origin/main"));
    assert_eq!(rev(p, "tracked@{upstream}"), rev(p, "origin/main"));

    ok(&cow(p, &["add", "-b", "dash", "--", "-dash"]));
    assert!(p.join("-dash/a.txt").exists());
    ok(&cow(p, &["remove", "--", "-dash"]));
    assert!(!p.join("-dash").exists());
}

#[test]
fn add_hands_what_it_cannot_clone_to_git() {
    let (_r, project, scratch) = setup();
    let p = project.path();
    let wts = scratch.path().join("wts");
    let empty = wts.join("empty");
    ok(&cow(p, &["add", "--no-checkout", "-b", "empty", s(&empty)]));
    assert!(empty.join(".git").exists() && !empty.join("a.txt").exists());
    let unborn = wts.join("unborn");
    ok(&cow(p, &["add", "--orphan", "-b", "unborn", s(&unborn)]));
    assert!(
        !git(&unborn, &["rev-parse", "-q", "--verify", "HEAD"])
            .status
            .success()
    );

    let help = cow(p, &["add", "-h"]);
    let gits = git(p, &["worktree", "add", "-h"]);
    assert_eq!(help.status.code(), gits.status.code());
    assert_eq!(text(&help.stdout), text(&gits.stdout));
    assert!(text(&help.stdout).contains("git worktree add"));
    for refused in [
        &["-b", "one", "-B", "two", s(&wts.join("both"))][..],
        &["--bogus", s(&wts.join("bogus"))],
        &[s(&wts.join("many")), "main", "extra"],
    ] {
        let mut ours = vec!["add"];
        ours.extend(refused);
        let mut gits = vec!["worktree", "add"];
        gits.extend(refused);
        let out = cow(p, &ours);
        assert!(!out.status.success(), "{refused:?}");
        assert_eq!(out.status.code(), git(p, &gits).status.code());
    }
    assert!(!has_branch(p, "one") && !has_branch(p, "two"));
}

#[test]
fn failed_add_puts_a_reset_branch_back_and_leaves_no_locked_worktree() {
    let (_r, project, scratch) = setup();
    let p = project.path();
    with_failing_checkout(p);
    sh(p, &["branch", "moved", "origin/main"]);
    let was = rev(p, "moved");
    let wt = scratch.path().join("t1");
    for options in [
        &["-B", "moved"][..],
        &["-B", "fresh"],
        &["--lock", "-b", "locked"],
    ] {
        let mut args = vec!["add"];
        args.extend(options);
        args.extend([s(&wt), "clash"]);
        assert!(!cow(p, &args).status.success(), "{options:?}");
        assert!(!wt.exists(), "{options:?} left its folder");
        assert!(
            !porcelain(p).contains("/t1\n"),
            "{options:?} left its registration"
        );
    }
    assert_eq!(rev(p, "moved"), was, "-B left the branch moved");
    assert!(!has_branch(p, "fresh") && !has_branch(p, "locked"));

    let full = scratch.path().join("full");
    std::fs::create_dir(&full).unwrap();
    std::fs::write(full.join("f"), "f\n").unwrap();
    let plain = ["add", "--no-checkout", "-B", "moved", s(&full), "clash"];
    assert!(!cow(p, &plain).status.success());
    assert_eq!(rev(p, "moved"), was, "a plain -B left the branch moved");

    sh(p, &["checkout", "-q", "-b", "previous"]);
    sh(p, &["checkout", "-q", "-"]);
    let was = rev(p, "previous");
    for flag in ["-b", "-B"] {
        let out = cow(p, &["add", flag, "@{-1}", s(&wt), "clash"]);
        assert!(!out.status.success() && !wt.exists(), "{flag}");
        assert_eq!(
            rev(p, "previous"),
            was,
            "{flag} @{{-1}} changed that branch"
        );
    }

    let opts = git_cow::Options {
        reset_branch: true,
        ..git_cow::Options::default()
    };
    let res = git_cow::add_or_plain(
        p,
        &scratch.path().join(".git-cow/p"),
        "origin/main",
        &wt,
        Some("moved"),
        Some("clash"),
        &opts,
    );
    assert!(res.is_err());
    assert_eq!(rev(p, "moved"), was, "add_or_plain left the branch moved");
}

#[cfg(unix)]
#[test]
fn failed_add_keeps_a_branch_another_add_made_meanwhile() {
    let (_r, project, scratch) = setup();
    let p = project.path();
    ok(&cow(
        p,
        &["add", "-b", "first", s(&scratch.path().join("first"))],
    ));
    let path = std::env::var("PATH").unwrap();
    let real = std::env::split_paths(&path)
        .map(|dir| dir.join("git"))
        .find(|git| git.is_file())
        .unwrap();
    let bin = scratch.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    let wrapper = format!(
        "#!/bin/sh\ncase \" $* \" in *' worktree add '*) '{0}' branch \"$RACE\" ;; esac\nexec '{0}' \"$@\"\n",
        s(&real)
    );
    std::fs::write(bin.join("git"), wrapper).unwrap();
    let mode = std::fs::Permissions::from_mode(0o755);
    std::fs::set_permissions(bin.join("git"), mode).unwrap();
    for (cloning, branch) in [("0", "plain"), ("1", "cloned")] {
        let out = Command::new(env!("CARGO_BIN_EXE_git-cow"))
            .args(["add", "-b", branch, s(&scratch.path().join(branch))])
            .env("GIT_COW", cloning)
            .env("RACE", branch)
            .env("PATH", format!("{}:{path}", s(&bin)))
            .current_dir(p)
            .output()
            .unwrap();
        assert!(!out.status.success(), "{branch}");
        assert!(has_branch(p, branch), "{branch}: {}", text(&out.stderr));
    }
}

#[test]
fn an_upstream_git_cannot_write_fails_the_add_as_git_does() {
    let (_r, project, scratch) = setup();
    let p = project.path();
    std::fs::write(p.join(".git/config.lock"), "").unwrap();
    let add = |branch: &'static str| {
        let wt = scratch.path().join(branch);
        let args = ["add", "--track", "-b", branch, s(&wt), "origin/main"];
        args.map(str::to_string)
    };
    let theirs = add("one").map(|arg| arg.replace("one", "two"));
    let theirs = Command::new("git")
        .arg("worktree")
        .args(&theirs)
        .current_dir(p)
        .output()
        .unwrap();
    let ours = cow(p, &add("one").each_ref().map(String::as_str));
    assert_eq!(ours.status.code(), theirs.status.code());
    assert_eq!(
        text(&ours.stderr).replace("one", "two"),
        text(&theirs.stderr)
    );

    let tpl = scratch.path().join(".git-cow/p");
    let opts = git_cow::Options {
        git_args: vec!["--track".to_string()],
        ..git_cow::Options::default()
    };
    let wt = scratch.path().join("lib");
    let start = "origin/main";
    let e = git_cow::add_or_plain(p, &tpl, start, &wt, Some("lib"), Some(start), &opts)
        .unwrap_err()
        .to_string();
    assert!(!e.contains("already exists"), "{e}");
}

#[test]
fn add_runs_the_post_checkout_hook_as_git_does() {
    let (_r, project, scratch) = setup();
    let p = project.path();
    let log = scratch.path().join("hook.log");
    let body = format!(
        "echo \"$@\" >> hook-ran.txt\ngit config core.hooksPath >> hook-ran.txt\npwd >> '{}'",
        s(&log)
    );
    post_checkout_hook(&p.join(".git/hooks"), &body);
    let ran = |wt: &Path| {
        let head = rev(wt, "HEAD");
        assert_eq!(
            std::fs::read_to_string(wt.join("hook-ran.txt")).unwrap(),
            format!("{} {head} 1\n", "0".repeat(head.len()))
        );
    };

    let wt = scratch.path().join("wts/hooked");
    ok(&cow(p, &["add", "-b", "hooked", s(&wt)]));
    ran(&wt);
    let second = scratch.path().join("wts/second");
    ok(&cow(p, &["add", "-b", "second", s(&second)]));
    ran(&second);
    let folders = std::fs::read_to_string(&log).unwrap();
    assert_eq!(folders.lines().count(), 2, "{folders}");

    let config_log = scratch.path().join("config-hook.log");
    let command = format!("pwd >> '{}'; true", s(&config_log));
    sh(p, &["config", "hook.logged.event", "post-checkout"]);
    sh(p, &["config", "hook.logged.command", &command]);
    let third = scratch.path().join("wts/third");
    ok(&cow(p, &["add", "-b", "third", s(&third)]));
    let folders = std::fs::read_to_string(&config_log).unwrap_or_default();
    assert!(!folders.contains(".git-cow"), "{folders}");
    sh(p, &["config", "--remove-section", "hook.logged"]);
    std::fs::remove_file(&log).unwrap();

    let bare = scratch.path().join("bare.git");
    sh(p, &["clone", "-q", "--bare", ".", s(&bare)]);
    post_checkout_hook(&bare.join("hooks"), &body);
    let from_bare = scratch.path().join("bares/w");
    ok(&cow(&bare, &["add", "-b", "from-bare", s(&from_bare)]));
    ran(&from_bare);
    let folders = std::fs::read_to_string(&log).unwrap();
    assert_eq!(folders.lines().count(), 1, "{folders}");
    if supported(scratch.path()) {
        let detached = scratch.path().join("detached");
        let opts = git_cow::Options {
            hook: true,
            ..git_cow::Options::default()
        };
        git_cow::add_from_checkout(p, &detached, "origin/main", &opts).unwrap();
        ran(&detached);
    }

    post_checkout_hook(&p.join("untracked"), "echo ran > untracked-hook.txt");
    sh(p, &["config", "core.hooksPath", "untracked"]);
    let relative = scratch.path().join("wts/relative");
    ok(&cow(p, &["add", "-b", "relative", s(&relative)]));
    assert!(relative.join("untracked-hook.txt").exists());
}

#[test]
fn a_failing_hook_sets_the_exit_status_and_keeps_the_worktree_and_branch() {
    let (_r, project, scratch) = setup();
    let p = project.path();
    commit_on(p, "ahead.txt");
    sh(p, &["branch", "existing", "origin/main"]);
    post_checkout_hook(&p.join(".git/hooks"), "exit 3");
    let cloned = scratch.path().join("wts/c1");
    let out = cow(p, &["add", "-b", "c1", s(&cloned)]);
    assert_eq!(out.status.code(), Some(3), "{}", text(&out.stderr));
    assert!(cloned.join("a.txt").exists() && has_branch(p, "c1"));
    let tpl = scratch.path().join(".git-cow/p");
    let opts = git_cow::Options {
        hook: true,
        ..git_cow::Options::default()
    };
    let lib = scratch.path().join("lib");
    git_cow::add_or_plain(p, &tpl, "origin/main", &lib, Some("lib"), None, &opts).unwrap();
    assert!(lib.join("a.txt").exists());

    let wt = scratch.path().join("w1");
    let plain = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_git-cow"))
            .args(args)
            .env("GIT_COW", "0")
            .current_dir(p)
            .output()
            .unwrap()
    };
    let out = plain(&["add", "-B", "existing", s(&wt), "HEAD"]);
    assert_eq!(out.status.code(), Some(3), "{}", text(&out.stderr));
    assert_eq!(rev(p, "existing"), rev(p, "HEAD"), "the branch moved back");
    assert!(clean(&wt));

    post_checkout_hook(&p.join(".git/hooks"), "exit 0");
    let made = plain(&["add", "-b", "w2", s(&scratch.path().join("w2"))]);
    assert!(made.status.success());
    assert!(text(&made.stderr).contains("GIT_COW=0, using git worktree add"));
    let quiet = plain(&["add", "-q", "-b", "w4", s(&scratch.path().join("w4"))]);
    assert!(quiet.status.success() && quiet.stdout.is_empty());
    assert_eq!(text(&quiet.stderr), "", "-q left the note");
    let refused = plain(&["add", s(&scratch.path().join("w3")), "no-such-commit"]);
    let gits = git(p, &["worktree", "add", "w3", "no-such-commit"]);
    assert_eq!(text(&refused.stderr), text(&gits.stderr));
    assert_eq!(refused.status.code(), gits.status.code());
}

#[test]
fn library_adds_run_the_hook_only_when_asked() {
    let (_r, project, scratch) = setup();
    if !supported(scratch.path()) {
        return;
    }
    let p = project.path();
    post_checkout_hook(&p.join(".git/hooks"), "echo ran > hook-ran.txt");
    let tpl = scratch.path().join(".git-cow/p");
    let default = git_cow::Options::default();
    let hooked = git_cow::Options {
        hook: true,
        ..git_cow::Options::default()
    };
    for (name, opts, runs) in [("off", &default, false), ("on", &hooked, true)] {
        let with = scratch.path().join(format!("with-{name}"));
        git_cow::add_with(p, &tpl, "origin/main", &with, Some(name), None, opts).unwrap();
        assert_eq!(with.join("hook-ran.txt").exists(), runs, "add_with {name}");
        let from = scratch.path().join(format!("from-{name}"));
        git_cow::add_from_checkout(p, &from, "HEAD", opts).unwrap();
        assert_eq!(from.join("hook-ran.txt").exists(), runs, "from {name}");
    }
}

#[test]
fn a_branch_before_follows_the_last_detach_option() {
    let (_r, project, scratch) = setup();
    let p = project.path();
    let wt = scratch.path().join("named");
    let with = |args: &[&str]| {
        let opts = git_cow::Options {
            git_args: args.iter().map(ToString::to_string).collect(),
            ..git_cow::Options::default()
        };
        git_cow::BranchBefore::of(p, &wt, None, None, &opts).is_some()
    };
    assert!(with(&[]) && with(&["--detach", "--no-detach"]));
    assert!(!with(&["--detach"]) && !with(&["--no-detach", "-d"]));
}

#[test]
fn add_honours_a_sparse_checkout() {
    let (_r, project, scratch) = setup();
    let p = project.path();
    for dir in ["keep", "skip"] {
        std::fs::create_dir(p.join(dir)).unwrap();
        std::fs::write(p.join(dir).join("f.txt"), "f\n").unwrap();
    }
    sh(p, &["add", "-A"]);
    sh(p, &["commit", "-q", "-m", "dirs"]);
    sh(p, &["sparse-checkout", "set", "--cone", "keep"]);
    let wt = scratch.path().join("wts/sparse");
    ok(&cow(p, &["add", "-b", "sparse", s(&wt)]));
    assert!(wt.join("keep/f.txt").exists() && wt.join("a.txt").exists());
    assert!(!wt.join("skip").exists(), "a folder outside the cone came");
    assert!(clean(&wt));
}

#[test]
fn add_brings_git_lfs_files() {
    let (_r, project, scratch) = setup();
    let p = project.path();
    if !git(p, &["lfs", "version"]).status.success() {
        return;
    }
    sh(p, &["lfs", "install", "--local"]);
    sh(p, &["lfs", "track", "*.bin"]);
    std::fs::write(p.join("big.bin"), "v1\n").unwrap();
    sh(p, &["add", "-A"]);
    sh(p, &["commit", "-q", "-m", "lfs"]);
    let wt = scratch.path().join("wts/lfs");
    ok(&cow(p, &["add", "-b", "lfs", s(&wt)]));
    assert_eq!(std::fs::read_to_string(wt.join("big.bin")).unwrap(), "v1\n");
    assert!(clean(&wt));
}

#[test]
fn output_into_a_closed_pipe_does_not_panic() {
    let (_r, project, scratch) = setup();
    let p = project.path();
    plain_worktree(p, &scratch.path().join("a"), "a");
    for args in [&["tree", "."][..], &["share"], &["cleanup", "-n"]] {
        let mut child = Command::new(env!("CARGO_BIN_EXE_git-cow"))
            .args(args)
            .current_dir(p)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        drop(child.stdout.take());
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success(), "{args:?}: {}", text(&out.stderr));
    }
}

#[test]
fn warm_says_how_a_worktree_elsewhere_gets_an_extra_checkout() {
    let (_r, project, scratch) = setup();
    let p = project.path();
    let wt = scratch.path().join("elsewhere");
    plain_worktree(p, &wt, "elsewhere");
    for args in [&["warm", s(&wt)][..], &["remove", "--warm", s(&wt)]] {
        let out = cow(p, args);
        assert!(!out.status.success(), "{args:?}");
        let said = text(&out.stderr);
        assert!(said.contains("cow.base"), "{said}");
    }
    assert!(wt.exists());
}

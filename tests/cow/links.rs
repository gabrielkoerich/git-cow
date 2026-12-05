//! Symlinks and junctions never lead a clone or the warm-up out of its folder

use crate::support::{dir_link, setup, sh, supported};

// The warm-up writes only inside the template, never through a link out of it: a tracked symlink,
// or on Windows a junction, since git cannot track one
#[test]
fn warm_never_writes_through_a_symlink_out_of_the_template() {
    let (_r, project, scratch) = setup();
    if !supported(scratch.path()) {
        return;
    }
    let p = project.path();
    let tpl = scratch.path().join(".git-cow/p");
    let victim = scratch.path().join("victim");
    std::fs::create_dir_all(victim.join("sub")).unwrap();
    std::fs::write(victim.join("sub/keep"), "keep\n").unwrap();
    #[cfg(unix)]
    {
        dir_link(&victim, &p.join("out"));
        std::fs::write(p.join(".gitignore"), "sub/\n").unwrap();
        sh(p, &["add", "-A"]);
        sh(p, &["commit", "-q", "-m", "out link"]);
        sh(p, &["push", "-q", "origin", "HEAD:main"]);
        sh(p, &["fetch", "-q", "origin"]);
        sh(p, &["checkout", "-q", "-b", "real"]);
        std::fs::remove_file(p.join("out")).unwrap();
        std::fs::create_dir_all(p.join("out/sub")).unwrap();
        std::fs::write(p.join("out/sub/build"), "b\n").unwrap();
        std::fs::write(p.join("out/x.txt"), "x\n").unwrap();
        sh(p, &["add", "-A"]);
        sh(p, &["commit", "-q", "-m", "real out"]);
    }
    #[cfg(windows)]
    {
        std::fs::write(p.join(".gitignore"), "sub/\n").unwrap();
        sh(p, &["add", "-A"]);
        sh(p, &["commit", "-q", "-m", "ignore sub"]);
        sh(p, &["push", "-q", "origin", "HEAD:main"]);
        sh(p, &["fetch", "-q", "origin"]);
        git_cow::add(
            p,
            &tpl,
            "origin/main",
            &scratch.path().join("first"),
            Some("first"),
            None,
        )
        .unwrap();
        dir_link(&victim, &tpl.join("out"));
        // A tracked file keeps `out` itself from being an ignored folder the warm-up replaces
        sh(p, &["checkout", "-q", "-b", "real"]);
        std::fs::create_dir_all(p.join("out/sub")).unwrap();
        std::fs::write(p.join("out/sub/build"), "b\n").unwrap();
        std::fs::write(p.join("out/x.txt"), "x\n").unwrap();
        sh(p, &["add", "-A"]);
        sh(p, &["commit", "-q", "-m", "real out"]);
    }
    let opts = git_cow::Options {
        warm_interval: std::time::Duration::ZERO,
        ..Default::default()
    };
    let _ = git_cow::add_with(
        p,
        &tpl,
        "origin/main",
        &scratch.path().join("w"),
        Some("w"),
        None,
        &opts,
    );
    assert_eq!(
        std::fs::read_to_string(victim.join("sub/keep")).unwrap(),
        "keep\n"
    );
}

// A junction out of the checkout never reaches the extra checkout or a worktree, so cleaning or
// removing them keeps its target, whatever a tool does with a junction it meets
#[cfg(windows)]
#[test]
fn a_junction_out_of_the_checkout_keeps_its_target() {
    let (_r, project, scratch) = setup();
    let p = project.path();
    let outside = scratch.path().join("outside");
    std::fs::create_dir(&outside).unwrap();
    std::fs::write(outside.join("keep"), "keep\n").unwrap();
    std::fs::create_dir(p.join("src")).unwrap();
    std::fs::write(p.join("src/main.txt"), "m\n").unwrap();
    sh(p, &["add", "src"]);
    sh(p, &["commit", "-q", "-m", "src"]);
    sh(p, &["push", "-q", "origin", "HEAD:main"]);
    sh(p, &["fetch", "-q", "origin"]);
    // One in a tracked folder, which the extra checkout is cloned from, and one in a build folder,
    // which the warm-up clones
    dir_link(&outside, &p.join("src/linked"));
    std::fs::create_dir(p.join("node")).unwrap();
    dir_link(&outside, &p.join("node/linked"));

    let tpl = scratch.path().join(".git-cow/p");
    let wt = scratch.path().join("wt");
    let added = git_cow::add_or_plain(
        p,
        &tpl,
        "origin/main",
        &wt,
        Some("wt"),
        None,
        &git_cow::Options::default(),
    )
    .unwrap();
    if supported(scratch.path()) {
        assert!(matches!(added, git_cow::Added::Cloned), "{added:?}");
    }
    for dir in [&tpl, &wt] {
        for link in ["src/linked", "node/linked"] {
            assert!(
                dir.join(link).symlink_metadata().is_err(),
                "{link} reached {}",
                dir.display()
            );
        }
    }
    sh(&wt, &["clean", "-fdx"]);
    if tpl.exists() {
        sh(&tpl, &["clean", "-fdx"]);
    }
    sh(p, &["worktree", "remove", "--force", wt.to_str().unwrap()]);
    assert!(!wt.exists());
    assert_eq!(
        std::fs::read_to_string(outside.join("keep")).unwrap(),
        "keep\n"
    );
}

// A junction inside a build folder, as pnpm makes, points at the same place in each copy
#[cfg(windows)]
#[test]
fn a_junction_inside_a_build_folder_points_into_its_copy() {
    let (_r, project, scratch) = setup();
    if !supported(scratch.path()) {
        return;
    }
    let p = project.path();
    std::fs::create_dir_all(p.join("node/.pnpm/pkg")).unwrap();
    std::fs::write(p.join("node/.pnpm/pkg/index.js"), "x\n").unwrap();
    dir_link(&p.join("node/.pnpm/pkg"), &p.join("node/pkg"));
    let tpl = scratch.path().join(".git-cow/p");
    let wt = scratch.path().join("wt");
    git_cow::add(p, &tpl, "origin/main", &wt, Some("wt"), None).unwrap();
    for dir in [&tpl, &wt] {
        assert_eq!(
            std::fs::canonicalize(dir.join("node/pkg")).unwrap(),
            std::fs::canonicalize(dir.join("node/.pnpm/pkg")).unwrap()
        );
    }
    // Git for Windows leaves a junction it cannot unlink, so only the sources are checked
    sh(p, &["worktree", "remove", "--force", wt.to_str().unwrap()]);
    for dir in [p, tpl.as_path()] {
        assert!(dir.join("node/pkg/index.js").is_file(), "{}", dir.display());
    }
}

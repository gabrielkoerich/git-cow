# git-cow

[![CI](https://github.com/gabrielkoerich/git-cow/actions/workflows/ci.yml/badge.svg)](https://github.com/gabrielkoerich/git-cow/actions/workflows/ci.yml) [![Release](https://img.shields.io/github/v/release/gabrielkoerich/git-cow)](https://github.com/gabrielkoerich/git-cow/releases/latest) [![crates.io](https://img.shields.io/crates/v/git-cow)](https://crates.io/crates/git-cow) [![docs.rs](https://img.shields.io/docsrs/git-cow)](https://docs.rs/git-cow) [![License](https://img.shields.io/crates/l/git-cow)](LICENSE)

Git worktrees that share their build output. git-cow keeps one extra checkout of each repository and makes every new worktree a copy-on-write clone of it. So `target/`, `node_modules` and other ignored folders take no extra disk until a build changes them. A worktree that would cost gigabytes starts at a few megabytes, and its first build is incremental.

```bash
git cow add -b feat/login                 # ~/.worktrees/<repo>/login
git cow add -b feat/login ../login        # any path, like git worktree add
git cow list                              # what git worktree list prints
git cow remove --warm ~/.worktrees/<repo>/login   # after a merge: give its build output to the extra checkout, then remove it
```

## Install

```bash
cargo install git-cow   # into ~/.cargo/bin
```

Git runs any program named `git-<name>` on your `PATH` as `git <name>`, so `git cow` works right after the install. If git says `cow` is not a git command, add `~/.cargo/bin` to your `PATH`:

```bash
export PATH="$HOME/.cargo/bin:$PATH"   # in your shell profile
```

For a different name, add an alias: `git config --global alias.wt '!git-cow'` makes `git wt add -b feat/x` work.

## Commands

| Command | What it does |
|---|---|
| `git cow add [<options>] [<path>] [<commit-ish>]` | Creates a worktree. It takes the options of `git worktree add` and prints what it prints, and the path is optional with `-b` or `-B`. `-f` also replaces an extra checkout path that holds files outside git. `--orphan` and `--no-checkout` make a plain worktree, with no clone |
| `git cow list`, `lock`, `unlock`, `move`, `prune`, `repair` | Run `git worktree` with the same arguments. `list` also shows the extra checkout, and `move` never moves it |
| `git cow remove [--warm] [--delete-branch] [-f] <worktree>` | `git worktree remove`, so the branch stays. `--warm` first gives the worktree's build output to the extra checkout. `--delete-branch` also deletes the branch if `git branch -d` finds it merged. It never removes the extra checkout or your main checkout. Also `rm` |
| `git cow warm <worktree>` | Gives a worktree's build output to the extra checkout, and keeps the worktree |
| `git cow cleanup [-n] [--yes] [--force] [<branch>]` | Removes worktrees and deletes local branches whose work is in `<branch>`, merged or squash-merged. The default is `origin/HEAD`, then `origin/main`, `origin/master`, `main` or `master`, and the plan names the branch it resolved to. It shows the plan first and asks, `-n` only shows it, `--yes` skips the question. A worktree with changes, also edits hidden by assume-unchanged or skip-worktree, stays unless `--force`, and so does one whose folder is missing. A locked worktree always stays, and so do one with submodules or another repository inside it, its own refs or a rebase, merge or bisect in progress, Claude Code's worktrees, the main checkout, the extra checkouts, the base branch, a branch a rebase works on and the worktree you run it from. Unmerged branches, also those whose upstream is gone, are listed and kept. It never deletes a branch on a remote. Every commit it lets go of stays under `refs/git-cow/deleted/<time>/`: each deleted branch, and each commit only a removed worktree's reflog held. `git gc` never prunes them, `git branch <name> refs/git-cow/deleted/<time>/branch/<name>` restores a branch, and `git for-each-ref refs/git-cow/deleted/` lists them all. A branch that makes the same change as one already squash-merged counts as squashed too. Ignored files in a removed worktree go with it. A branch counts as squash-merged when one base commit has its exact patch, replaying the branch onto that commit's parent gives the same tree, and no later commit reverts it. An undo hidden in other work goes unseen, and the work stays in the squash commit. Squash detection needs git 2.40 or later, older git keeps squash-merged branches and says so |
| `git cow tree [<folder>]` | Lists the worktrees of every repository in a folder, up to four levels down, and whether their work is merged or squash-merged. It reads only commits and refs in each repository it finds, never a worktree's files, so no filter or hook a repository sets runs. `git cow cleanup -n` in a repository shows which worktrees have changes |
| `git cow share [--global] [<dir>...]` | Lists the hidden folders that are shared, or adds one |

These are normal git worktrees, so every `git worktree` command works on them too. If you remove the extra checkout by hand, the next `add` makes a new one. To delete the branches of merged work, run `git cow cleanup`.

### In place of `git worktree`

Git ignores an alias named `worktree`, so use a shell function. This one works in zsh, bash, ksh and dash. Add it to `~/.zshenv` for zsh, or `~/.bashrc` for bash:

```sh
git() {
  if ! command -v git-cow >/dev/null; then
    command git "$@"
  elif [ "${1-}" = worktree ]; then
    shift
    command git cow "$@"
  elif [ "${1-}" = -C ] && [ "${3-}" = worktree ]; then
    (dir=$2 && shift 3 && command git -C "$dir" cow "$@")
  else
    command git "$@"
  fi
}
```

Programs that start git themselves still get plain git. `command git worktree` skips the function once.

### In Claude Code

Claude Code's Bash tool uses the function above. The worktrees it creates itself, as with `claude --worktree`, need these hooks in `~/.claude/settings.json`, and `jq`:

```json
{
  "hooks": {
    "WorktreeCreate": [{ "hooks": [{ "type": "command",
      "command": "cd \"$CLAUDE_PROJECT_DIR\" && n=$(jq -r .name) && git cow add -b \"worktree-$n\" \".claude/worktrees/$n\" >&2 && echo \"$PWD/.claude/worktrees/$n\"" }] }],
    "WorktreeRemove": [{ "hooks": [{ "type": "command",
      "command": "cd \"$CLAUDE_PROJECT_DIR\" && git cow remove \"$(jq -r .worktree_path)\"" }] }]
  }
}
```

A worktree with changes stays, and so does the branch of a removed one. Delete the `worktree-<name>` branch before you use the name again.

## How it works

1. git-cow keeps one extra checkout per repository, at `origin/HEAD`. It is a git worktree of your repository, so it uses your `.git` and the history is not stored twice. git-cow makes it by cloning your checkout and removing your edits and untracked files, so it takes disk only for the files that differ from `origin/HEAD`.
2. The extra checkout gets copy-on-write clones of your checkout's ignored folders, such as `target/` and `node_modules`. This runs at most once an hour by default (`cow.warmInterval`).
3. A new worktree is a copy-on-write clone of the extra checkout. macOS clones each folder in one `clonefile(2)` call. Linux uses `cp --reflink=always`. Windows walks the tree and clones each file's data with `FSCTL_DUPLICATE_EXTENTS_TO_FILE` on ReFS.
4. Git then rewrites only the files where your branch differs from the extra checkout.

If cloning is not possible, git-cow cleans up and runs plain `git worktree add` with your arguments.

Loose ignored files such as `.env` are never copied. Hidden folders are copied only when they are on the share list, because most of them hold tool or agent settings (`.claude`, `.codex`, `.aws`). The list starts with these build caches: `.uv-cache`, `.next`, `.turbo`, `.nuxt`, `.svelte-kit`, `.parcel-cache`, `.gradle`, `.mypy_cache`, `.ruff_cache` and `.pytest_cache`. Add more with `git cow share <dir>`. A `.venv` only works after a clone if it was created relocatable, because it stores absolute paths, so it is not on the list.

## Configuration

All settings are git config, per repository or `--global`. In a path, `{repo}` becomes the repository's name.

| Setting | Default | What it sets |
|---|---|---|
| `cow.root` | `~/.worktrees` | Where `add` puts a worktree when you give no path: `<root>/<repo>/<branch>`. With `{repo}` in it, `<root>/<branch>` |
| `cow.base` | `<worktree's parent>/.git-cow/<repo>` | Where the extra checkout lives |
| `cow.share` | | One extra hidden folder to share, per entry |
| `cow.warmInterval` | `1h` | How often `add` refreshes the extra checkout from your checkout: `0` (always), `30m`, `2h`, `never` |
| `GIT_COW=0` (environment) | | Turns cloning off |

The extra checkout sits next to the worktree, so tools with different layouts each get their own: `~/.worktrees/<repo>/.git-cow/<repo>` for `git cow add`, `<repo>/.claude/worktrees/.git-cow/<repo>` for Claude Code. Another extra checkout takes almost no disk, but each is refreshed on its own. To share one extra checkout per repository across tools:

```bash
git config --global cow.base '~/.orch/state/templates/{repo}'
```

The extra checkout and the worktrees must be on the same clone-capable volume: APFS on macOS, btrfs or XFS with `reflink=1` on Linux, or ReFS with block cloning on Windows (including ReFS Dev Drives). Put your main checkout on that volume too if you want to share its build output. When the extra checkout cannot be cloned to the worktree (for example, on NTFS, ext4, HFS+, or across volumes), git-cow uses `git worktree add` instead.

On Windows, the default `cow.root` is under your user profile, which is usually on NTFS. If `R:` is your ReFS volume, set `git config cow.root R:/worktrees` or pass a path on `R:` to `git cow add`. No `cp` or WSL is required. The Windows backend preserves modification times, basic DOS attributes (read-only, hidden, system, archive, and not-content-indexed), and ReFS integrity settings on regular files. It recreates symlinks as they are (creating them may require Developer Mode or symlink privileges). A junction stores an absolute path, so a plain copy would point back into the source. A junction is cloned only when its target is inside the folder being cloned, and the copy points at the same place in the clone. A folder with a junction that leads outside it, or nowhere, is not cloned: such a checkout falls back to `git worktree add`, and such a build folder is left out of the warm-up. The warm-up also leaves out a build folder with a junction to a place outside it that the extra checkout lacks or that leads out of the extra checkout. Mounted volumes are not cloned, and ACLs and alternate data streams are not copied.

## Library

```rust
git_cow::add(repo, checkout, "origin/main", worktree, Some("feat/x"), None)?;
git_cow::warm(merged_worktree, checkout)?;

let opts = git_cow::Options { share: vec![".venv".into()], ..Default::default() };
git_cow::add_with(repo, checkout, "origin/main", worktree, Some("feat/x"), None, &opts)?;
```

`Options::from_repo(repo)` returns the options the CLI uses: the defaults plus `cow.share` and `cow.warmInterval` from git config. A `warm_interval` of `Duration::MAX` never warms the extra checkout from your checkout, the same as `cow.warmInterval never`.

`git_cow::warm` and `warm_with` always warm. Each warm deletes the extra checkout's old copy of every gitignored folder file by file, then clones the new one. A tool that warms after every job calls `git_cow::warm_if_due(worktree, checkout, &opts)`, which warms only when the last warm is older than `warm_interval` and returns whether it did. Every warm counts, also the one `add_with` does from your checkout, so such a tool passes a `warm_interval` of `Duration::MAX` to `add_with`. Otherwise that warm takes the turn and the worktree's build output never reaches the extra checkout.

`git_cow::remove_template(repo, checkout)` removes the extra checkout, its entry in `git worktree list`, and the lock and stamp files next to it. Call it only when no `add` or `warm` on that extra checkout can run.

`add_with`, `warm_with`, `warm_if_due` and `remove_template` leave alone a path that is not an extra checkout git-cow made, and return an error holding a `Foreign` that names its kind. `Options::force` lets `add_with` replace only `Foreign::Files`, a file or a folder of untracked files. Its value is how many times `--force` goes to `git worktree add`.

`Options::git_args` holds more options for `git worktree add`, such as `--detach`, `--lock` or `--track`, and `Options::reset_branch` makes the new branch a `-B` one. `Options::quiet` is on by default. Turn it off and the add writes what `git worktree add` prints, "Preparing worktree" to stderr and "HEAD is now at" to stdout. `Options::hook` is off by default. Turn it on and `add_with` and `add_from_checkout` run the repository's `post-checkout` hook in the new worktree, as `git worktree add` does. A failing hook does not fail the add. A caller that wants the hook's exit status leaves `Options::hook` off and calls `git_cow::post_checkout(repo, worktree)`, as `git cow add` does to exit with it. After `Added::Plain` git has already run the hook, so do not call it then.

`git_cow::add_or_plain` takes the arguments of `add_with` and runs `git worktree add` with the same path, branch, commit and options when cloning fails. It returns `Added::Cloned`, or `Added::Plain` with the reason. `is_unsupported` on that reason tells an expected fallback, a volume that cannot clone or a repository with submodules, from a clone that failed and is worth a warning. An error that `is_refused`, for a path git-cow leaves alone or a branch git could not make or move, is returned with no plain worktree.

`git_cow::add_from_checkout(repo, worktree, "origin/main", &opts)` makes a detached worktree at a commit with no extra checkout. It clones the tracked files and the shared gitignored folders from the checkout `repo` is in, so only the worktree is left on disk and its build output is as new as that checkout's. It cleans the clone on every call, work an extra checkout does once, and that takes longer in a repository with gitignored folders inside tracked ones. It returns `Unsupported` for a volume that cannot clone, a repository with submodules and a bare repository, and it never falls back. Run `git worktree add --detach` yourself when you want a plain worktree.

`git_cow::cleanup` is what `git cow cleanup` and `git cow tree` run, for tools that manage worktrees themselves:

```rust
use git_cow::cleanup::{self, Action, Done, Options};

// a worktree this tool made, once its pull request merged
let plan = cleanup::plan_worktree(repo, worktree, &Options::default())?;
if matches!(plan.items()[0].action(), Action::Remove) {
    for done in cleanup::execute(&plan) {
        if let Done::Deleted { branch, backup, .. } = done {
            println!("deleted {branch}, kept as {backup}");
        }
    }
}
```

`cleanup::plan(repo, &opts)` judges every worktree and local branch, and changes nothing. `cleanup::execute(&plan)` removes what the plan marks, with the same checks and backup refs as the CLI, and returns what it did. `cleanup::survey(repo)` gives each worktree's state without reading its files, as `git cow tree` does. `Options` names the base branch and whether to remove landed worktrees with changes or a missing folder. A plan's items can be read but not changed, so `execute` only ever removes what the plan judged safe.

The library is synchronous and has no runtime crate dependencies. Besides Git, it uses native APIs on macOS and Windows and GNU `cp` on Linux. A lock file next to the extra checkout stops two clones, from threads or processes, from seeing it half updated.

## Benchmarks

One run each on an Apple Silicon Mac (APFS). Disk counts the bytes written after the worktree was made, because `du` counts every clone as a full copy.

orch (Rust), then `cargo test --no-run`:

| | Create | Build | Disk |
|---|---|---|---|
| `git worktree add` | 0.3 s | 45.6 s | 1.5 GB |
| `git cow add` | 0.8 s | 31.7 s | 0.7 GB |

The dependencies come from the extra checkout. Cargo still rebuilds the repository's own crates.

bean (Python), then `uv sync`:

| | `uv sync` | Disk |
|---|---|---|
| `git worktree add`, new uv cache | 37.5 s | 2.8 GB |
| `git cow add`, `.uv-cache` cloned from the extra checkout | 5.7 s | 0.02 GB |

## Costs

- A cloned file's blocks are copied the first time either side writes to it.
- Making the extra checkout the first time is slower than a plain checkout, about 30 s on a repository with large data folders, because the clone is cleaned before the build folders come back.
- Clones have new inodes, so git re-hashes every tracked file once. That took about 3 s on a repository with large tracked data.
- A big shared cache still takes time to clone: about 4 s for a 6.7 GB uv cache.
- The extra checkout can be up to an hour behind your checkout, so a new worktree may rebuild a little more.
- Tools that store absolute paths, such as virtualenvs, point at the extra checkout after a clone.
- Tracked files are cloned as the extra checkout holds them. A checkout setting changed later, or given with `git -c`, such as `core.autocrlf`, does not reach files that are already there. Use `GIT_COW=0` for such an add.
- A folder where every file is ignored is shared whole, hidden subfolders included, because git lists it as one entry.
- An add fails, and leaves the path alone, when the extra checkout path is a repository, a main checkout, a worktree on a branch or in a rebase, merge or bisect, a worktree git-cow did not make, a folder that holds a checkout or files tracked by one, or the home folder or above it. `git cow add --force` replaces only a file or a folder of untracked files, and the error says so. For the rest, set `cow.base` to another path. git-cow knows a worktree at that path is its extra checkout by the `.<name>.lock` file every version keeps beside it, so it resets or rebuilds that one as before, edited or broken. A folder there with no `.git` needs `--force` even with the lock, since the lock outlives the extra checkout it marked.
- When cloning fails, `git cow add` still makes the worktree with `git worktree add`. A volume that cannot clone and a repository with submodules fall back with a one-line note, which `-q` hides. Any other clone error, such as a folder git-cow cannot write, prints a warning that the worktree is not a copy-on-write clone. Only a refused path, or a branch git cannot make or move, stops the add.
- A worktree path that exists and is not empty fails, as `git worktree add` refuses it too. When an add fails, git-cow deletes the `-b` branch, or the one it named after the path, and puts a `-B` branch back on its old commit. Plain git leaves both changed. When git fails on the branch itself, such as on an upstream it cannot write, git-cow leaves the branch as git did. An upstream that `--track` gave the `-B` branch stays.
- A cloned add runs the `post-checkout` hook with `git hook run`, which needs git 2.36 or later. Older git skips the hook and prints that `hook` is not a git command. The hook sees `GIT_DIR` set, as under `git checkout`. `git worktree add` clears it. With a relative `core.hooksPath` the hook also sees that setting as an absolute path.
- `warm` and `remove --warm` look for the extra checkout beside the worktree. After `git cow move` to another folder they find none, unless `cow.base` names one place for every worktree.

## Origin

Extracted from [orch](https://github.com/gabrielkoerich/orch), where every agent task gets a worktree.

MIT licensed.

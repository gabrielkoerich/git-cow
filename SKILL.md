---
name: git-worktrees
description: >
  The git-worktrees skill. Create, list, warm, and remove worktrees with the
  git cow command. On a supported volume, copy-on-write lets worktrees share
  files and use less disk space. The default root is ~/.worktrees/.
  A worktree Claude Code already created under <project>/.claude/worktrees
  uses the same commands. Never call the git worktree command yourself.
  Use when the user wants a worktree or runs /git-worktrees.
---

# git-worktrees

Call the `git cow` command only. Run it from a checkout of the repository. Never run the `git worktree` command.

## Install

If `command -v git-cow` prints a path, skip the install.

git-cow needs Rust 1.89 or newer. `cargo install git-cow` builds the `git-cow` binary into `~/.cargo/bin`.

```bash
cargo install git-cow
```

Git runs a program named `git-cow` on `PATH` as `git cow`. If git says `cow` is not a git command, add cargo's bin directory to `PATH` for this shell and in the shell profile:

```bash
export PATH="$HOME/.cargo/bin:$PATH"
```

If `cargo` is missing, or the install fails, stop and tell the user. Do not create the worktree another way.

If cloning is unavailable, `git cow add` can fall back to an ordinary worktree. If it succeeds and prints `using git worktree add`, report the fallback to the user: the worktree exists but did not share the template's cache. Do not retry with `--force`.

## Where it goes

A worktree you create goes in `~/.worktrees/<project>/`. `<project>` is the main checkout's directory name. Branch `feat/login` goes to `~/.worktrees/<project>/login`.

`git cow add -b "$branch"` finds this path itself. For an existing branch or another starting commit, set `branch` and work out the path. Keep the variable name `wt`: in zsh, `path` is the command search path, and setting it breaks every later command.

```bash
common=$(git rev-parse --path-format=absolute --git-common-dir)
project=${common%/.git}
project=${project##*/}
project=${project%.git}
leaf=${branch##*/}
root=$(git config --get cow.root || true)
root=${root:-$HOME/.worktrees}
root=${root/#\~/$HOME}
case "$root" in
  *'{repo}'*) wt="${root//\{repo\}/$project}/$leaf" ;;
  *) wt="$root/$project/$leaf" ;;
esac
```

`cow.root` replaces `~/.worktrees` when it is set. Expand a leading `~/`. A value that contains `{repo}` already names the project folder, so append only `/<leaf>`.

Claude Code keeps its own worktrees in the main checkout at `.claude/worktrees/<name>`, on branch `worktree-<name>`. That path is `"$(dirname "$common")/.claude/worktrees/<name>"`. With the hooks from the git-cow README it makes them with `git cow add`. Without them they are plain worktrees. Do not create that directory yourself. When `git cow list` shows one, or your current directory is already inside one, keep that path for every later `git cow` command.

## Windows and ReFS (PowerShell)

The default `cow.root` is under the user profile, often on NTFS. Check the filesystem before choosing a root: for example, `(Get-Volume -DriveLetter R).FileSystem` for drive `R:`. Use a ReFS volume that supports block cloning, such as a ReFS Dev Drive. The template and its worktrees must be on the same volume. Tell the user that the main checkout must be on that volume to share its build cache. If `cow.base` is set, check it points to the same volume as the worktrees; otherwise the template goes beside the worktree automatically.

Only change `cow.root` with the user's approval, and prefer the repository-local setting. With an approved ReFS root and from the target repository:

```powershell
# Example: R: is the ReFS volume. Do not assume this drive exists.
git config --local cow.root R:/worktrees
git cow list
# To create a new feat/login branch:
git cow add -b feat/login
```

You can also pass a user-approved path on ReFS explicitly instead of changing `cow.root`. Confirm the path with `git cow list`; do not guess the path. NTFS and cross-volume template-to-worktree adds use the ordinary Git fallback described above.

## Create

A branch can be checked out in one worktree. List first. Reuse a row that already has the branch, whichever directory it is in:

```bash
git cow list --porcelain
```

This is the output of `git worktree list --porcelain`: a `worktree <path>` line and a `branch refs/heads/<name>` line for each worktree. A path with `/.git-cow/` in it is an extra checkout, not a worktree to use. So is the path in `git config --get cow.base`, when it is set.

Start a new branch at the current `HEAD`. The command prints what `git worktree add` prints, and not the path. Find the path with `git cow list`.

```bash
git cow add -b "$branch"
```

To start from another commit, fetch it, then pass it after the path from above.

```bash
git fetch origin "$base"
git cow add -b "$branch" "$wt" "origin/$base"
```

Check out a branch that already exists. The path comes first. One argument is a path, not a branch name.

```bash
git cow add "$wt" "$branch"
```

Pass a path outside the configured worktree root only when the user named one, or when the branch is already under `<project>/.claude/worktrees`. If the path exists, stop and tell the user. Do not add a numeric suffix.

A `post-checkout` hook that fails makes `add` exit with an error after the worktree is made. When `add` fails, run `git cow list` before you try again. If the worktree is there, use it and tell the user about the hook.

`add` takes the options of `git worktree add`. `--orphan` and `--no-checkout` skip the clone. `-f` is `git worktree add --force`, and it also deletes a folder of files at the extra checkout path. Never pass `-f` unless the user asked for it. If `git cow add` refuses the extra checkout path, stop and tell the user, with the error.

## Remove

Go to the main checkout first. Set `wt` to the path from `git cow list`. Give that worktree's build output to the extra checkout, then remove the worktree:

```bash
git cow remove --warm "$wt"
```

If it says `no extra checkout`, run it again without `--warm`.

This keeps the branch, as `git worktree remove` does. `git branch -d "$branch"` deletes a merged branch, but refuses a squash-merged one. `git cow cleanup` below finds both. Use `--force` only after the user agrees to discard uncommitted changes in that worktree.

`git cow lock`, `unlock`, `move`, `prune` and `repair` run `git worktree` with the same arguments.

Leave a worktree under `<project>/.claude/worktrees` in place, unless the user asked to remove that one. Claude Code manages its own.

To clear out old worktrees, run `git cow cleanup -n` in the repository and show the user the plan. Run `git cow cleanup --yes` only after the user agrees to it, and `--force` only after they agree to drop the changes in the worktrees it lists as `keep (has changes)`. `git cow tree ~/Projects` shows which repositories have old worktrees.

`git cow warm "$wt"` updates the extra checkout and leaves the worktree in place. Run it when the next worktree should start from this build and this worktree stays.

## Leave the extra checkout alone

git-cow keeps one extra checkout next to each directory of worktrees, at `<parent>/.git-cow/<project>`, on `origin/HEAD`, or on `HEAD` without a remote. When `cow.base` is set, it keeps a single one there instead.

For the default directory, that is `~/.worktrees/<project>/.git-cow/<project>`. For Claude Code, that is `<project>/.claude/worktrees/.git-cow/<project>`.

`git cow list` shows these. `git cow remove` and `git cow move` refuse them, and `remove` refuses the main checkout. Leave them in place. The next `git cow add` in that directory depends on its extra checkout.

## What gets shared

Ignored directories such as `target/` and `node_modules` are cloned into the new worktree. Loose ignored files such as `.env` stay out.

A hidden directory is cloned only when it is on the share list. The built-in names are `.uv-cache`, `.next`, `.turbo`, `.nuxt`, `.svelte-kit`, `.parcel-cache`, `.gradle`, `.mypy_cache`, `.ruff_cache`, and `.pytest_cache`. Add one with `git cow share <name>`. The name starts with `.` and contains no slash. Share `.venv` only when that virtualenv was created relocatable, because it stores absolute paths.

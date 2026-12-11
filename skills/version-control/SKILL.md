---
name: version-control
description: Git beyond add and commit, such as resolving merge conflicts, finding the commit that broke something (bisect), recovering lost work, cleaning up history before review, and writing commit messages.
---
# Version control

**First, look.** `git status`, `git log --oneline -15 --graph`, `git branch -vv`. Know the current
branch, what is uncommitted, and whether the branch is shared before changing anything.

**Never without being asked:** force-push, `reset --hard`, `clean -fdx`, rebasing a shared branch,
deleting branches, or rewriting published history. Before any of them, make a safety branch:
`git branch backup/$(date +%s)`.

## Conflicts

1. `git status` lists the files; read both sides of each conflict and the code around it.
2. Resolve by meaning, not by picking a side wholesale; keep both changes when both are needed.
3. Build and test, then `git add` and continue (`git rebase --continue`, `git merge --continue`).

## Finding the breaking commit

`git bisect start BAD GOOD`, then `git bisect run <test command>`, which must exit 0 for good and
non-zero for bad (125 to skip). Finish with `git bisect reset`.

## Recovering

- Lost commits: `git reflog`, then `git branch rescue <sha>`.
- A file from earlier: `git restore --source=<sha> -- path`.
- Undo the last commit but keep its changes: `git reset --soft HEAD~1`.

## Commits

One logical change per commit. Follow the project's convention (look at `git log`); otherwise
Conventional Commits: `type(scope): summary` in the imperative, at most 72 characters, with a body
that says why.

Pass the message with `-m`. Eviq does not open an editor. A `-F` file is read, scrubbed, and
passed as `-m`. Before git runs, Eviq masks API keys and drops lines that are a session id, a
machine path, or a note that the project is English-only. Do not write those. Relative paths such
as `src/main.rs` stay.

# 0027: A list file of tracked repos, three states, and unlisted repos tracked by default

- **Date:** 2026-11-14
- **Status:** accepted

## Context

Until now Beacon had no list of repos. It synced any git worktree a call came from, and nothing could be paused, removed or looked at, except through `beacon status` inside that folder. The user wants to choose, in a page and on the command line, which folders Beacon tracks. Every ability needs a command-line twin, and the page and the commands must not drift apart.

## Decision

- **One TOML file, `<home>/repos.toml`:** an `unlisted` policy and one `[[repo]]` table per listed repo, with its common dir and `paused`. It is original data a user may edit by hand, so it is TOML, not a table in `index.db` (which is rebuilt) or `state.db` (which is not meant to be edited).
- **Three states.** Active (listed), paused (listed with `paused = true`), unlisted. A paused repo, and an unlisted one while `unlisted = "ignore"`, gets one line instead of an answer from the daemon's tools (not an error, so an agent moves on without retrying). It is not synced, gets no ledger row, the hooks skip it, and the MCP process started in it sends no routing rule and no tools. `status` and `doctor` still say which state it is in.
- **Unlisted repos are tracked by default.** `unlisted = "track"`, also when the file or key is missing, keeps today's behaviour. Existing setups and every existing test work unchanged. The user can switch to `ignore` to make the list the only thing Beacon serves.
- **Writes keep comments and replace the file atomically.** Edits go through `toml_edit` (also used for profile edits), are parsed again before writing, and are written to a temporary file that is renamed over the old one. The daemon reads the file again when its size or modification time changes, like the profiles.
- **Every change goes through the daemon.** The `beacon repo` subcommands are daemon methods (`repo.list`, `repo.add`, ...), answering JSON. The command prints that as text, and the page calls the same methods. The daemon owns `index.db`, and so it also writes the list and profile edits: one code path.
- **What remove keeps.** `beacon repo remove` deletes the list entry and the index data of the repo's worktrees (their views, then a prune). It keeps notes, ledger rows and task packs, which are original data. It keeps the home profile unless `--profile` is given, and never touches an in-repo `.beacon.toml`.
- **A removed or forgotten worktree is forgotten in memory too.** The store drops the worktree's file list and left-out proofs and bumps its generation. The daemon drops the worktree's refresh time, profile and modules, parsed schema, import graph and its sessions' dedup. So a new worktree row that gets the old id is never answered from a stale cache, and the worktree is synced afresh on its next call, even inside the refresh window.
- **Profile edits go to the home profile.** An in-repo profile is copied first, with `[repo] path` set, since a home profile wins (`profile::find`). Beacon never writes into a repo (decision 0003).
- **`beacon repo sync`** was added beyond the brief. The page's "Sync now" needs a method, and every method has a command. It does what `beacon index` does in that folder.

## Consequences

- A user can stop Beacon for a repo without uninstalling it, and remove a repo's index without losing its notes.
- MCP gating happens when the process starts: pausing does not take tools away from a session that is already running, and a resume needs a new session. The daemon refuses the calls of a running session at once, with the one-line answer.
- The list file can name repos whose folder is gone; `repo list` shows them as "folder missing" until they are removed.
- With `ignore`, a session in a new repo gets nothing until the user runs `beacon repo add` or uses the page.

## Changes

- 2026-11-14: `remove --profile` deletes the home profile only when its `[repo] path` is the removed repo's common dir. A home profile without a path applies by folder name to other repos too, so it is kept and the answer says why (audit finding C2). `repo.unlisted` now runs under the same lock as the other `repo.*` methods, so two writes of the list file never overlap (C11).

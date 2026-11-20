# 0047: The refresh walks for untracked files only after writes

- **Date:** 2026-11-20
- **Status:** accepted

## Context

Every `locate`, `read`, `pack`, `impact` and `schema` call outside the 2-second refresh window syncs the caller's worktree with git (`Inner::setup`, `Inner::refresh`, `store::sync_except`, `git::overlay_with`). On the user's largest repo (about 10,000 tracked files, many linked worktrees under `.claude/worktrees/`) that cost 85 to 100 ms per call in the ledger from 2026-11-17 to 11-20, against 15 to 20 ms on small repos; that repo makes 64% of all calls, so the sync was the latency floor.

Measured on a private clone of that repo (11,521 tracked files, release build, Windows, `BEACON_TRACE=1`, `locate` calls 2.5 s apart, after one `git status` so no index entry was racy): the walk for untracked files (`git.walk`) took 82 to 129 ms per call, the tracked part 25 ms (`git.open` 5, `git.status` 18, `sync.tracked` 1). Decision [0024](0024-speed-of-the-hot-paths.md) had already found the walk to be most of the sync. Untracked files appear only when something writes: Claude Code's edit tools, a shell command (codegen, `git checkout`, `cp`), or a program outside Claude Code.

## Decision

- **The tracked part runs on every refresh, as before:** the git index is reread when its file changed, index entries are stat-checked, changed tracked files rehashed.
- **The walk for untracked files, and the count of large untracked folders (decision [0023](0023-large-untracked-folders.md)), run only when one of these holds for that worktree** (`Inner::walk_due`, trace key `walk=`):
  - `now`: an explicit sync (`Inner::setup_walked`): `beacon index`, `repo.sync`, `impact --changed` and `graph.changed` (both ask what the working tree changed, new files included), and the retry of `read` below. A refresh due only because the window passed (`BEACON_REFRESH_MS=0` included) walks by the other reasons;
  - `first`: the worktree's first refresh in this daemon (so after a daemon start, a `repo forget` or a `repo remove`);
  - `profile`: its profile was reloaded since its last walk (remembered per worktree until a walk runs);
  - `age`: its last walk started 30 seconds ago or more (`BEACON_WALK_MS`, read at daemon start like `BEACON_REFRESH_MS`; it exists so tests can shorten it);
  - `write`: the hooks' `touch` log holds, at or after the second its last walk started, a row for that worktree with action `edit` or tool `Bash` or `PowerShell`;
  - `index`: the sync rereads the git index because its file changed (`store::sync_except` decides it, `SyncStats::walked`): a checkout, reset, merge, add or `rm --cached`, from Claude Code or not, may leave untracked files (a file `git rm --cached` or `git reset` unstages would otherwise drop out of the view until the next walk).
  - Otherwise `walk=skip`: the untracked files of the last sync are kept while they are still regular files and not in the git index (each is stat-checked and rehashed when its stat changed, as before), and so are its left-out folders.
- **`read` of a target the view does not hold walks once and answers again** (trace `read_walk=1`) when its path is a regular file on disk under the worktree root, written or made after the worktree's last walk began (with a 2-second margin, below), unless this call already walked: when the walk changed the store, the answer is worked out again after what this call recorded for the session is taken back, so the targets the first answer served come back in full and those earlier calls served still say already served; otherwise the first answer stands (`… is not a file in this worktree`).
- **The post-tool hook records shell calls:** a `Bash` or `PowerShell` command that is neither a read nor a search gets a row with action `shell` (path and stdout size as for the others, never the command). The hook also records `MultiEdit` and `NotebookEdit` (`notebook_path`, `new_source`'s size) as `edit` when it gets them, but the `PostToolUse` matcher `beacon init` installs does not list them: adding them would make every install run `beacon init` again for rare tools, and the 30-second walk covers their new files. The row's worktree is the edited file's worktree for an edit, the folder a leading `cd` moved to for a shell call, else the session's folder, so a write in another worktree marks that one. No state step: `action` is free text.
- The daemon reads the touch log through its own read-only connection to `state.db`, opened when first needed (decision [0030](0030-stats-read-state-on-the-side.md) reads it the same way); no file means no write, a file that cannot be opened or a query that fails counts as a write.

## Consequences

- On the clone, a call with no write costs the tracked part only: the trace's `refresh` went from 108 to 165 ms (median about 126, `git.walk` 82 to 129) to 24 to 62 ms (median about 32, `walk=skip`, `git.status` 17 to 47; the high ones while other builds ran on the machine). A call after 30 s without a write walked (`walk=age`, `refresh=112`).
- An untracked file made by something the hooks do not see (an editor, a build outside Claude Code, a session without the hooks) shows in `locate` within 30 seconds, at once in `read` by its path, and at once after `beacon index`. Without the hooks installed, every worktree walks every 30 seconds instead of every 2.
- The post-tool hook is installed with `"async": true`, so a refresh right after a write can run before the hook's row is in `state.db`; that refresh skips the walk, and the next one past the window sees the row and walks.
- `read` still never serves text from before an edit: it hashes the working file, and a kept untracked file is stat-checked on every refresh.
- The `shell` rows count as sessions the hooks saw in `beacon ledger` and `stats.activity`; their action table counts only `read`, `search` and `edit`, and `beacon misses` treats `shell` as a known action, not a note.
- The matcher is unchanged, so no install needs `beacon init` again. With it, `MultiEdit` and `NotebookEdit` calls write no row; their new files show within 30 seconds (at once by `read` path). Listing them in the matcher later needs no hook change.

## Changes

- **2026-11-20 (eighth audit W1, W2, P1 to P3):**
  - `read`'s retry after its walk no longer turns session dedup off (decision [0020](0020-session-dedup.md)): it ran with `again` whenever the first answer was not an error, so a target an earlier call had served came back in full. The daemon now takes a copy of what the session was served before the first answer (`Served::snapshot`), puts it back before the retry (`Served::restore`) and retries with the caller's own `again`.
  - A missing target walks only when its path is a regular file on disk under the worktree root (`symlink_metadata`, as `git::file_stat`): a typo, a deleted file or a path in no folder paid the whole walk (82 to 129 ms on the clone). `read::read_many` reports the paths that failed as not in the view (a typed error, same text) instead of the daemon parsing the answer. A gitignored file or one in a left-out folder still walks, since it exists on disk.
  - A profile reload is remembered per worktree until a walk runs: a call that reloads the profile without refreshing (`status`, a call inside the window) stored the new stamp, so the next refresh saw no reload and skipped the walk.
  - Opening `state.db` failing counted as no write; it now counts as a write, as above, and a failed query drops the connection so the next call opens it again.
  - A kept untracked file whose stat changed but that cannot be read (locked on Windows) keeps its last row (old hash, old stat) instead of none; with no row, the next sync that does not walk no longer held it, and it stayed out of the view until a walk.
  - The post-tool hook tries at most the first 8 words of a `shell` command that look like a path (a `/`, `\` or `.`, or a leading `~`) and never a word on a share (`\\host\share`, `//host/share`), since each tried word is resolved on disk and a share can wait on the network.
  - `tests/walk.rs` and `tests/store.rs` cover each case; the sentence on the async hook was added under Consequences.
- **2026-11-20 (eighth audit, second look X1 and X3):**
  - X1: the retry no longer puts back a copy of the whole session: the first answer notes the ranges it changed and the retry takes back only those, and a `forget` that landed in between is kept (decision [0020](0020-session-dedup.md)).
  - X3: a missed path on disk that no walk adds (gitignored, in a left-out folder, or on Windows another spelling of a tracked file's case) walked on every `read` of it. It now walks only when the file's later time, `max(modified, created)` (modified alone where the file system keeps no creation time), is not 2 seconds or more before the second the worktree's last walk started (`Inner::walked`, `ops::before_walk`, `WALK_MARGIN`): file times kept in whole or two seconds, and a file clock a tick behind the system's, could put a file written just after the walk began before it. A file just made walks once. A file moved in from elsewhere keeps its times and so can be older than the last walk: `read` answers `… is not a file in this worktree` for it until the next walk (a write the hooks recorded, or 30 s); `tests/walk.rs` covers the old ignored file.

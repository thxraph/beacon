# 0014: Prune what no view references, on `beacon index` and hourly, without a grace period or vacuum

- **Date:** 2026-11-14
- **Status:** accepted

## Context

The index stores each file content once per git blob hash, and each worktree has a view from path to hash ([decision 0005](0005-index-store.md)). Until wave 1.6 nothing was ever deleted: contents left behind by commits and branch switches stayed, and so did the views of worktrees whose folder was deleted. On the main target (about 100 commits a day across 90 worktrees) `index.db` only grew.

## Decision

- **What goes:** worktrees whose root folder no longer exists (their view rows and worktree row), repos left with no worktree, and every blob that no view row references, index or overlay source, with its symbols, import edges, doc sections and full-text row (whose rowid is the blob id). One transaction, in `store::prune`.
- **When:** `beacon index` prunes after indexing and prints what it removed. The automatic refresh before `locate` and `read` prunes on the daemon's first refresh and then at most once an hour; the time of the last prune is kept in the daemon's memory.
- **No grace period.** A blob goes as soon as no view holds it.
- **No `VACUUM`.** Freed pages are reused by later indexing. `beacon status` shows the size of `index.db`.

## Consequences

- The database stays proportional to what the worktrees currently hold.
- A branch switched away from and back to costs a re-index of the files that differed, if a prune ran in between.
- The file does not shrink after a large prune; it stops growing instead. A `VACUUM` command can be added if the size ever matters.
- A worktree folder that is only temporarily missing (an unmounted drive) loses its view and is re-synced in full the next time it is used.

## Changes

- **2026-11-24 (architecture review D2):** the automatic prune no longer runs inside the request. A `locate`, `read`, `impact` or `graph.*` call that finds it due (the daemon's first, then hourly) queues its worktree for the daemon's background thread (`Ops::refresh_queued`), which prunes once no request is in progress, so after that call's answer. `beacon index`, `repo.forget` and `repo.remove` still prune in their own request, since they print what was removed. Until the background prune runs, a gone worktree's rows stay a moment longer; nothing answers from them, since a call comes from an existing folder. `tests/ops.rs` (`the_first_prune_runs_after_the_answer`) covers it.
- **2026-11-24 (audit 14):** the background thread waits at most 1 second for no request to be in progress, then prunes anyway, so a stream of overlapping requests cannot put the prune off (decision [0047](0047-untracked-walk-after-writes.md)). It prunes even when the refresh of the worktree it took failed, and writes a failure to `daemon.log` (`error: background refresh <root>: …`).

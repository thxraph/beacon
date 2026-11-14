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

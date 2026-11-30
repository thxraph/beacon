# 0005: The index store is rebuildable, and a worktree's view is index rows plus overlay rows

- **Date:** 2026-11-14
- **Status:** accepted

## Context

The spec stores everything derived from file content once per git blob hash and keeps a path-to-blob view per worktree. Wave 1.1 had to settle how that is laid out in SQLite, how a view follows git, and how to read a live repo without disturbing it. The first target has about 94 worktrees, 10,456 tracked files in its main checkout, and 3,414 working files with CRLF line endings that git stores as LF.

## Decision

- **One database, `<home>/index.db`**, SQLite in WAL mode. It can always be rebuilt from git, so there are no migrations: `PRAGMA user_version` holds a schema version, and a file with a different version is dropped and recreated. Data that cannot be rebuilt (notes, the ledger) will go in a separate file.
- **Tables:** `repo` (keyed by the common git dir), `worktree` (keyed by its root folder), `blob` (one row per content hash, with a kind and an indexing state), `view` (worktree, path, source, hash).
- **A view has two kinds of row.** Source 0 is a git index entry. Source 1 is an overlay entry for a file that is modified, untracked or deleted in the working tree; a deleted file has a NULL hash. The effective file for a path is its overlay row if there is one, otherwise its index row.
- **Sync** runs in one transaction. Index rows are re-read only when the size or modification time of the worktree's git index file has changed. Overlay rows are replaced on every sync. Hashes not yet in `blob` are added as not yet indexed.
- **Git is read through gix, never through `git` child processes.** Modified and untracked files are hashed after git's own clean conversion (`.gitattributes` and `core.autocrlf`), so the hash equals what `git hash-object` gives and a CRLF copy of an LF blob is not a change. Ignored folders are not walked. The refreshed index is never written back.

## Consequences

- A second worktree of a repo costs only the blobs that differ. On the first target, the main checkout added 10,423 blobs and a linked worktree with 9,835 files added 1,857.
- A schema change costs a full re-index, which is acceptable while the index is cheap to build and must be revisited if it stops being so.
- Because the index is never written back, a file whose timestamp changed but whose content did not is re-read on every sync until git itself refreshes its index.
- A repo that configures a clean or process filter driver (git-lfs, for example) has that driver run when its modified files are hashed. That starts a child process, as git would.
- Measured on the first target while a benchmark was running: first sync of the main checkout 1.4 s, repeat sync 1.0 to 1.3 s; a linked worktree 0.8 s then 0.6 s. The spec's target is a refresh under 1 second, so the repeat sync needs measuring again on a quiet machine and may need work in wave 1.3.
- The sync holds the database write lock while it reads git status. That is fine with one writer (the daemon) and should move outside the transaction if it ever is not.
- SHA-256 repositories are rejected.
- 2026-11-24: `Store::open` sets `synchronous=NORMAL` (WAL already on), so a sync, an indexing batch or a prune no longer fsyncs the WAL at its commit. A power loss or an OS crash can drop the last commits; the next refresh makes them again, since everything here is rebuilt from git. A crash of the daemon cannot lose a commit. `state.db` does the same (decision [0010](0010-mcp-by-hand-and-state-file.md)).

## 2026-11-30: one language's change re-indexes that language alone

The consequence "a schema change costs a full re-index" was revisited by decision [0067](0067-index-format-per-language.md): `user_version` still holds the shape of the tables, and a file with another is dropped and recreated, but what each language's extractor writes has a number of its own, recorded in the table `lang_format`; a change of one clears and re-indexes that language's contents only.

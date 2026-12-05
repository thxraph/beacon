# 0024: The hot paths keep what only a write can change in memory, and a left-out folder is not recounted while its proof holds

- **Date:** 2026-11-14
- **Status:** accepted

## Context

The daemon measured, on two real TypeScript repositories:

- Repo A (10,456 files, 62,000 symbols): `locate` of one identifier took 70 ms, a few words 110 to 170 ms, and a repeat sync with nothing changed 105 to 120 ms.
- Repo B (4,225 tracked files, an untracked `.claude/worktrees/` of 76,512 files that the sync leaves out): a repeat sync took 830 to 1,100 ms. Before `locate` and `read`, the daemon syncs if the last sync is more than 2 seconds old, so users pay this cost often.

Tracing (`BEACON_TRACE=1`, see architecture.md) showed where the time went:

- **Repo B:** almost all of it (885 to 1,750 ms) was spent counting the left-out folder: 11,161 directories read and 69,920 entries classified. The count stops at the 501st untracked file that git does not ignore. But the walk classifies every entry it meets, and gix hands the delegate only entries that are not ignored. So when the first parts of a folder hold mostly ignored files, or many folders with few counted files, the walk goes a long way before it stops. A generated folder of 140 copies, each with 20 folders holding one counted file and 15 ignored ones, reproduces this: 1,132 directories and 175 to 250 ms for one count.
- **Repo A `locate`:** the symbol-name lookup took 34 ms even when it returned 2 rows. `name LIKE '%x%'` reads the whole symbol table, once per term and once more for the whole query. Loading the worktree's file list took another 19 ms on every call. Together that was 54 of 73 ms.
- **Repo A repeat sync:**
  - the untracked walk took 48 ms over 1,079 folders;
  - reloading the file list to hash the view for the module check took 18 ms;
  - indexing with nothing to index took 13 ms (its query and opening the repository);
  - the git status took 13 ms;
  - opening the repository took 7 ms;
  - rewriting an unchanged overlay took 6 ms.

## Decision

- **A proof per left-out folder.** After a count leaves a folder out, the store keeps in memory (`git::Proof`) the size and modification time of:
  - every folder from the left-out folder down to each of the 501 files it counted;
  - every `.gitignore` in those folders and in the folders above;
  - `info/exclude` and the user's excludes file, with their paths.

  The next sync stats those paths in parallel. If nothing changed, the folder is left out again without a walk; any difference counts the folder in full as before. A file added, removed or renamed in a folder changes that folder's time, so a deleted counted file, a new `.gitignore` and a new `.git` all show; an edited ignore file shows by its own stamp.
- **A store generation.** `Store::generation` is bumped by a sync that changed a view, by every batch of indexing, and by a prune that removed anything. Only the daemon writes `index.db`.
  - `store::files_shared` keeps each worktree's file list until the generation moves.
  - The module check runs only when the generation has changed since the modules were last checked.
- **Symbols in memory per indexed blob.** `store::symbols_named_like_in` matches names in memory, in row order, with ASCII case folding, exactly as `LIKE '%x%'` does, and only over the blobs `locate` can return. An indexed blob's symbols never change. A prune that removes blobs drops them all, since the next new blob can be given a removed blob's id (since 2026-11-30, only the removed blobs' entries: see Changes).
- **A sync that changed nothing writes nothing.** It does not rewrite the overlay or the left-out list, and it skips the search for hashes without a blob row. It reports `SyncStats::changed`.
- **Skipped indexing.** The daemon skips indexing while the generation is the one it noted after an indexing run that left nothing pending, as long as the profile was not reloaded.
- **The count does not enter ignored folders.** A follow-up trace of Repo B still showed 700 ms on every sync, all of it in the count of a second untracked folder that is under the limit: 3 files in `m/.x/y/` beside an ignored `m/node_modules/` of about 7,700 folders. The count walk returned 3 files and read all 7,705 folders. The cause is in gix's dirwalk: an ignored folder is entered when a pathspec matches it (`Status::can_recurse` allows it for a `Prefix` match, mirroring git for an ignored path named on the command line). The main walk has no pathspec, so its match is `Always` and it skips ignored folders; the count's pathspec `:(literal)<folder>` matches everything below the folder as a `Prefix`. The count's delegate now refuses to enter an ignored folder. Its result does not change, since git cannot re-include a file below an excluded folder. The large folder's first count benefits too: its copies each hold an ignored `node_modules`.
- **The text stage reuses texts.** It takes the texts `fulltext::best` (wave 6.2) already read for the files it keeps, instead of reading them again.

## Consequences

Measured on Windows with release builds. "Before" is the stage-1 commit and "after" is this wave merged with 6.2. Times are inside the daemon.

| Generated repo | Before | After |
| --- | --- | --- |
| Repo A shape, `locate` of one identifier | 76 ms | 24 ms |
| Repo A shape, `locate` of several words | 140 to 190 ms | 35 to 85 ms |
| Repo A shape, repeat sync (`index`, prune included) | 125 to 138 ms | 56 ms |
| Repo B shape, repeat sync | 27 to 34 ms | 13 to 15 ms |
| Scattered left-out folder, repeat sync | 211 ms | 18 ms |

About the several-words row: the generated repo is far denser than Repo A. One of those queries matches 9,000 to 16,000 symbols, where the same kind of query matched 856 on Repo A. The remaining cost is scoring those rows.

Answers are unchanged. The suite passes unchanged, and 25 `locate` queries of every kind give byte-identical output from `dev` and from this branch on the Repo A shape.

What was left alone, and why:

- **The untracked walk (30 to 48 ms on Repo A)** reads every folder of the worktree. Avoiding it would need git's untracked cache or a file watcher.
- **The git status (9 to 13 ms)** stats every tracked file; that is the minimum for seeing edits.
- **Finding the worktree (2 ms), opening the repository (5 ms), the ledger write (2 ms) and the scope filter (3 ms)** are small.
- **The docs layer's `LIKE` on headings** was not part of the targets.
  - 2026-11-14 (audit D3): it now joins the caller's view, so it reads only the sections of that worktree's blobs instead of every repo's; the in-memory approach used for symbols was not needed.

What to watch for:

- **Blind spots of the proof.** The proof trusts modification times. It is wrong when a change restores a folder's or file's time. It is also wrong on a file system that does not update a folder's time when its entries change.
- **The first request after a daemon start.** A fresh daemon has no proofs and no symbols in memory, so its first sync counts every folder and its first `locate` reads the symbol table once (60 ms on the Repo A shape, about the cost of one old `LIKE` scan).
- **Memory.** The daemon now holds the symbols of every blob it was asked about: a few tens of MB for a repo of Repo A's size.

## Changes

- **2026-11-24 (architecture review D1): slow requests trace themselves.** The trace was written only by a daemon started with `BEACON_TRACE=1`, so a slow call in a real session left no record of where its time went. Every request now collects its phases, and one that took 250 ms or more (`ops::SLOW`) writes its `trace` line to `daemon.log` whatever the setting; `BEACON_TRACE=1` still writes every request's line. The `lock` phase is now only the wait for the store's mutex (and the opening of `index.db` on the first request), measured each time a request takes the lock (`Ops::lock_inner`, also behind `with_inner`), so the hooks' `hint` and `brief` and the `repo.*` and `graph.*` methods show it too; before, the tools' `lock` also held the repo-list check. The background thread's refresh writes `trace refresh …` under the same rule. The cost of collecting is a few short string writes per request. The log's 5 MB rotation is unchanged. `test.sleep` (tests only) is now answered by `Ops`, so it is traced like any request, and with `lock: true` it holds the store's lock; `tests/ops.rs` (`a_slow_request_traces_itself`) uses it to check that a call held behind it writes its line with `lock=` of 250 ms or more and that a quick call writes none.

- **2026-11-30: a write that removes blobs drops only their symbols from memory.** `Store::changed` cleared the whole symbols map (and the test-code map beside it) whenever a write removed blobs. A prune removes the previous content of an edited file almost every time. The daemon prunes on `beacon index`, on `beacon repo` remove and forget, and in the background at most once an hour (`ops::PRUNE_EVERY`, decision 0014), so after each of those prunes the next `locate` read the whole symbol table again: in the user's daemon's slow traces since 27 November, its `symbols` stage took a median 271 ms with `symbol_rows=2`, 55 % of all slow-`locate` time. `Store::changed` now takes the ids of the blobs the write removed or took the symbols of, and drops only those entries: the prune passes the blobs it deleted, and a `never_index` pattern added (`index::exclude`) the blobs whose symbols it dropped. A worktree removed alone removes no blob, so it drops nothing. A removed blob's id can still be given to a new blob; since that id's entry went, the new blob's symbols are read from the table. The generation bumps are unchanged. Measured with release builds on Windows on the 10,000-file generated repo (`tests/speed.rs`, `trace_of_locate_after_an_edit`: an edit of one file, `index`, then `locate` of one identifier; times inside the daemon). Since the test calls `index` every round, it prunes after every edit: the worst case.

  | Round | Before | After |
  | --- | --- | --- |
  | First edit (the prune removes nothing) | `symbols` 7 ms, `locate` 18 ms | `symbols` 6 ms, `locate` 18 ms |
  | Each later edit (the prune removes the previous edit's blob) | `symbols` 62 to 68 ms, `locate` 101 to 110 ms, `prune` 17 to 26 ms | `symbols` 7 to 10 ms, `locate` 48 to 60 ms, `prune` 6 to 8 ms |

  The prune is quicker too, since it no longer frees every blob's symbols. What remains of the `locate` after such a prune is mostly its `modules` stage (27 to 44 ms against 0 after the first edit): the prune's generation bump comes after the module check that `index` made, so the next call checks the modules again. That cost is paid once after each prune, not after every edit. It was left as it is then; since decision [0058](0058-change-counters-per-worktree.md) (change counters per worktree, the same day) a prune that removes only blobs no view holds moves no worktree's counter, so the next `locate` keeps its modules: on the same test its `modules` stage is 0.1 ms and the `locate` 28 to 32 ms. Tests: `a_prune_drops_only_the_removed_blobs_symbols_from_memory` and `a_prune_drops_the_removed_blobs_test_code_from_memory` (`tests/prune.rs`, a reused id included in both) and `never_index_drops_only_the_dropped_blobs_symbols_from_memory` (`tests/index.rs`).
- **2026-11-30 (decision [0062](0062-answers-on-read-connections.md)):** the kept symbols and test code are shared by the writer and the answers' read-only snapshots, behind a small lock of their own held only for a look-up or a change. Each entry is stamped with the blob writes the snapshot that read it had seen: a store older than an entry reads the blob itself, a snapshot older than the last removal keeps nothing, and a blob's test code is kept only when it has a `uses` row (one without may not be indexed yet).
- **2026-12-05: the slow-trace test under load.** `ops::a_slow_request_traces_itself` holds the store's lock 2 s from a thread and runs `locate` 500 ms later; under load the hold once reached the daemon after the `locate` (a full Windows run), which then did not wait, wrote no line and failed the test. A `locate` that waited returns as the hold ends, one that ran first about 2 s before it, so a round where the hold ended 1 s or more after the `locate` returned proves nothing and runs again (up to three rounds); a round that counts still asserts one line with `lock` at 250 ms or more.

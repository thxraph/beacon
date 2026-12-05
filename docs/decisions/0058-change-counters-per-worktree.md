# 0058: The store keeps a change counter per worktree, in memory, in place of one global generation

- **Date:** 2026-11-30
- **Status:** accepted

## Context

Since decision [0024](0024-speed-of-the-hot-paths.md) the store counted one generation, bumped by a sync that changed a view, by every batch of indexing and by a prune that removed anything. What the daemon keeps per worktree was keyed on it: `store::files_shared`'s file list, the module check of `Inner::setup` (`Cached::generation`), and the skipped indexing (`Inner::indexed_at`). Since the generation was global, an edit in any worktree made every other worktree read its file list again and look for pending work again on its next call, although nothing of its own had changed (D5 of the usage review of 2026-11-30). And a prune that removed only blobs no view held (the previous content of an edited file, after almost every edit) bumped it too, so the next `locate` checked its modules again (audit 18; decision 0024, 2026-11-30: 27 to 44 ms on the 10,000-file repo).

Measured before this change, release build on Windows, the 10,000-file repo of `tests/speed.rs`, every call refreshing (`BEACON_REFRESH_MS=0`; times inside the daemon):

| Call | `locate` total | its `index` stage | its `modules` stage |
| --- | --- | --- | --- |
| Second worktree, after an edit and a `locate` in the first (`trace_of_locate_in_a_worktree_after_an_edit_in_another`, six rounds) | 130 to 156 ms | 34 to 43 ms (the search for pending work, finding none) | 29 to 36 ms (the file list read again, the view hashed) |
| `locate` after `index` whose prune removed the previous edit's blob (`trace_of_locate_after_an_edit`, rounds 2 to 6) | 43 to 49 ms | none | 27 to 28 ms |

The second worktree's refresh took 75 to 84 ms, of which its sync (a git status that finds nothing new) about 40 ms.

## Decision

- **One counter per worktree id** (`Store::counters`), in memory only, read through `Store::generation(id)`; a worktree without one is at 0. A value is never given twice (`Store::last`), so nothing kept for a removed worktree can match a new one, whatever id its new row gets.
- **What moves it:**
  - a sync that changed the worktree's view (`SyncStats::changed`): that worktree only (`Store::bump`);
  - a batch of indexing: every worktree whose view holds a blob the batch wrote, indexed or skipped (`Store::bump_holders`, one look-up per blob through the index on `view.hash`); a blob left pending changes nothing and moves nothing;
  - a `never_index` pattern that excluded blobs or dropped their rows (`index::exclude`): every worktree holding one;
  - a profile reload: its worktree.
- **What does not:** a prune moves no counter. A blob it removes is in no view, so no worktree's files, modules or pending work change; it still takes those blobs' symbols and test code out of memory (`Store::forget_blobs`, decision 0024). A worktree it removes, or `drop_worktree` removes, loses its counter, file list and proofs (`Store::forget_worktree`), and the daemon forgets its root as before (`Inner::forget_root`).
- **Every reader keys on its worktree's counter:**
  - `store::files_shared`: the file list is kept while the worktree's counter is the one it was read at;
  - `Inner::setup`: the module check runs when the worktree's counter moved since the modules were last checked (`Cached::generation`); the `Cached` key, under which the import and symbol graphs, `graph.modules`' answer, the hints' code files and the kept `impact --changed` answers are kept, is new only when that check finds the profile or the view changed, as before;
  - `Inner::refresh`: indexing is skipped while the worktree's counter is the one noted after a run that left nothing pending;
  - the `read` that walks once for a missed file answers again when the walk moved the worktree's counter.
- **Shaped for what comes next.** The counters live in one place and change only through `bump`, `bump_holders` and `forget_worktree`, so D4 (refresh and indexing off the store lock) moves them from its writer through the same calls, and D7 (answers on read-only connections) can put them behind a handle readable without the store lock.

After the change, on the same repo and machine:

| Call | `locate` total | its `index` stage | its `modules` stage |
| --- | --- | --- | --- |
| Second worktree, after an edit and a `locate` in the first | 59 to 74 ms | 0.0 ms (skipped) | 0.0 ms (kept) |
| `locate` after `index` whose prune removed the previous edit's blob | 28 to 32 ms | none | 0.1 ms |

The second worktree's refresh is now its sync alone, 38 to 43 ms. The edited worktree's own calls are as before (`index` stage 37 to 68 ms, `modules` 39 to 45 ms, against 38 to 90 and 45 to 50). The second row's run found the machine busier than the run before the change (its git status took 11 to 26 ms against 7 to 9, the `symbols` stage 10 to 13 ms against 5 to 9), so its total says less than its `modules` stage.

## Consequences

- An edit in one worktree no longer costs the other worktrees' next calls a reload of their file list and a search for pending work; a prune of dead blobs no longer costs the next `locate` its module check.
- An index batch looks up the worktrees holding each blob it wrote: one indexed query per blob, a small part of indexing it.
- **Excluding for another worktree waits for this one's next indexing run.** `index::exclude` keeps a blob's rows while another worktree holds it at a path that may be indexed. When that other worktree drops the blob (its own edit, its removal), this worktree's counter does not move, so the rows go at its next indexing run, which its own change or a reload of its profile starts, not at its next call as before.
- The counters are not kept across a daemon restart: a fresh daemon starts every worktree at 0, with nothing kept.
- **2026-11-30 (decision [0062](0062-answers-on-read-connections.md)):** the counters, file lists and kept symbols moved into one `store::Memory` shared by the writer and the answers' read-only snapshots (audit 20 N2: a store opened read-only had counters of its own, always 0, so its file list never went stale). A snapshot keeps a copy of the counters taken with its read transaction under the store's lock and keys on it. A removed worktree's counter now moves instead of going (`forget_worktree`), so a list a snapshot read before the removal never matches the new worktree that gets the id.
- **2026-12-05 (audit 18, re-checked):** the handoff still listed audit 18's `modules` re-check on the first `locate` after a prune as open; this decision closed it on 2026-11-30, since the module check of `Inner::setup` runs only when the worktree's counter moved and a prune moves none. `an_edit_in_one_worktree_leaves_the_other_s_caches` (`src/ops.rs`) now also refreshes the pruned worktree after the prune and asserts that its modules' counter and key and its skipped indexing are the ones from before; it fails when a prune moves the counters (tried by bumping every worktree in `store::prune`). No code change.

# 0060: A refresh holds the store's lock only for its writes, one refresh at a time per worktree

- **Date:** 2026-11-30
- **Status:** accepted

## Context

The daemon owns one `Store` behind one mutex (decision [0006](0006-daemon-transport.md)), and until now every request held it from its refresh to its answer: git's status, the walk for untracked files, hashing, and for new contents reading, parsing and writing them. A cold index of one repo (20 seconds on the user's largest) held up every repo and every hook, and the pre-tool hook waits only 150 ms (decision [0049](0049-hook-start-up.md)). The user's daemon showed it from 23 to 30 November: during a storm of `impact --changed` calls on one repo, 7,056 seconds of lock waiting in four days; agents' `locate` averaged 400 to 540 ms against about 100 normally; the pre-tool read gate and hint hooks spent 445 and 136 seconds waiting on the lock; the ledger's 18.5 s and 12 s `locate` maxima looked like a cold index elsewhere. On ordinary days the refresh's phases (git status 5 to 140 ms with up to 1.8 MB of status output, the walk, indexing) are the bulk of slow calls. This is D4 of the architecture review; decision [0058](0058-change-counters-per-worktree.md) (counters per worktree) was its groundwork, and D7 (answers on read-only connections) comes after it.

Measured before the change (release build on Windows, `trace_of_locate_in_one_repo_while_another_indexes` in `tests/speed.rs`: `locate` every 20 ms in a repo of 200 files with `BEACON_REFRESH_MS=0`, while another connection runs `beacon index` on the 10,000-file repo from cold):

| Run | Cold index of the large repo | The small repo's `locate` calls meanwhile |
| --- | --- | --- |
| 1 | 2.4 s | 2 calls; the one that met the index took 2,368 ms, 2,349 ms of it waiting for the lock |
| 2 | 2.3 s | 2 calls; 2,288 ms, 2,269 ms of it waiting |

The lock was held for the whole of each request. On the same 10,000-file repo, every call refreshing (`BEACON_REFRESH_MS=0`): a `locate` in the worktree just edited took 131 to 180 ms (its refresh about 85 ms of it), one in a second worktree 52 to 66 ms (git status 19 to 28 ms), and `index` after an edit 132 ms, all of it under the lock.

## Decision

- **A refresh in three steps** (`Ops::refresh`). Under the lock, the plan: what the store holds of the worktree (`store::plan_sync`: its row and git index stamp, its index rows when the git index changed, its overlay rows with their stats, its left-out folders and their proofs); it writes nothing. Without the lock, the scan: the git index read and diffed, git's status, the walk and the counts, hashing (`store::scan_sync`). Under the lock, the write: one transaction, as before (`store::apply_sync`), the counter moved as decision 0058 says.
- **Indexing in batches, each written under the lock alone.** `index::Run::plan` (under the lock: the blobs to look at, and the ones `never_index` keeps out marked excluded), `Run::extract` (without it: read and parse the next batch, in parallel), `Run::write` (under it: one transaction per batch). The batch went from 512 to 128 blobs, so a write holds the lock about 10 to 30 ms on the speed corpus instead of 50 to 130. The sync's write and the indexing's plan take the lock apart.
- **One refresh at a time per worktree** (`Ops::flights`, a set of roots with its own small lock, never held while the store's lock is taken; an `ops::Flight` ends the refresh however it ends). A call that needs a refresh while one of its worktree runs waits for it without the store's lock (trace `waited`) and looks again: a refresh by the window ended after the call began, so it is the call's own; a call that asks for the walk takes it only when it walked, began after the call and ended; `beacon index` and `repo.sync`, which print what their refresh did, make their own after it. Calls for other worktrees, and calls that need no refresh, go on meanwhile; the latter may answer between two batches of indexing, from the store as it is then.
- **Never a stale scan over a newer state.**
  - The profile is reloaded only while no refresh of its worktree runs: a call that finds the profile files changed waits for the refresh, so a refresh scans and writes under one profile (its `never_index`, its proofs).
  - `apply_sync` writes only when the store still holds what the plan read (the row with its stamp and repo, the overlay rows with their kept stats, the left-out folders); a `read` that dropped a kept stat meanwhile, for example, makes the scan stale.
  - A worktree forgotten meanwhile (`repo forget`, `remove`, `pause`, `exclude`, a prune) gets nothing more from that refresh: each in-memory entry has a `born` value given once, and the refresh checks it before each write.
  - In either case the refresh starts over from a new plan (trace `again=1`) while the repo is still served; when it is not (`repo pause`, or `repo remove` with unlisted repos ignored), the call stops with the repo's refusal instead of syncing it again (audit 22 L1). The background thread's refresh of a worktree `repo forget` or `repo remove` dropped stops instead.
  - A batch writes a blob's outcome only while the blob has the state and hash it had at the plan, so two worktrees indexing the same new content at once write it once; a content a run could not read still drops its worktree's stat for the file (audit 22 L3); a run notes "nothing left to index" (decision 0058) only when no other write moved its worktree's counter between its batches.
- **The per-worktree maps are one struct.** `Inner::worktrees` holds one `ops::Worktree` per root (last refresh, last walk, profile reloaded since the walk, profile and modules, indexed counter, the hooks' code files, `born`), which `forget_root` drops whole. The graphs, the parsed schema sources and the kept `impact --changed` answers stay in their own caches, bounded across worktrees.
- **The lock's hold is traced.** `ops::Held` wraps the guard; each release adds `held=<ms>` to the trace beside the `lock=<ms>` of its wait.
- **Graphs from a missed read are not kept** (audit 20 N1). The import and symbol graphs are kept under the worktree's `Cached` key; one built while a config file it read (`tsconfig.json`, `jsconfig.json`, `composer.json`, `Cargo.toml`, `pyproject.toml`) did not match the view, or could not be read, resolved every import without it until the view changed. Now a graph is kept only when `locate::missed_reads()` did not move while it was built, the rule `impact --changed` keeps its answers by (decision [0055](0055-impact-changed-cache.md)).
- **Shaped for D7.** The answer still runs under the lock (`Ops::setup` returns with it held), but the refresh no longer needs the answer's connection between its writes, so answers can move to read-only connections without touching it.

After the change, on the same machine and repos:

| Run | Cold index of the large repo | The small repo's `locate` calls meanwhile | The lock as the cold index held it |
| --- | --- | --- | --- |
| 1 | 2.1 s | 36 calls: median 32.5 ms, 90th percentile 49 ms, max 129 ms | 97 times, 1.67 s in all; batches mostly 9 to 15 ms (a few up to 45), the first sync's write 78 ms, its indexing plan 40 ms, at most 107 ms once |
| 2 | 2.9 s | 40 calls: median 47 ms, 90th percentile 75 ms, max 193 ms | 97 times, 2.32 s in all; batches mostly 12 to 15 ms, the first sync's write 120 ms then the indexing plan 58 ms |
| 3 | 3.1 s | 41 calls: median 50 ms, 90th percentile 77 ms, max 183 ms | 97 times, 2.36 s in all; the same shape |

The slowest call each time met the cold sync's write and the indexing plan back to back (its `lock` 115 to 174 ms): the mutex is not fair, so the refresh that lets it go between the two usually takes it again first. Runs 2 and 3 found the machine busier (the cold sync's write 111 ms against 72). Before the batch went from 512 to 128, the batches held the lock 50 to 130 ms each and the small repo's calls had a median of 143 ms.

Warm, every call refreshing (`BEACON_REFRESH_MS=0`), the same repo:

| Call | Total | Its refresh | The lock held during the refresh |
| --- | --- | --- | --- |
| `locate` in the worktree just edited | 114 to 119 ms | 58 to 61 ms | plan 2.2 ms, sync's write 7.3 ms, indexing plan 29 to 31 ms, the one batch 0.7 ms; then modules (37 to 42 ms) and the answer under it as before |
| `locate` in a second worktree | 56 to 60 ms | 37 to 40 ms | plan 2.3 ms, the check and an empty write under 1 ms; its git status (27 to 29 ms) runs without it |
| `index` after an edit | 144 to 158 ms (132 before, on a quieter machine: git status 9 against 8 ms, the indexing stage 37 against 34) | 92 to 107 ms | plan 2.3 ms, sync's write 7.5 ms, indexing plan 30 to 35 ms, the batch 0.8 ms; then modules and the prune (43 to 50 ms) |

The largest hold left in a warm refresh is the indexing plan's look for pending work over the whole view (30 ms on 12,000 files), which decision 0058 already skips when the worktree's counter did not move.

## Consequences

- A cold index, a slow git status or a dead network drive in one worktree holds up the others only for the length of one write; the pre-tool hook's 150 ms is spent behind another worktree's work only when it meets the first sync of a large cold repo.
- Throughput of a cold index is unchanged within the noise: the writes, not the parsing, are most of it (on the speed corpus the lock was held for about 80 % of the cold index).
- A call that needs no refresh can now answer while its own worktree's refresh is between batches; it sees the store as it is, consistent for its answer, and may make a new modules entry that the refresh's next call replaces.
- Two calls in the same worktree that both ask for the walk can each scan, one after the other: one that arrives after the other's scan began cannot know the scan saw its edit.
- The mutex is not fair: a refresh that lets the lock go and takes it again at once (its sync's write, then its indexing plan) can win it again before a waiting call; between batches the parsing gives the waiting calls their turn.
- Tests: `a_slow_scan_in_one_worktree_does_not_delay_another`, `two_refreshes_of_one_worktree_scan_once`, `a_walk_call_waits_for_the_refresh_that_walked`, `a_forget_during_a_scan_starts_the_refresh_again`, `a_remove_during_a_scan_does_not_sync_the_repo_again`, `a_view_written_during_a_scan_starts_the_refresh_again`, `a_profile_reload_waits_for_the_scan_in_progress` and `an_import_graph_built_from_a_missed_read_is_not_kept` in `src/ops.rs` (a `#[cfg(test)]` hook holds a scan until the test lets it go). With the scan run under the lock, the guard turned off and the graphs kept whatever was missed, the six other than the walk call's and the remove's failed; the first five after their 30-second limit. Audit 22 added the walk call's, the remove's and `a_pending_file_loses_its_stat_when_another_run_wrote_its_blob` in `tests/index.rs`, each failing before its fix, and made `two_refreshes_of_one_worktree_scan_once` reach the wait of a call stale by the window (it fails without that wait).
- **2026-11-30 (decision [0062](0062-answers-on-read-connections.md)):** the answer no longer runs under the lock either. `Ops::setup` still returns with it held, after the refresh and the module check; the call then begins a snapshot on a read connection and lets the lock go (`Ops::release`), so a call that needs no refresh answers beside a refresh's batches and beside other answers, each from the state its snapshot began at.

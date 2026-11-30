# 0055: The daemon keeps the last finished `impact --changed` answers and serves a repeated question from them

- **Date:** 2026-11-30
- **Status:** accepted

## Context

The daemon answers one request at a time: every method that reads the store takes the one lock in `src/ops.rs` (decisions [0006](0006-daemon-transport.md), [0024](0024-speed-of-the-hot-paths.md)). From 23 to 26 November another tool, Dashboard, called `beacon impact --changed --json` (some with `--base`) on one large repo 2,792 times across 8 worktrees, often several in the same second, as its contract allows ([0050](0050-json-for-dashboard.md)): 394 KB and 5.4 s per call on average, 15,158 s in all, of which the slow traces show 7,056 s spent waiting on the lock. Meanwhile the agents' `locate` averaged 400 to 540 ms (normally about 100 ms) and the pre-tool hooks (the read gate, the hints) waited 445 s on the lock. Most of these calls asked the same question again with nothing changed.

Each `impact --changed` call refreshes the worktree, walking for untracked files, whatever the refresh window ([0032](0032-impact-of-the-uncommitted-change.md), third audit R2), then compares the view with the base, builds or takes the graphs, and works out the users and tests of every changed symbol and file. Measured on the 10,000-file corpus of `timing_corpus` with 2,000 files changed (`impact_changed_repeat_timing` in `tests/graph.rs`, release, Windows), before this change:

| Answer | First call | Repeated call, nothing changed | Of which the refresh | Answer size |
| --- | --- | --- | --- | --- |
| text | 1,043 ms (symbol graph 146 ms) | 333 ms | about 60 ms | 3 KB |
| `--json` | 366 ms | 390 ms | about 60 ms | 638 KB |
| `--json --base HEAD` | 376 ms | 368 ms | about 60 ms | 638 KB |

So a repeated call spent about 270 to 300 ms working out the same answer again under the lock, against about 60 ms of refresh. Turning the JSON answer into the line the daemon writes takes 3 to 6 ms, and the daemon writes it to the socket after the handler has returned and the lock has been released (`daemon::serve`), so there was nothing to move out of the lock there.

## Decision

- **Keep the finished answer.** The daemon keeps the last 32 `impact --changed` answers (`CHANGED_ANSWERS`), over all worktrees, most recently used last, in memory only (`Inner::changed` in `src/ops.rs`), each as its text: the text answer, or the JSON object of contract v1 serialized, as the call returned it before the ledger and the `repo root:` line. A hit takes the shared text under the lock and rebuilds the answer from it after the lock is released (the text as a string, the JSON parsed back, exactly the same object with this crate's `serde_json` features `preserve_order` and `float_roundtrip`).
- **The key is everything that decides the answer**, worked out on every call after the call's own refresh, which still runs every time:
  - the worktree's root;
  - the worktree's `Cached` key after the refresh, the key the import and symbol graphs are already kept under: it is new whenever the profile files changed (stamp) or the effective view changed (any path, its content hash, or whether that content is indexed), so an edit of a tracked file, a staged change, a new or deleted untracked file, a file indexed since, and a profile change each give a new key;
  - `HEAD`'s commit id (a commit, a reset, a checkout), read each call;
  - the base's commit id, resolved from `--base` each call, so a moved branch or tag gives a new key;
  - the call's options: the whole `impact::Target` (target text, `budget`, `cap`, the `--base` text, which the text answer names) and `--json`.
  A key that differs in anything misses; a base that names no commit makes no key, and the call is worked out and fails as before.
- **A new answer replaces the worktree's answer to the same options** in an earlier state, which no later call can ask for in the usual run of things, so the 32 places hold answers that may still be asked for (32, not 8, after the audit: a tool on 8 worktrees asking with `--json` and with `--base`, beside agents' text calls, can keep more than 8 worktree-and-options pairs in use, and 8 places would drop each answer before it is asked for again); past 32, the least recently used goes. `forget_root` (a `repo forget`, a prune that removed the worktree) drops the worktree's answers.
- **Calls that queue up get the kept answer.** Calls that arrive while one is working out the answer wait on the lock as before; each then refreshes, finds the same key, and is served the answer the first one kept, in the time of its refresh.
- **Nothing else changes.** The answer is the same text and the same contract v1 object; the ledger still writes one row per call with the bytes served; the trace gets `cached=1` (served from the kept answers) or `cached=0` (worked out and kept), and `changed`, the milliseconds spent working out the answer or rebuilding the kept one from its text.

After the change, on the same corpus (release, Windows, the machine busier with other work: the refresh took 75 to 120 ms instead of 60):

| Answer | First call | Repeated call | Of which the refresh | Copying the kept answer |
| --- | --- | --- | --- | --- |
| text | 1,364 ms | 130 ms | 85 to 120 ms | 0.0 ms |
| `--json` | 650 ms | 125 ms | 85 to 110 ms | 10 to 12 ms |
| `--json --base HEAD` | 587 ms | 105 ms | 75 to 85 ms | 6 to 8 ms |

The part of a repeated call that is not the refresh went from about 270 to 300 ms to under 12 ms. These timings were taken when the kept answer was a `serde_json::Value` copied out under the lock; that copy has since been replaced by a rebuild from the kept text after the lock is released (see Consequences), not timed here.

## Consequences

- Dashboard's repeated calls on an unchanged worktree hold the lock for about the time of their refresh, and `locate`, `read` and the hooks wait that much less behind them.
- **What it does not solve.** The daemon still has one lock for every request, so a first call after a change (seconds on a large change in a large repo) still holds up everything behind it, and every call, hit or miss, still holds the lock for its refresh: on a large repo with many worktrees the refresh, not the answer, is then what Dashboard's calls cost. The lock itself is left to later work (D4 and D7 of the usage review of 2026-11-30).
- The key covers what the graphs' cache already relies on: an answer can only be stale where the graphs would be, that is when something outside the view and the profile changes what an import resolves to, which the view's paths and the profile are taken to decide.
- `HEAD` and the base are read just after the refresh, for the key, and read again once the answer is worked out; the answer is kept only when neither moved. A commit landing or a base branch moving while a long answer is worked out would otherwise keep the answer against the new commit under the old id, and a `git reset --soft` back to that commit, which leaves the view as it was, would be served it. Such an answer is still returned to its own call, only not kept. The same holds for an answer during which any read of a view file did not give the content the view holds: a changed file compared, a user of a changed method, a config file read to resolve imports (2026-11-30, below).
- Memory: at most 32 answers. A `serde_json::Value` takes 9 to 10 times its JSON text with this crate's `serde_json` features (measured: a 514 KB answer 4.5 MB, a 1.1 MB answer 11 MB), so the text is kept, and 32 answers cost their text size: about 13 to 30 MB at the sizes measured (394 KB on average, 910 KB the largest), 224 MB in the extreme of 32 answers each at the contract's cap. A hit takes only a shared reference to the text under the lock; the answer is rebuilt from it after the lock is released, with no copy under it.
- The answers are not kept across a daemon restart.
- 2026-11-30 ([decision 0060](0060-refresh-off-the-lock.md)): the refresh of every call, a first call's after a change included, now holds the lock only for its writes; working out an answer still holds it, which D7 (answers on read-only connections) is meant to lift. The import and symbol graphs are kept by the same rule as the answers: one built while a read of a view file missed is used for its call but not kept (audit 20 N1).

## Changes

- **2026-11-30 (audit 17 P2): an answer read from a rewritten file is not kept.** A changed file's text is read for the symbol comparison after the refresh; when an overlay file was rewritten in between, the text does not match the hash the view has, reads as none, and every symbol of the file counts as changed. Before the cache the next call corrected it; with the cache, if the file was back to the same content by the next refresh, the view was unchanged, the key the same, and the wrong answer was served until the view changed. The same holds for every other read of a view file the answer makes (audit 20 G1): the text of each user of a changed method, checked for the method's name (a user read as none drops out of its users), the config files read to resolve the imports of a deleted file (`tsconfig.json`, `package.json`, `Cargo.toml`, `pyproject.toml`, `composer.json`), and `composer.json` read for the Pest check of the `run:` line. So every read through `locate::file_text_in` that does not give the view's content (an overlay file whose content no longer has the view's hash, or is gone, or any read that fails) adds one to a process-wide count (`locate::missed_reads`); the daemon reads the count once the key is known, before the graphs and the answer are worked out, and keeps the answer only when the count has not moved by the time it is finished (and `HEAD` and the base did not move, as before). A count moved by another request working at the same time only leaves the answer unkept, the safe side. The answer itself is unchanged. Tests (`src/ops.rs`), through a test-only hook that runs just before a changed file's text is read for comparison (`changed::BEFORE_TEXT`): `a_changed_answer_read_from_a_rewritten_file_is_not_kept` rewrites the changed file itself; `a_changed_answer_that_read_a_rewritten_user_is_not_kept` rewrites an uncommitted user of a changed method after its own comparison read, so only the read for the method's users misses.
- **2026-11-30 (decision [0058](0058-change-counters-per-worktree.md)):** the `Cached` key in this answer's key is now recomputed when the worktree's own change counter moves, not the store's global generation; what changes it is unchanged.
- **2026-11-30 (decision [0062](0062-answers-on-read-connections.md)):** the answer is worked out on a snapshot without the store's lock, one at a time per worktree (`Ops::changing`): a call that finds one in progress waits for it without any lock and is then served what it kept, as calls queued on the lock were. The key's `HEAD` and base are read after the lock is released, and an answer is kept only when the worktree is still at the snapshot's `Cached` key and change counter.
- **2026-11-30 (audit 25 R1): the count of missed reads is per worktree.** With answers running at once (decision [0062](0062-answers-on-read-connections.md)), a process-wide count let a missed read in any other worktree, another session's or another repo's, leave an answer unkept, and the calls waiting on `Ops::changing` then each worked it out again in turn. `locate::missed_reads` now counts by the root of the worktree read (the reader's), whatever thread read it, and the daemon compares the count of the answer's own worktree; a missed read of its own still leaves it unkept. Test: `a_missed_read_in_another_worktree_leaves_a_changed_answer_kept` (`src/ops.rs`), which fails with the process-wide count.

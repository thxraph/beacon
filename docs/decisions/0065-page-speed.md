# 0065: The page's answers keep what they counted while nothing changed, and read the ledger on the side

- **Date:** 2026-11-30
- **Status:** accepted

## Context

The user's daemon logged slow page requests for a week: `stats.overview` up to 3,437 ms, `repo.list` 478 to 756 ms on every call (67 slow traces), `stats.activity` 268 ms. The page calls `repo.list` on the Activity, Repos and Savings views and `stats.overview` on Repos and for the top bar's count. Its data: `state.db` 34 MB (17,438 ledger rows, 110,998 touch rows), `index.db` 233 MB with ten listed repos and 27 synced worktrees (172,932 view rows, 300,227 symbols).

Measured on a copy of that home, release build of `dev` (52b1eac), the page's requests timed by a client five to six times in a row, then the phases with timing added (the machine was building other waves, so the figures move by a factor of two between runs):

| Request | Before |
| --- | --- |
| `repo.list` | 504 to 771 ms, every call |
| `stats.overview` | 1,800 to 3,242 ms, every call |
| `stats.overview` with `attention_only` (the top bar) | 35 to 185 ms |
| `stats.activity` (7 days) | 249 to 467 ms |
| `stats.savings` (all days, the Repos view) | 115 to 927 ms |

Where the time went:

- **`repo.list`'s symbols, 1.3 to 1.5 s** inside `stats.overview` (most of `repo.list` on its own): `store::worktree_info` per repo reads the effective view and then queries each distinct content for its symbol and section counts, one query per content (14,000 for the largest repo), on every call.
- **The count of the files in all views, 1.1 s warm and 3.6 s cold:** `COUNT(*) FROM view v WHERE v.hash IS NOT NULL AND EFFECTIVE` walks the `view_hash` index and looks an overlay row up for each of the 172,898 rows.
- **The index file's pages, 0.4 to 1.0 s:** `dbstat` reads every page of the 233 MB file.
- **Profiles, 60 to 280 ms:** `profile::find` reads and parses every home profile for each lookup, so `repo.list` parsed 100 files for ten repos, the Activity view's recent sessions up to 200 (a name per session) and its most-read files 100.
- **Last calls, about 110 ms:** one `MAX(time) FROM ledger WHERE repo = ?` per repo on the daemon's own `state.db` connection, under its mutex and inside the store's lock.
- **`stats.activity`'s hook part, 290 to 1,060 ms:** three `GROUP BY`s over the period's touch rows (60,000 in 7 days) in `hook::figures` and the most-read files.

## Decision

- **Symbols per worktree, counted once per change counter.** `repo.list` counts a worktree's symbols with one query (the symbols of the indexed contents of its effective view, each content once, as `worktree_info` counts them) and keeps the count with the worktree's change counter and root (`stats::PageKept::symbols`, a field of `Ops`); a write that changes the view or indexes a content it holds moves the counter (decision [0058](0058-change-counters-per-worktree.md)), and the next call counts again. The file count already came from `store::files_shared`, kept the same way.
- **The whole index's figures, read once per change of the file.** `stats.overview` reads the pages by table, the totals but the worktrees and the languages through a read-only connection of its own, kept in `PageKept` with what it read and the file's `PRAGMA data_version` at that read; a later call whose `data_version` is the same (no connection, the daemon's writer or another process, committed since) answers from them. The reads run in one read transaction, so the parts and the totals describe one state; a kept connection found still inside a transaction (a panic between `BEGIN` and `COMMIT`) is dropped and a new one opened (audit 27 P3). The connection is its own, not one of decision [0062](0062-answers-on-read-connections.md)'s pooled readers, since a `data_version` compares only with the same connection's. Only the worktrees and the attention queries stay on the store, on a snapshot (decision 0062).
- **The files count without a look-up per row:** the rows with a hash, less the index rows an overlay row of the same path shadows (`CROSS JOIN` with the overlay rows outer). 1,063 ms became 191 ms on the copied index; the same count.
- **Home profiles parsed once per answer.** `profile::HomeProfiles` reads and parses `<home>/profiles/*.toml` once and answers `find` for many checkouts (a home profile that does not parse gives its error's text for every lookup, as `find` would); `repo.list`, `repo::resolve` and the LAN check `names_known` use it, and `repo::Names` gives the statistics' repo names with one lookup per common dir.
- **Last calls in one query on the side.** `repo.list` reads `MAX(time)` per repo with one `GROUP BY` through a read-only connection to `state.db` before taking the store's lock (decision [0030](0030-stats-read-state-on-the-side.md)); a file or ledger that cannot be read gives no last call, as before. `repo.list` no longer creates `state.db`.
- **Trace phases:** `stats.overview` adds `repos`, `attention`, `index` and `kept=1` when it answered from what it kept; `stats.activity` adds `calls`, `sessions`, `recent` and `hooks`.
- **Rejected:** an index on `ledger(repo)` (a state step, and one query over 17,000 rows takes about 15 ms); keeping `dbstat`'s answer by the files' sizes and modification times (after a checkpoint the write-ahead log is written again from its start, at the same size); keeping `stats.activity` (its period ends now, and every hook writes `state.db`).

After, on the same copy and machine, alternating the two builds twice; every answer identical to the old build's (compared as JSON, key order included, without the daemon's pid and uptime):

| Request | Before | After (first call; then) |
| --- | --- | --- |
| `repo.list` | 504 to 771 ms | 338 to 447 ms; then 25 to 31 ms (23 ms in the daemon, 6 ms of it under the store's lock) |
| `stats.overview` | 1,800 to 3,242 ms | 631 to 996 ms, and after each write to the index; then 29 to 55 ms (25 ms in the daemon) |
| `stats.overview` with `attention_only` | 35 to 185 ms | 16 to 27 ms |
| `stats.savings` (all days) | 115 to 927 ms | 70 to 87 ms |
| `stats.activity` (7 days) | 249 to 467 ms | 184 to 551 ms |

## Consequences

- The page's views answer in tens of milliseconds while the index is unchanged. While sessions write the index, `stats.overview` reads the index file again after each write (about 0.6 s here, most of it `dbstat`), and `repo.list` counts again only the worktrees that changed.
- The daemon keeps one more read-only connection to `index.db` open once `stats.overview` was asked; it holds no transaction between calls, so it never holds back a checkpoint.
- `stats.activity` is unchanged but for its names: its hook part (touch rows grouped three ways in `hook::figures`, shared with `beacon ledger`) is most of its time, and grows with the touch log. Faster needs one pass over the period's touch rows, or an index for those queries (a state step); left for the ledger's own work.
- A test that read `state.db` after only `beacon repo list` had made it now finds no file (`tests/hook.rs`'s `rows` gives none then).

# 0064: A failed call keeps why it failed, the misses report classes every search and read and is written by the daemon each day, and hook rows are kept 90 days

- **Date:** 2026-11-30
- **Status:** accepted

## Context

The review's O2 proposal named four gaps. The ledger records only whether a call succeeded: on the user's daemon over 7 days `pack` failed 17 of 83 calls, `schema` 11 of 85 and `read` 43 of 3,986, and nothing tells why (the served text is never stored, decision 0010). `beacon misses` classes only what its rules count (searches for a known name, large whole reads): about 620 of some 15,700 shell and built-in reads and searches in 3 days, the rest unknown; it had been run by hand twice, and the read gate's re-measure (decision 0048) waits on it. Nothing deletes old rows: `state.db` was 34 MB with 17,438 ledger rows and 111,000 `touch` rows after 16 days, growing about 2 MB a day, nearly all of it the hooks' `touch` rows. The proposal's risk: a one-way state step like 0.2.0's, and background work that must stay off the store's lock.

Measured on a copy of the user's home (2026-11-30): the read gate's counts in `stats.savings` (`MIN(time)` of the gate actions, and their counts in the period) scan `touch` through `touch_time`: 14 ms and 21 ms on 111,000 rows. With an index on `touch(action, time)`, 0.03 ms and 0.1 ms; the index adds about 2 MB (6%) and 120 ms to the step.

## Decision

- **State step 9**: `ALTER TABLE ledger ADD COLUMN failure TEXT` and `CREATE INDEX touch_action ON touch(action, time)`. One way, as every step: a build that knows 8 steps refuses the file.
- **The failure kinds** (`src/failure.rs`), set where the daemon writes the ledger row (`Ops::serve`, one marked line, before the `repo root:` line rewrites the error into text), chosen from what the handlers return:
  - `not-in-repo`: the folder is in no worktree and none was found (`not inside a git worktree...`, also when the call's paths name several repos);
  - `paused`: the folder holds only paused repos (`..., all paused: ...`);
  - `no-modules`: `pack` in a repo with no modules (`this repo has no modules`, `the X adapter found no modules`);
  - `no-schema`: `schema` with no source found (`the profile names no [schema] source, and none was found`, `schema source X is not a file`);
  - `no-such-file`: a target that is no file of the view (`... is not a file in this worktree`), outside the worktree, excluded by the profile, a folder, the root folder;
  - `no-such-name`: no symbol, section, module, task pack, note or proposal of that name;
  - `stale-pointer`: `stale pointer: ...`;
  - `bad-args`: a request that does not deserialize (`serde_json::Error`), a revision that does not resolve (`git::BadRev`), and the handlers' own refusals of their arguments (`read needs a target or targets`, `not a pointer or a file`, `unknown note kind`, ...);
  - `other`: anything else (an index error, a panic).

  `no-such-name` is the one kind added to the proposal's list: a `read` of `path#symbol` with a wrong name and `pack` of an unknown module are failures of their own, and folding them into `no-such-file` or `other` would hide the commonest cause. The message rules are fixed starts and ends of messages, checked on the first line only, so a path quoted in a message cannot change the kind; `tests/failures.rs` makes every kind happen through the daemon, so a reworded message shows up as a failing test, not as a silent `other`.
- **`beacon ledger`** prints, after the tool table, a table `tool | failed because | calls` when any call in the window failed; a failed row without a kind is `unknown`. **`ledger --json`** gains `failures` per session, an object of kind to calls (`{}` when none failed), added after the other fields: contract v1 is kept (nothing renamed or removed; decision 0050).
- **Table 6 of `beacon misses`**: every call the baseline counts as a search or a read, in one of eleven classes (`CLASSES` in `src/misses.rs`): a search for a name Beacon knows, a common name, a plain word no symbol is named, another text search, files by name; a whole read of an indexed code or test file (large, small), a ranged one, a Markdown file, another file; a read of no one file. Searches use rule 1's parser and definitions; reads use the read gate's parser (`rules::file_read`), so the two features count the same calls the same way. A file of a worktree removed since is found as the follow check finds it. Each class has its count and the bytes its results returned, per repo and in total (`calls` in the JSON), and the summary gets one line with the share that read no one file. On the user's logs the unknown share went from about 95% to 14% (3 days) and 19% (7 days): that remainder is command lines with pipes, several files or second commands, which no rule can tie to one file.
- **The daemon writes the day's misses report** (`src/daily.rs`): one thread, started once the daemon holds its socket (as the update check, decision 0057); 10 minutes after the start and then once each UTC day it writes `misses-<UTC date>.md` and `.json` for the last 7 days from every logs folder under `~/.claude/projects/`, unless the day's report exists. The parsing runs on a rayon pool of 2 threads of its own, not the global pool the requests' work uses; it opens `index.db` and `state.db` read-only on the side like `beacon misses` (decision 0030's reasoning), never the store's lock or the daemon's state connection. Then it keeps the newest 30 dates of misses reports (both files of each) and deletes the older ones; other files in `reports/` are left. A development build writes no report unless `BEACON_TEST_DAILY_MS` is set, so a test's daemon never reads the real logs.
- **Retention**: the same pass deletes the hooks' `touch` and `session_start` rows older than 90 days, 1,000 rows per transaction through its own connection with a short pause between batches, so a hook's or the ledger's write waits at most one batch. `session_start` is the hooks' too (written by the session-start hook, read only to follow a session after a clear), so it goes with them. **The ledger is kept**: it is the savings history (`stats.savings` with `days` 0 starts at its first row, the page's Savings view sums it), its rows are a sixth of the hooks' (about 1,250 a day against 8,000), and nothing measured asks for less of it. Notes and task packs are kept too (dead ends already expire, decision 0015).

## Consequences

- A user who goes back to a build before step 9 cannot open `state.db` with it (the message names the version); the upgrade text says so, as for 0.2.0's step 8.
- Rows written before step 9 keep no kind; they read as `unknown` until they leave the window. An older daemon still running after the step (before `beacon upgrade` replaces it) writes rows without a kind; those are `unknown` too.
- A new error message in a handler is `other` until `src/failure.rs` names it; the unit test lists the messages, the integration test makes each kind happen.
- The daily report reads up to a week of logs once a day (7.9 s with 24 threads on the user's 469 transcripts; longer on 2), at most 10 minutes after a daemon starts. Its numbers name repos, symbols and paths of the user's repos and stay in `<home>/reports/`, as before.
- `state.db` stops growing with the hooks' log after 90 days but does not shrink: SQLite reuses the freed pages; a `VACUUM` was not added (it would rewrite the whole file under the write lock).
- The gate's `first` figure in `stats.savings` (the first gate row) moves forward as old rows are deleted.

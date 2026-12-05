# 0030: The statistics read state.db through their own read-only connection, and days are cut in local time when it can be had

- **Date:** 2026-11-14
- **Status:** accepted

## Context

Wave 7.2 adds `stats.*` daemon methods for the page's statistics tabs. `stats.activity` scans the ledger and the hooks' touch log for a period, which with `days = 0` can be every row ever written. The daemon holds `state.db` in one `State` behind a mutex, and every Beacon tool call takes that mutex to write its ledger row. A long scan under that mutex would delay tool calls. The figures are per day, and "a day" has to be cut somewhere; the `time` crate can read the local offset on Windows, but refuses on Linux in a multi-threaded process (which the daemon is).

## Decision

- **A read-only connection per request.** `stats.activity` opens `<home>/state.db` with `State::open_read_only`, as `beacon ledger` does, and never takes the daemon's own connection. The file is in WAL mode, so the reader sees a consistent snapshot while the daemon keeps writing. A missing file reads as no rows.
- **Rejected:** taking the daemon's `State` (simple, but a whole-history scan blocks tool calls for its length); a background cache of aggregates (new state to keep right for figures nobody looks at most of the time).
- **One set of queries.** The ledger and hook figures are data functions in `src/state.rs` (`calls`, `by_tool`, `read_whole`, `sessions`) and `src/hook.rs` (`figures`), which both `beacon ledger` and `stats.activity` use, with an optional repo filter.
- **Days at local midnight when possible.** `time::UtcOffset::current_local_offset()`; when it fails (Linux daemon) the cut is UTC, and the answer's `zone` says which. Today's offset is used for every day of the period.
- **Periods are whole days.** `days = N` is today and the N - 1 days before it, so a chart has N bars; `beacon ledger --days N` keeps its rolling N × 24 hours.

## Consequences

- Opening the file costs about a millisecond per request; the page asks once per view.
- On Linux the page's days end at UTC midnight, not local midnight.
- Around a daylight-saving change, days before it are cut an hour off.

## 2026-12-03: the ledger and Activity count agent calls only

`beacon ledger` and `stats.activity` (the page's Activity view, `beacon stats activity`) counted the command line's calls (ledger rows with session `cli`: `beacon` commands run from a shell or a program, such as `--json` callers) with the agents', though no agent saw that text; `stats.savings` and the sessions already left them out. In two days, 127 command-line `impact --json` calls on one repo were 57 MB, 14.4 million "tokens", 86% of all the tokens the ledger reported. Now the headline, the tool table, the failures table and the `read` line of `beacon ledger`, and the totals, `tools`, `per_day`, `read_whole` and `hooks.opened.beacon_read` of `stats.activity` (so the page's Calls, Tokens served, slowest 99th percentile, Failed calls and the Beacon read bytes of What still goes around Beacon), count the agents' calls only; both headlines say `served to agents`, and with command-line calls only both texts say `no agent calls recorded` in place of the agents' tool table. The command line's calls are shown apart: in `beacon ledger` a line and a table by tool (calls, failed, tokens, median ms) after the agents' part, so their failures still show; in `stats.activity` a `cli` object (calls, tokens, and per tool calls, failed, tokens and median ms), one line in `beacon stats activity` and one note under the page's Per tool table. `State::calls` still returns every row, each marked `cli`, and its callers split them; `State::failures` and `State::read_whole` leave `cli` out; `state::cli_line` is the one sentence both texts print. No state step. Audit 36 added `beacon_read`, the empty-state text, the headlines and the failed column.

## 2026-12-05: the Repos view's last call is the latest agent call

The last call of `repo.list` (the page's Repos view, `beacon repo list` in text and `--json`) and of `repo.worktrees` (per worktree) still took the latest ledger row, so a `beacon impact --json` run from a shell showed as a repo's last call though no agent called. Both now leave the command line's rows out with the same test as the ledger, the session `served::CLI`, bound as a parameter (`session != ?`). Cost: `repo.list`'s query (`repo IS NOT NULL AND session != ? GROUP BY repo`) has no index to use, as before (only `ledger_time`; decision [0065](0065-page-speed.md) rejected `ledger(repo)` as a state step for about 15 ms on 17,000 rows), so it scans the ledger once; the extra comparison does not change its time (on a synthetic 100,000-row ledger, 54 ms before and 53 ms after, best of 7). `repo.worktrees`' `MAX(time) ... WHERE worktree = ? AND session != ?` walks `ledger_time` from the newest row and stops at the first match. No state step.

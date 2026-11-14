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

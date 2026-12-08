# 0081: Recent work, heat and "agents miss this" are read from the hooks' log and the misses report, and laid on the board's cards by the daemon, on this machine only

- **Date:** 2026-12-08
- **Status:** accepted

## Context

The card map ([decision 0080](0080-the-card-map.md)) shows the code as the index holds it. The user also picked (Dashboard artifact 127, pick D; artifact 130, the card extras) three things that read what sessions did rather than the code: **Recent work** (the sessions of the last days that edited the repo, with their handoff notes, and their files lit on the board), **heat** (how much sessions read and edited under each card) and **agents miss this** (the files agents reached after a `locate` answer that did not put them first). The spec is Dashboard artifact 129, version 2: section 6 and sections 9.7 to 9.9, wave D. Where 0080 and the spec differ for what 1a and 1b built, 0080 holds.

What there is to read:

- The hooks' `touch` table in `<home>/state.db` (decision 0016): `id`, `time` (unix seconds), `session`, `repo` (the common dir), `worktree` (the root the call was made in), `tool`, `action` (`read`, `search`, `edit`, `shell`, and the daemon's own actions), `path` (repo-relative, `/`), `bytes`, `agent` (a subagent's id, null for the main agent). The daily work keeps 90 days of rows (decision 0064). Indexes: `touch(time)`, `touch(session)`, `touch(action, time)`.
- `note.session` (decision 0050): the session that saved a note.
- The daily misses report (decisions 0034, 0064): its JSON had per-repo totals only, no list of files.

The spec has the page sum a module's or folder's files from `{path: [reads, edits]}` and the report's paths. A path's card is not something the page can work out: a module card covers the files `module_of` gives it (the longest member prefix of every module), and a folder card of a module only that module's files under its prefix. The daemon has that rule already: what changed against `HEAD` and the notes badge are counted with each card's cover (`board::Cover::holds`).

## Decision

### Where it is worked out

- **The daemon lays it on the board's cards**, beside the notes, after the kept level is copied (`board::lay_activity`): `Card.heat` `{reads, edits, step}`, `Card.missed` `{files, count, best_rank}`, and with a chosen session `Card.edited` (how many files under the card it edited); null where there is none. A symbol card covers no file and gets none. Only the view's code and test files count, as for what changed (`graph::is_code`): a README, a doc, a lock file or a path under a nested worktree lights no card, `(no module)` included. The page draws what it is given. This differs from the spec, which had the page match paths to cards; the cover is the daemon's, so the counts are made as what changed is, and no list of files travels to the page.
- **`graph.board` takes `session`**: the heat is then that session's rows only, and `edited` is set. It changes nothing kept: the level's key does not include it. For a LAN peer the page's API layer (`ui::page_params`) drops `session` and sets `activity: false`, with which the board reads nothing of this; only that layer sets the marker.
- **Local only.** `ui::strip_source` nulls `heat`, `missed` and `edited` wherever they are for a LAN peer (unit test `what_sessions_did_is_dropped_for_the_lan`), and the page draws none of them, nor the `Recent work` button, when it is read-only. `stats.recent` and `stats.heat` are on `LOCAL_ONLY_METHODS`: a handoff's text can say anything, and what sessions did is this machine's. `stats.misses` stays on the LAN's list, but `strip_source` leaves the report's `missed_files` out of a LAN reply: what agents missed is this machine's, as the board's `missed` is.

### `stats.recent {repo, days}`

- `days` 7 by default. The repo is resolved as the graph methods resolve theirs (its main checkout, then `git::discover_fast`), so its common dir is spelled as the hooks and the board spell it; `stats.activity`'s `repo_key` reads every stored spelling from the rows, a scan of the whole log this method should not pay.
- `touch` rows with `action = 'edit'`, a path, the repo, and `time` in the window, read on the side read-only connection (decision 0030), through `touch(action, time)`.
- The answer: `{days, since, sessions: [{session, first, last, worktree, files, edits, agents: [{agent, edits, files}], note}]}`, newest last edit first. `files` is every file the session edited, its subagents' included, sorted; `agents` the subagents apart, by their first edit. `worktree` is the root of the session's newest edit when that is not the repo's main folder (the common dir without `/.git`), else null: the spec's "its worktree, when it edited in one". `note` is the first 160 characters (`board::one_line`) of the session's newest note with `kind = 'handoff'` in the repo, joined by `note.session = touch.session`.
- No cap on the sessions: 7 days of a busy machine gave 140 sessions in the measurement below.

### `stats.heat {repo, days, session?}`

- `days` 14 by default. `read` and `edit` rows with a path (a shell command names none, and the read gate's and the daemon's own actions are other actions). These are the built-in tools' reads and edits and the shell's reads: Beacon's own `read` logs no `touch` row (the post-tool hook does not record `mcp__` tools, and the ledger keeps no path), and a whole read the read gate denied never ran, so a module agents read only through Beacon shows no reads. The page says `built-in reads and edits`; logging `read`'s targets is a later idea., every worktree's rows by the same repo-relative path, `session`'s alone when given.
- The answer is the spec's `{path: [reads, edits]}`, paths with at least one row only. The board lays the same figures on its cards; the page itself does not call it.
- **Steps** (`recent::heat_step`, on reads plus edits): none at 0, then 1, up to 3, up to 10, up to 30, more. The spec's "1, 3, 10, 30 and more" read as the upper bounds of the first four steps, so there are five and a step means the same on every board.

### Kept

- `stats.recent` is kept per Beacon home, repo and `days` until the largest `touch.id` or the notes' stamp (`note::stamp`: largest id and count) moves; `stats.heat` per home, repo, `days` and session until the largest `touch.id` moves; each map holds at most 64, cleared when full. The window is not part of the key: rows that age out of it stay counted until the next row comes, as the spec says.
- The newest misses report's `missed_files` are kept per report file, its time and its size.

### `missed_files` in the misses report (decision 0034)

- Worked out in the follow check's existing loop over each batch of `locate` calls (`misses::parse`), with no second pass over the logs: for a batch with at least one answer and a file touched next (`touched_file`), the best place any of its answers gave that file (`ranked_files`), as the ranking score counts a batch (decision 0056). A place other than 1, or none, is a miss of that file: its count goes up by one and its best place is kept.
- Each repo's entry gets `missed_files: [{path, count, best_rank}]`, the most missed first, then by path, at most 200 (`MAX_MISSED`), over the report's window. `best_rank` is null when no answer named the file. A code or test file is given by its path as stored; any other by the follow check's lower-case form. The total has no list.
- **On the board:** a file is marked at a count of at least 2 (`MISSED_AT`): a file card `⚑ agents miss this`, a module or folder card `⚑ N files missed`, the files at 2 or more under it, their counts summed and the best rank of all; the tooltip and the details say how often and the best rank. An older report without the field marks nothing, and nothing fails.

### The page

- **Heat:** five 4-pixel segments on the card's left edge, lit from the bottom up to its step, in the step's colour (two muted ambers, then the accent, warn and bad colours). Its tooltip and the card's details: `12 reads, 3 edits in 14 days` (`by the chosen session` with one).
- **Agents miss this:** a red badge in the card's badge row, after the notes and tests badges; `⚑ missed` when the long one does not fit.
- **Recent work:** a `Recent work` button in the board's bar opens a panel at the top of the lists column: each session a button (when, files, subagents, the worktree, the handoff's line) with its files and each subagent's files folded under it. Choosing a session asks the level again with `session` and draws it; choosing it again, or closing the panel, lets it go. The choice holds across levels for the repo, in the page's memory only. A purple `Edited` tag (`N edited` on a module or folder) sits left of the change tag, and the legend adds its key.

## Measured

`recent_work_on_90_days_of_rows` (`tests/it/speed.rs`, ignored), a release build on the development machine, 2026-12-08: 270,000 synthetic `touch` rows over 90 days (3,000 a day, one in six an edit, 40 sessions a day, 2,000 paths, half the rows another repo's), the calls made through `Ops::handle` in the test's process, two runs:

| Call | First (read) | Again (kept) |
| --- | --- | --- |
| `stats.recent` (140 sessions) | 28 to 35 ms | 4 to 5 ms |
| `stats.heat` (1,000 paths) | 42 to 46 ms | 3 to 5 ms |
| `graph.board` with the heat laid on (heat kept) | 11 to 24 ms | |

The spec's target for `stats.recent`, under 50 ms on 90 days of rows, holds when it is read.

## Consequences

- The board answers what sessions did from data Beacon already logged; nothing new is written, and a state file or report that cannot be read leaves the marks off, not the board.
- Choosing a session redraws the level (one more `graph.board`, the level kept), so the layout does not move.
- The hook stores a touch row's path canonicalised (`git::identity`, the on-disk case), relative to the worktree it found, so only a case-only rename the disk did not follow mismatches a card. A built-in Read of another worktree's file by its absolute path, made from the main checkout, is stored under the main worktree as `.claude/worktrees/<wt>/...` and counts on no card.
- A long footer runs under a tag, as wave 1a drew it.

## Audit 48 (2026-12-08)

An audit of wave D found one medium and four low items; the coordinator decided its two open questions. What changed:

- **WO-1 (medium):** `lay_activity` matched every touch and missed path with the cards' covers, so `(no module)` (and a repo without modules' root `(files at the root)` card) collected README, docs, `CLAUDE.md`, lock files, `.git/**` and `.claude/worktrees/**` activity. It now keeps only the view's code and test paths, as `with_changes` does. `recent_work_heat_and_missed_files` adds a README read twelve times, a doc edited, a nested worktree's path read and a doc missed three times: `(no module)` stays without heat, `edited` and `missed`, and `shop`'s heat does not change. `stats.heat` and `stats.recent` still answer every path (Recent work lists every file a session edited).
- **WO-2:** one session's heat is read through `touch(session)` (`recent::SESSION_HEAT_SQL`, its `action` and `time` terms written `+action`, `+time` so the planner leaves `touch_action`, which read every row of the window: 23 ms against 0.2 ms on 270,000 rows in the audit's probe); unit test `heat_reads_through_its_index` (`EXPLAIN QUERY PLAN` of both statements). The incremental counting the audit offered was not taken.
- **WO-3:** for a LAN peer, `ui::page_params` drops `session` and sets `activity: false`; `board::answer` then skips `lay_activity` (no state file opened, no heat read, nothing added to the kept heat). `strip_source`'s nulling stays as the second guard. Unit test `a_lan_board_call_reads_no_activity`; a local caller's `activity` is removed.
- **WO-4:** `misses::rank` and `misses::best` are the one copy the follow check and the ranking score use; behaviour unchanged.
- **WO-5:** the tags are drawn at `CH - 18`, under the badge row (63 to 78) rather than overlapping it by 3 pixels; while `Changed` hides the change tags, the `Edited` tag moves into the change tag's place. Page check `board tags under badges`.
- **Open question 1, decided:** the heat does not see Beacon's own `read` nor reads the read gate denied; the tooltip, the legend and the help say `built-in reads and edits` and that Beacon's read is not counted (above).
- **Open question 2, decided:** `missed_files` is local only, as the board's `missed` is: `ui::strip_source` drops a `missed_files` key from LAN replies, so the LAN's `stats.misses` no longer carries it (`n1_a_lan_peer_gets_no_source_text` writes a report with a marker in a missed path).

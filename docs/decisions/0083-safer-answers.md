# 0083: Safer answers: `impact` never says "nothing uses it" without looking by text, `locate` names look-alike definitions, and a recorded write ends the refresh window

- **Date:** 2026-12-09
- **Status:** accepted

## Context

The user asked to make Beacon safer to use. Three ways an agent could be misled by an answer that looks complete:

1. **A wrong "nothing uses it".** `impact <symbol>` lists the users the symbol graph resolves. What the graph cannot see (a name called by string, a route table in JSON, a handler named in config, a call through a value of another type, a language without uses) gives `nothing uses it`, and an agent may then delete or change code that is used.
2. **The wrong look-alike.** A name defined in several files (`save`, `load`, `index`) gives several pointers that look alike; with the budget cut, some are not even shown, and an agent may edit the first one when it meant another.
3. **An answer up to 2 seconds old after an edit.** The daemon skips the refresh of a worktree within `BEACON_REFRESH_MS` of the last one (default 2000 ms, decision [0008](0008-locate-ranking-and-pointers.md)). Right after an edit, `locate` and `impact` could answer from the view before it (`read` never serves old text: it hashes the working file). The post-tool hook already records writes in the touch log for the walk (decision [0047](0047-untracked-walk-after-writes.md)), but only the walk read them; the window did not.

## Decision

- **`impact`: the name by text when nothing resolves.** When a defining file shown for a symbol has no users, `impact` looks for the name as a whole word (case included) in every file of the view through the daemon's text cache of `occurrences` (decision [0079](0079-occurrences-tool.md); `occurrences::word_lines`), leaving out the files `never_index` and `exclude.search` match, binary files and files over 4 MB. Lines inside the definitions the target names do not count, nor do files that a resolved user of another definition shown is in. The count line then says `no resolved uses; the name appears outside its definition in N files (by text, not resolved): a.ts (2), b.ts (1), …`, code and test files first, at most 10 entries and about a quarter of the budget, then `, … N more`; or, when no other line names it, `nothing uses it; no file mentions the name outside its definition`. Only when nothing resolved: an answer with users reads no text and is unchanged. A very common name (`id`, `get`) costs one search of the cached texts (one regex with a literal prefilter) and a list cut at 10 entries; the count says how many files there are.
- **Not in `impact --changed`.** It is asked after every change, its added symbols have no users as a rule, and it must stay fast; its sections stay as they were. `impact` has no JSON form for a symbol (`--json` goes with `--changed`), so there is nothing to add there.
- **`locate`: one line for look-alikes.** When the query names one identifier (a word or a qualified name) and two or more files of the answer's scope define a symbol of exactly that name (stage-1 hits of the same case, the qualified name's parent included), one line before the pointers names them in answer order: `` `save` is defined in 4 files: src/a.ts, src/b.ts, … (pick by path)``, at most 5 paths and `, … N more`. It counts toward the budget. It is read off the ranked hits, so it costs no query.
- **A recorded write ends the refresh window.** A refresh notes the touch log's last row id when it begins (`Inner::touch_mark`, one `MAX(id)` query). A call inside the window refreshes first when the log holds, after that id, a row for the worktree with action `edit` or tool `Bash` or `PowerShell` (`Inner::written_after`: the rows that already make a walk due, decision 0047, looked up by row id, so each write is seen once whatever second it was made in). The touch log is read through the daemon's existing read-only connection to `state.db`; no file means no write, a failure counts as one (as for the walk). Nothing in the hooks changed.
- **The MCP tool definitions are unchanged**: the answers say what they are, and the overhead stays as it was.

## Consequences

- An agent that asks `impact` about a symbol nothing resolves sees where the name still appears, and that this is by text, not resolved. False alarms are possible (a word in a comment, another symbol of the same name in a file that does not use this one); they cost a look, where a silent "nothing uses it" could cost a deletion.
- The text search runs only on the "nothing resolved" path: its first call in a daemon reads every file of the view into the cache (as the first `occurrences` call does), later ones search the cached contents. On large repos that path is slower than before; the common path is not (timings below).
- `locate` of a name defined in several files spends one line of the budget on the list of files.
- A write ends the window only once its row is in `state.db`. The post-tool hook is installed with `"async": true`, so Claude Code may run the next tool call before the hook has written the row: that call still answers from the window (at most `BEACON_REFRESH_MS` old), and the one after it refreshes. `NotebookEdit` and `MultiEdit` calls are not in the matcher `init` installs (decision 0047), so they do not end the window; their files are seen at the window's end as before. A file changed by something the hooks do not see (an editor, a build outside Claude Code) is seen at the window's end, as before.
- Each call inside the window now runs one query of the touch log by row id (only the rows since the last refresh are looked at), and each refresh one `MAX(id)`; both are well under a millisecond.

## Timings

Measured on 2026-12-09 on a private repo of the maintainer's (14,193 tracked files, 99,141 symbols), release builds of `dev` (`6fca968`) and of this change, each with its own scratch Beacon home holding the same index, Windows. The daemon's own `trace … total=` in milliseconds, after one call of the same question (the "first" column, which for the text search includes reading every file of the view into the cache the first time); median of the next 5 calls, run one after the other. With the default window (2,000 ms) the five calls fall inside the window, so they measure the answer and, for this change, the query of the touch log; with `BEACON_REFRESH_MS=0` every call refreshes first, so they include the `MAX(id)` of the touch log as well.

| Call | Window | `dev` first | `dev` median | this change first | this change median |
| --- | --- | --- | --- | --- | --- |
| `locate` of an identifier defined in 4 files (look-alikes line) | 2,000 ms | 465 | 54.0 | 484 | 49.4 |
| `locate` of three words | 2,000 ms | 134 | 77.9 | 116 | 74.1 |
| `impact` of a function with 4 users | 2,000 ms | 570 | 4.7 | 467 | 5.6 |
| `impact` of a function nothing resolves, named in 2 other files | 2,000 ms | 29 | 4.5 | 192 | 17.4 |
| `impact` of a common name nothing resolves (`db`, in 3,863 files) | 2,000 ms | 35 | 5.1 | 61 | 21.7 |
| `locate` of an identifier defined in 4 files | 0 | 410 | 66.7 | 416 | 66.9 |
| `locate` of three words | 0 | 94 | 92.7 | 109 | 96.7 |
| `impact` of a function with 4 users | 0 | 424 | 29.1 | 436 | 30.1 |
| `impact` of a function nothing resolves | 0 | 31 | 30.5 | 179 | 38.7 |
| `impact` of a common name nothing resolves | 0 | 24 | 26.8 | 42 | 39.2 |

`locate` and `impact` of a symbol with users are unchanged within the noise of the machine (a few milliseconds either way between runs of the same build), with and without a refresh. `impact` of a symbol nothing resolves costs one search of the cached texts more, about 12 to 17 ms on this repo, and the first such call of a daemon about 160 ms more to read the texts (shared with `occurrences`, which then finds them read).

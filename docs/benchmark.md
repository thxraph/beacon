# Baseline and benchmark

Beacon is kept only if whole tasks get cheaper, so it is measured two ways: a baseline of how tokens are spent today, and a benchmark that runs the same tasks with the tool off and on.

## Baseline

```
beacon baseline --logs <claude logs folder> [--logs ...] [--repo <path>]... [--days 14] [--out <file>]
```

- `--logs` is a Claude Code project folder such as `~/.claude/projects/D--00-projects-otherapp`.
- `--repo` keeps only records whose working directory is inside that path (worktrees under it included).
- The report goes to `~/.beacon/reports/baseline-<date>.md` unless `--out` is given.
- The same figures are written as JSON beside it, with the extension `json` (`baseline-<date>.json`); when `--out` itself ends in `.json`, the JSON goes to `<stem>.data.json` so it never overwrites the report. The Markdown is rendered from that JSON, so the two always agree. `beacon stats baseline` and the Token use part of the page's Savings view read the newest of these; a report from an older build has no JSON, and `beacon baseline` must be run again to see it there.

### Baseline JSON

One object: `since`, `now` (the window), `logs`, `repos` (the filters), `files_parsed`, `runs` (`main`, `subagent`), `lines_skipped`; `totals` (`turns`, `input_uncached`, `input_cache_write`, `input_cache_read`, `input_total`, `output`, `prompts`, `compactions`, `images`, `tool_output_bytes`); `categories` (`name` as in the report's category table, `calls`, `bytes`, `tokens` = bytes / 4, `persisted_bytes`); `tools` (top 20) and `commands` (top 25) as `name`, `calls`, `bytes`; `reads` (`bytes_by_kind`, `same_file`, `same_range`, `files` top 20); `search_file_names_by_kind`; `days`; `per_run` (main and subagent: count, median and p90 turns, input, tool output); `agent_types` (runs, median turns, median input); `top_runs` (top 10 by input).

The report gives totals (turns, input tokens split by cache use, output tokens), tool output by category and by tool, shell commands by leading command, what the Read tool returned by file type, repeat reads, per-day and per-run figures. How the figures are worked out is in [architecture.md](architecture.md). What the first one showed is in [decision 0004](decisions/0004-baseline-changes-the-plan.md).

## Misses

```
beacon misses [--days 7] [--repo <name>] [--logs <claude logs folder>]...
```

What sessions in tracked repos did around Beacon, read from the same session logs as the baseline (the same discovery: `*.jsonl` in each logs folder are sessions, `*/subagents/*.jsonl` subagent runs; streamed line by line, files in parallel). Without `--logs` it reads every folder under `~/.claude/projects/`. Why these rules, and what they cannot say, is in [decision 0034](decisions/0034-misses-report.md).

- **Which sessions.** A record counts when its timestamp is within the last `--days` days (rolling, N × 24 hours, as `beacon baseline --days`) and its `cwd` is inside a repo listed and active in `<home>/repos.toml`: under the repo's main folder, under a worktree root the index has synced, or under a linked worktree git records in `<common dir>/worktrees/*/gitdir`, whether or not the folder still exists. Paused and unlisted repos are left out. A transcript last written before the window holds no record in it (Claude Code only appends to one) and is not opened; one that cannot be opened or read (removed after it was listed, say) is skipped; the header and the JSON count both. A logs folder that cannot be read is an error. `--repo` keeps one tracked repo, by name, common dir or main folder; a name that is not an active listed repo is an error.
- **Changes nothing.** It reads the logs, the repo list, `index.db` (read-only, beside a running daemon; an index of another format is an error until a Beacon call rebuilds it) and `state.db` (read-only). It writes no ledger rows and does not start the daemon. With no daemon running, opening the two databases leaves SQLite's side files `index.db-shm`, `index.db-wal`, `state.db-shm` and `state.db-wal` in the home if they were not there; the databases themselves, the repo list and the repos are not changed. It prints the report, then its path.
- **The report** names the logs folders in its header, or with more than 3 their count and common parent folder (the JSON keeps the full list). It goes to `<home>/reports/misses-<date>.md` (UTC date; a second run that day replaces it), with the same figures as JSON in `misses-<date>.json`; the Markdown is rendered from that JSON. Both are written to a temporary file and renamed into place, so a reader never sees one cut short. `beacon stats misses` and the Token use part of the page's Savings view read the newest.
- **Written each day by the daemon** (decision [0064](decisions/0064-failure-kinds-and-daily-report.md)). The daemon writes the day's report itself, as `beacon misses` with no option would (the last 7 days, every logs folder under `~/.claude/projects/`), 10 minutes after it starts and then once each UTC day, unless the day's full report exists (a run by hand with `--repo`, `--days` or `--logs` does not count, nor a day whose JSON was not written); it runs on a thread and a pool of 2 threads of its own, never holding the store's lock. It then deletes the reports (both files) of all but the newest 30 dates. A run by hand the same day replaces the day's report as before. See The daemon in [architecture.md](architecture.md#the-daemon).

What it counts, per repo and in total:

| Figure | Counted when |
| --- | --- |
| Searches for a name Beacon knows | A shell `grep`, `rg`, `ag` or `git grep` (a folder or `.exe` in front is fine) as the first command of the command line (after `cd`-like segments and `NAME=value`), or the built-in Grep, whose one pattern (the `-e`, `--regexp` or `--regexp=` value, else the first word that is not an option or the value of an option that takes one in that command; two patterns give none) is one plain identifier `[A-Za-z_][A-Za-z0-9_]*` of 4 or more characters, possibly in quotes or between `\b` and `\b`, and is exactly the name of a symbol `locate` could return, defined in at most 5 places (`MAX_DEFINITIONS`). A definition is counted as the pre-tool hook counts it: one per file and line among the indexed code files of the repo's synced worktrees still on disk, in their working tree's state (a file deleted or changed there counts as it is now), without the paths the profile hides from search. Only the names the logs searched for are looked up, after the logs are read. Count and the bytes the results returned; when other commands follow the search on the line or its output is piped, the result is not the search's own, so the call is counted without its bytes. These rules are the pre-tool hook's (`src/rules.rs`). Searches for a name defined in more places are left out of the counts, the totals, the summary and the top list, and given one line under the table (`N searches for names defined in more than 5 places returned X; not counted`) |
| Whole reads of large indexed files | The built-in Read with neither `offset` nor `limit`, or a command line that is `cat` of exactly one file and nothing else (options such as `-n` are fine; no other command, pipe or redirection, since the result holds the output of the whole line), of a path that is an indexed code or test file of the repo (the path made relative to the longest root above that holds it), whose result was more than 16,384 bytes |
| Repeat whole reads | The built-in Read of a whole file that returned the file's text, when an earlier whole Read of it in the same transcript (session or subagent run) returned its text too, with no edit of it and no compaction in between (decision [0034](decisions/0034-misses-report.md), 2026-11-30). A compaction (a `system` record with `subtype` `compact_boundary`) takes the files' text out of the agent's context, so a whole read after it is no repeat, as the read gate forgets its reads on `compact` (decision [0048](decisions/0048-read-gate.md)). A result is the file's text when it is not an error and starts with a line as Read numbers it (spaces, the number, a tab or `→`). So a read the read gate held back (an error whose text is the gate's reason) is no repeat, and the same read tried again, the first that returns the text, is none either; nor are images and PDFs (no text), empty files (a warning) or the note that the file is unchanged since it was read |
| `locate` answers not followed | A `mcp__beacon__locate` call whose answer holds pointer lines, where none of the next 5 calls that touch a file (Read, a shell read or search as the baseline classifies them, Edit, `mcp__beacon__read`) touches a file the answer named. The calls are counted from after the assistant message the `locate` was in: Claude Code writes each tool use of a message on a line of its own, all with the message's `message.id`, and a call made in the same message (in parallel) could not see the answer. For the `locate` calls one message makes at once (a batch) the window is the batch's size when that is more than 5; each call of a batch is still counted on its own (both added 2026-11-20, [decision 0046](decisions/0046-ranking-score.md)). A call touches a named file when its path or command line holds the file's repo-relative path as a whole path (`src/cart.ts` is in `d:/r/src/cart.ts`, not in `legacy-src/cart.tsx`), or (Beacon's `read`) a target's path (a pointer's, the part before `#`, or a path) is that file, or a target that is not a path is a name in the answer's pointer lines (a word of a signature before its parameters, such as `cartTotal` or `Cart.total`; not the path, the parameters or the hash; a qualified name `read` takes, `Cart::total`, `Cart#total` or `Cart->total`, is compared as `cart.total`, decision 0076). The share is of the answers with pointer lines |
| Use | Sessions and subagent runs with a record in the repo in the window, how many of them called a Beacon tool there, and the Beacon calls by tool |
| Searches and reads by what they were (table 6, decision [0064](decisions/0064-failure-kinds-and-daily-report.md)) | Every call the baseline counts as a search or a read (`transcript::category`: the built-in `Read`, `Grep` and `Glob`; a shell command line whose first command, after `cd`-like segments, is `cat`, `head`, `tail`, `Get-Content`, `bat`, `less` or `sed -n`, or `rg`, `grep`, `git grep`, `find`, `fd`, `ls`, `Select-String` or `Get-ChildItem`), each in one class: a search for a name Beacon knows, for a name defined in more than 5 places, or for a plain word no symbol is named (one plain identifier as in rule 1, sorted by the same definitions); another text search (a regex, a phrase, a word under 4 characters, `Select-String`); a search for files by name (`Glob`, `find`, `fd`, `ls`, `Get-ChildItem`); a read of one file by the read gate's rules (`rules::file_read`: `Read`, `cat`, `head`, `tail`, `sed -n`, `Get-Content` of one file after `cd`-like segments), of an indexed code or test file read whole (large when it returned more than 16,384 bytes or the read gate held it back, else small: a held-back read is classed by what the agent asked for, a whole read of a large file, while its bytes are the reason the gate returned) or a range of it, of a Markdown file, or of another file (config, an output or scratch file, a file outside the index); and a read of no one file (several files, a pipe, a second command, `bat`, `less`). The file of a read is found as rule 4 finds the file touched next: also in a worktree removed since, from the folder the call ran in or the file's own folder. With the count, the bytes the whole result returned. A whole read after a `cd` counts as large here and not in rule 2, so the large whole reads can be more than rule 2's |
| Hook notes | Rows of the touch log in `state.db` in the window, in the counted repos, whose action is not one the hooks wrote before wave 10 (`start`, `read`, `search`, `edit`), counted per action. Nothing when the file, the table or such rows are absent |

The report opens with a summary: the three byte figures in plain words, largest first, one line on use, and, when there were any, one line on table 6 (`N searches and reads by built-in and shell tools; table 6 says what each was, and M of them (P) read no one file.`). The figures overlap and are not to be added: a whole read of a large indexed file that repeats one earlier in the session counts under whole reads and under repeat whole reads. Then one table per figure (table 6 over all repos, with each class's share of the calls), then the 20 names searched for that returned the most bytes (with their definitions and the bytes of Beacon's own `locate` answer for each name, computed in the command from the index and the repo's main worktree, or another synced worktree still on disk; `-` when there is none, or when the answer holds no pointer line, as for a name only another worktree defines) and the 20 files read whole that returned the most bytes. A tracked repo the index holds no worktree of is named once: its sessions are counted, its searches and reads cannot be checked.

### Misses JSON

One object: `since`, `now`, `days`, `logs`, `repo_filter` (the `--repo` value or null), the rules' numbers `max_definitions`, `large_read_bytes` and `follow_window` (the page's headings use them), `files_parsed`, `files_skipped` (could not be opened or read), `files_skipped_old` (last written before the window, not opened), `lines_skipped`; `summary` (the summary lines); `repos`, one per counted repo with `name`, `repo` (common dir), `indexed` and the figures (the count of the repo's symbol names, `symbols`, was dropped on 2026-11-16: it cost a read of every symbol of every worktree); `total`, the figures over all repos (a run in two repos counts once in its runs); `top_names` (`repo`, `name`, `definitions`, `searches`, `bytes`, `locate_bytes` or null); `top_files` (`repo`, `path`, `reads`, `bytes`); `note_actions` (`action`, `count`: the hooks' `touch` rows of the tracked repos whose action the post-tool and session-start hooks do not write: `hint`, `brief`, and since decision 0048 the read gate's `gate-whole`, `gate-repeat`, `gate-then-whole` and `gate-then-ranged`). The figures are `searches`, `common_names` (the searches for names defined in more than 5 places, not counted as misses), `whole_reads`, `repeat_reads` (each `count`, `bytes`), `locate` (`calls`, `with_pointers`, `not_followed`), `runs` (`main`, `main_with_beacon`, `subagent`, `subagent_with_beacon`), `beacon_calls` (tool name without `mcp__beacon__` to calls) and `calls` (table 6, added 2026-11-30: one `count` and `bytes` per class, every class present, in this order: `name_known`, `name_common`, `name_other`, `pattern`, `files`, `whole_large`, `whole_small`, `ranged`, `doc`, `other_file`, `other`).

On the user's logs (a copy of their home on 2026-11-30, release build): over 3 days 1,594 searches and reads in 10 tracked repos, 14.2% of them read no one file; over 7 days 18,757 (469 transcripts, 7.9 s): text searches 36.9%, reads of no one file 19.0%, ranged reads of indexed code 17.3%, other files 7.0%, files by name 5.3%, whole reads of indexed code 4.6% (0.8% large), Markdown 3.8%, plain words no symbol is named 3.7%, names Beacon knows 2.2%, common names 0.1%. Rules 1 and 2 alone had classed about 620 of some 15,700 such calls in 3 days, about 4%.

Speed, measured on 2026-11-16 on the development machine (24 threads, release build, files in the OS cache) with `cargo test --release --test it misses::misses_timing -- --ignored --nocapture`: a generated repo of 3,000 files and 90,000 symbols, and 100 transcripts of 3,000 calls each (about 800 MB) in the window. With 1 synced worktree a run takes 0.04 to 0.24 s without logs and 0.9 to 1.3 s with them; with 11 synced worktrees 0.09 to 0.34 s and 1.7 to 1.8 s. Of the last: about 0.4 s parsing the logs, 0.3 s setting up the 11 worktrees' profiles and code files, 0.35 s looking up the 44,700 names the logs searched for (mostly reading the symbols into memory, which the `locate` answers then reuse) and 0.25 s for the 20 `locate` answers (about 12 ms each: the name scan and the text stage of `locate` itself). Transcripts last written before the window are not opened, so older logs add almost nothing. The index's part grows with the number of worktrees and symbols, which the earlier figure here (1.0 to 1.2 s for 2.0 GB of logs and no index) left out; the first run on the real logs (14 days, 2,852 files) took 13 s before these fixes and has not been measured since.

## Ranking score

```
beacon misses --ranking [--json] [--days 7] [--repo <name>] [--logs <claude logs folder>]...
```

How well `locate` ranked the file a session went on to touch, for the answers in the logs and for the same queries run again with the build that runs the command. Same logs, window, tracked repos and `--repo` as `beacon misses`, from the same parse. It prints the report (or with `--json` its figures) and writes nothing: no report file, no ledger or touch row; it reads `repos.toml` and `index.db` (read-only) and never starts or asks the daemon. Why this shape, and what it cannot say, is in [decision 0046](decisions/0046-ranking-score.md).

- **The file touched next** stands for the file the query was looking for: the first file the index holds (any kind, in any worktree of the repo the index holds, its folder still on disk or not) that one of the next 5 file-touching calls after the call's assistant message names, the calls and window of "`locate` answers not followed" above (a call in the same message, made in parallel, could not see the answer and is no touch). A Read or Edit names its path; a shell read or search the first argument of the command that counts that is such a file, taken from the folder its `cd` segments move to; Beacon's `read` a target's path, or for a target that is a name, the file of the logged answer's pointer line holding the name. `.` and `..` are resolved; a command line that moves to `~`, or an argument under `~`, names no file (the log does not say where home was). When the call's folder no longer exists, a path that is not such a file by the repo's roots is also tried relative to that folder and to each of its parents below the longest root that no longer exist either, the shallowest first: a worktree inside the main folder (`.claude/worktrees/<x>`) that was removed since is in neither git's records nor the index's, so its files would otherwise fall under the main folder. Folders still on disk (`.claude`, `.claude/worktrees`) are never taken as roots, so a removed worktree named like a top-level folder of the repo (`app`) is not read as `app/...`. Calls that name no such file are passed over. **A batch**, the `locate` calls one assistant message makes at once (several tool uses in one message, which Claude Code writes one per line with the same `message.id`; a subagent often fires 4 to 8 at once, then opens files), is scored as one call: its window starts after the message, its file touched next is the same for all its calls, and its rank is the best rank of that file among its answers (a failed call of the batch is left out; a `read` target that is a name is looked up in all its answers, in order). Scored one by one, every call of a batch was scored against the same file, so one file read after a batch of six unrelated queries counted as missing five or six times. This is an approximation, and the report says so: a session may open a file for another reason, or get what it needed from the pointer line.
- **Not scored:** a call that failed (`is_error`) or has no answer in the log (for a batch, every call of it), and a call with no such file in its window. **Not replayed** (scored as logged only): a call whose folder is gone (worktree gone); a call whose folder is there but whose worktree (the one whose root is the longest repo root holding the folder) is not among the index's synced worktrees still on disk (worktree not indexed: mostly subagents in their own worktree, whose Beacon calls the session's folder answered); a call whose replay failed. Repos with no `locate` call in the window are left out of the text's tables (not of the JSON).
- **Rank** counts files, each once, in the order the answer names them. Per repo and in total: calls (a batch counts once), rank 1, top 3, top 5, anywhere, missing, and the mean reciprocal rank (MRR, 0 for a missing file), for three sets of answers: logged, every scored call; logged, the calls replayed; and the replay. Compare the last two to see what a ranking change did.
- **The replay** runs the logged `query`, `kind`, `module` and `budget` through the library's `locate` on the index opened read-only, against the worktree the call ran in, in its last synced state (no refresh), a batch's calls (and their reasons, below) inside one read transaction so a sync the daemon commits meanwhile cannot mix two index states into one answer or one batch. The calls run in parallel, sorted by worktree and cut into one chunk per thread, each with its own read-only connection (about 20 MB of memory each on the user's index). Every answered call of a batch is replayed; the batch's replayed rank is the best of them, and the batch counts as replay failed when one of them fails.
- **Batches line:** under the opening paragraph the text says how many `locate` calls were in batches of two or more, and how many such batches. The "locate calls" column of the skipped table counts every call; the other columns, the rank tables and the repeats count a batch once.
- **Repeats:** a `locate` (or a batch) whose next tool call was a `locate` in a later assistant message; the calls of one batch are not repeats of each other. Of those replayed, how many answers held the file touched next in the top 5, logged and replayed.
- **Why the file touched next was not first** (added 2026-11-30, [decision 0056](decisions/0056-ranking-diagnostics.md)). For each replayed call or batch whose replay did not rank that file first (a miss), the command asks this build's stages, on the same read-only index and in the read transaction of the batch's replays, where the file stood, and gives one reason. A batch takes the closest reason among its calls, in the order below. Logged answers get no reason: they came from older builds.
  - *Below others*: in the replayed answer, not first. *Cut by the budget*: ranked (its place among all the files `locate` ranks is `full_rank`), but after the budget's cut. Both are ordering: a ranking change that puts better files first moves them.
  - *Text stage cap*: not ranked; its text holds every term of 3 or more characters, but no symbol name or its path holds a term, and the text stage kept other files: it keeps the 30 holding every term with the most lines holding them all, and when more than 500 hold every term it reads only the 500 with the fewest lines (the JSON's `text_read` says whether this one was among them, `text_candidates` how many the full-text table offered).
  - *Some terms only*: not ranked; it holds some of the terms, in its text only. Today's text stage needs every term in one file; per-term candidates (A8) would reach these.
  - *No term*: it holds none of the terms: the query's words are not the file's.
  - *Other kind*: a test or docs file where code answered (or the asked kind is another). *Hidden*: hidden by the profile, not indexed (too large, say), or outside the `module` asked. *Not in view*: the worktree replayed does not hold it (added or deleted since its last sync, or only another worktree has it).
  - *Stem would match* counts, beside the reason, the misses whose file lacks a term of 5 or more letters ending in `s`, `es`, `ed` or `ing` but holds it without that ending (`parsing` and `parse`): what A8's simple stems could add.
  - **What ranked above it:** for a code or test file below others or cut by the budget, the part on which the answer's first file ranked before it, in the order `locate` compares hits: an exact name (stage 1), more of the query's terms covered, not test code, a higher score, else a tie (exported, code before tests, the shorter path). The JSON counts every file above it this way. Docs answers are not split.
  - **By number of words and by kind:** the replays by the number of words in the query (words of 2 or more characters, without the question and stop words `locate` drops; a qualified name such as `Cart::total` counts as one word, though `locate` searches its parts; 0-1, 2, 3, 4-5, 6+) and by the kind asked (`none` when no kind was given), with rank 1, MRR and the reasons. A batch counts with the call that stands for it: the first that ranked the file first, else the one with the closest reason.
  - The reasons roughly double the replays' time on misses: each one ranks the query again without the cut (with no kind asked, code, then tests and docs when code finds nothing, as `locate` falls through) and reads the file's text. `replay_ms` covers both.

On 2026-11-20 on the user's logs (3 days, 399 transcripts, 1,232 `locate` calls, 710 replayed; release build, 24 threads) the command took 20 to 23 s, of which the replays about 17 s (82 s one after another on 2026-11-19: median 62 ms per replay, but a tail of multi-word queries in large repos at 1 to 4 s). The scores: logged over every scored call (1,095) MRR 0.505, rank 1 41.6%, top 5 62.6%; over the 710 calls replayed MRR 0.493 logged and 0.488 replayed. 247 calls ran in worktrees since removed and 138 in worktrees the index never synced; 58 had no file touched after.

Batches and the window after the message (2026-11-20) change what is scored, so figures from before them (the paragraph above, and any earlier run) are not comparable with later runs: compare a ranking change only between two runs of builds that both have the batch rule. Measured on 2026-11-20 on the user's logs of the last day (`--days 1`), the dev build and the build with both rules run one after the other on the same logs: 255 `locate` calls, 51 of them in 23 batches. Before, 227 calls scored, logged MRR 0.493, 76 missing (33.5%), rank 1 92; over the 189 replayed MRR 0.497 logged and 0.486 replayed; 40 repeats. After, 200 scored (a batch once), logged MRR 0.558, 52 missing (26.0%), rank 1 92; over the 164 replayed MRR 0.569 logged and 0.556 replayed; 12 repeats. The window after the message alone (the batch rule's first build against the final one, same logs) moved little: logged MRR 0.556 to 0.558, 53 to 52 missing, the same 20 calls with no file touched after.

### Ranking score JSON

One object: `since`, `now`, `days`, `logs`, `repo_filter`, `follow_window`, `files_parsed`, `files_skipped`, `files_skipped_old`, `lines_skipped` (as in the misses JSON); `replays` (calls replayed) and `replay_ms`; `repos`, one per counted repo with `name`, `repo` (common dir) and the figures; `total`, the figures over all repos. The figures are `calls` (every `locate` call), `batches` and `batched_calls` (the batches of two or more calls, and the calls in them; added 2026-11-20), `skipped` (`no_answer`, `no_follow_up`, `worktree_gone`, `not_indexed`, `replay_failed`: each counts a batch once since 2026-11-20, so `calls` - `batched_calls` + `batches` = `no_answer` + `no_follow_up` + `logged.calls`), `logged`, `logged_replayed` and `replay` (each `calls` (a batch counts once), `rank1`, `top3`, `top5`, `anywhere`, `missing`, `mrr`: rounded to 3 places, null with no calls), `repeats` (`calls`, `replayed`, `logged_top5`, `replay_top5`; a batch counts once), and `reasons` (decision 0056: `misses`, the replays not ranking the file first; one count per reason, `below`, `budget`, `text_cap`, `some_terms`, `no_terms`, `other_kind`, `hidden`, `not_in_view`; `unknown`, misses no reason could be worked out for because the worktree could not be read, or the file's text could not be read where the reason depends on it (an overlay file changed since the last sync: below others, cut by the budget, other kind, hidden and not in view are still given without it); `stem`; `text_unread`, the text stage cap misses beyond the 500 files read; `first_by`, for ranked code and test files the part the first file won on: `name`, `terms`, `test`, `score`, `tie`). Beside `total`: `by_words` (one per bucket `0-1`, `2`, `3`, `4-5`, `6+`, each `words`, `replay` as above and `reasons`) and `by_kind` (one per kind asked, `code`, `tests`, `docs` or `none`, each `kind`, `replay`, `reasons`); and `diagnoses`, one per miss: `repo`, the call's `query`, `kind`, `module` and `budget` as logged (for a batch, the call with the closest reason), `words`, `file` (the file touched next), `rank` (the replay's, null when missing), `reason` (null when unknown), `full_rank` (its place before the budget's cut, null when not ranked), `above` (for a ranked code or test file below others: how many files above it won on each part, and `first`, the part the first one won on; else null), `missing_terms` (the terms neither its path nor its text holds; null when the view lacks the file or its text could not be read), `stem`, `text_candidates` and `text_read` (for the text stage cap, else null).

## Benchmark

```
beacon bench --suite <dir> [--task <id>]... [--arm off|on|both] [--runs <n>] [--keep]
```

A suite is a folder:

```
bench.toml          settings
tasks/<id>.toml     one task each; the id is the file name
results/<stamp>/    written by the harness: runs.jsonl, report.md, and per run a result, patch and check output
work/               throwaway worktrees, created and removed by the harness
```

### One run

1. A worktree is made from the suite's repo at the parent of the task's commit.
2. The `setup` commands run in it.
3. The agent (`claude -p --output-format json` plus the suite's `args`, and `on_args` for the "on" arm) gets the request on stdin. A wall-clock limit applies.
4. Figures are read from the run's transcript with the same code the baseline uses.
5. The agent's patch is saved.
6. The task's test files are taken from the real commit and the `check` command runs. Exit status 0 is a pass.
7. The worktree is removed. On Windows git cannot delete deep `node_modules` paths, so the harness deletes what git leaves behind.

A failed run never stops the others. Medians in the report count runs where the agent ran and left a transcript.

Setup commands, the agent and the check each run under `timeout_minutes`. At the limit the whole process tree is killed (on Unix the command runs in its own process group and the group gets `SIGKILL`; on Windows it runs in a job object of its own, joined before it runs, and the job is ended at once, all its processes together: `taskkill /T /F` only when the system refused the job); a setup command that times out fails the run as `setup_failed`, a check that times out is not a pass. Once a command has exited, its output pipes are read for 5 more seconds and what arrived by then is kept: a process the command left running can hold them open. Shell lines (`setup`, `check`) run through `sh -c <line>`, or `cmd /S /C "<line>"` on Windows, so a line may start with a quoted program path.

### Settings (`bench.toml`)

| Key | Meaning |
| --- | --- |
| `repo` | Git repo to make worktrees from; relative to the suite folder or absolute |
| `agent` | Program to run; default `claude` |
| `path_prepend` | Folders put in front of `PATH` for setup, agent and check |
| `setup` | Shell commands run in the worktree before the agent |
| `args` | Extra agent arguments for both arms |
| `on_args` | Extra agent arguments for the "on" arm only; required for `--arm on` or `both` |
| `request_suffix` | Text appended to every request |
| `check_dir`, `check` | Where and how the check runs; `{files}` is the task's test files relative to `check_dir`, each in double quotes |
| `timeout_minutes` | Wall-clock cap per setup command, agent run and check; default 30 |
| `claude_projects` | Override of `~/.claude/projects`, for tests |

A task file has `commit` (the real commit), `request` (what the agent is asked) and `test_files` (paths taken from that commit). Unknown keys are rejected.

## The monorepo suite

It lives at `~/.beacon/bench/monorepo/`, outside this repo, because it holds monorepo content.

- **Private copy:** `repo.git` is a bare repo fetched from monorepo's `origin/main`. The real monorepo checkout is never touched ([decision 0003](decisions/0003-other-repos-are-read-only.md)). To refresh it: `git -C ~/.beacon/bench/monorepo/repo.git fetch <monorepo path> refs/remotes/origin/main:refs/heads/main`.
- **Node:** monorepo's tools need Node 22. Version 22.23.5 is installed through nvm beside the others and is reached through `path_prepend`; it is not the active version.
- **Setup:** `pnpm install`, then a build of the shared packages the web app imports, because some (for example `@aicore/planning`) are only built on demand.
- **Check:** `pnpm exec vitest run <files>` in `apps/web`.
- **Isolation:** Opus, `--permission-mode dontAsk` with Read, Grep, Glob, Edit, Write and Bash allowed; `ssh`, `git push` and `git fetch` denied; no MCP servers; only user-level settings loaded, so monorepo's session-start hook does not fire; a $5 budget cap and 30 minutes per run.

### Tasks

Ten web tasks, each a real commit whose tests fail on the parent and pass on the commit (validated 2026-11-14): 05, 06, 07, 08, 12, 15, 16, 18, 19, 20. Ten API tasks were also shortlisted (01 to 04, 09 to 11, 13, 14, 17) but need monorepo's test database, which this machine does not have.

### Writing a task

1. Pick a commit with one clear behaviour change and tests that assert it.
2. Write a request of two to four sentences. Name any identifier or exact string the tests depend on that a correct solution could not guess.
3. Validate it on the private copy: with the commit's test files on the parent, the check must fail; with the whole commit applied, it must pass. Use a fresh worktree per task.

### Cost

One run of each of the ten web tasks with the tool off (2026-11-14): all ten passed, for $7.16 in total.

| Task | Turns | Input tokens | Cost |
| --- | --- | --- | --- |
| 05 | 16 | 623,746 | $0.57 |
| 06 | 10 | 331,358 | $0.35 |
| 07 | 14 | 650,826 | $0.66 |
| 08 | 14 | 613,009 | $0.61 |
| 12 | 6 | 157,928 | $0.17 |
| 15 | 17 | 856,558 | $0.72 |
| 16 | 26 | 1,778,880 | $1.28 |
| 18 | 16 | 596,097 | $0.54 |
| 19 | 22 | 1,282,710 | $0.90 |
| 20 | 26 | 1,971,755 | $1.36 |

Each run made 2 to 13 file reads and 2 to 15 searches, and took 1 to 10 minutes of agent time. These tasks are small next to real builder runs on monorepo (median 81 turns), so there is limited room for a saving to show on them.

A full comparison is tasks × runs × 2 arms: 60 runs for three runs per arm, about $45 at this rate. None is planned: the user decided on 2026-11-14 to build without on/off comparisons ([decision 0009](decisions/0009-no-comparisons-build-to-the-end.md)). The suite stays in place for whenever one is wanted.

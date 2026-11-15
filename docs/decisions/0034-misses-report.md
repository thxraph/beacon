# 0034: The misses report counts, from the session logs, what went around Beacon by fixed rules

- **Date:** 2026-11-15
- **Status:** accepted

## Context

There is no on/off comparison ([decision 0009](0009-no-comparisons-build-to-the-end.md)), so nothing says whether Beacon is used where it would help. The baseline showed that searches and whole-file reads are where tool output goes (shell `sed`, `grep` and `cat` returned about 60 MB against 32 MB from Read). Wave 10.2 adds `beacon misses`: a report of what sessions in tracked repos did instead of asking Beacon, from data that already exists. Two sources were possible: Claude Code's session logs, which `beacon baseline` already parses, and the hooks' touch log in `state.db`, which records paths and sizes only.

## Decision

- **Read the session logs, not the hooks' log.** The logs hold the call's input (the search pattern, `offset` and `limit`, the command line) and the result's size, for every session since the logs began, whether or not the hooks were installed; the touch log holds neither the pattern nor whether a read took the whole file, and only exists where the hooks run. The logs are streamed line by line with the baseline's discovery and parsing helpers (`find_transcripts`, `first_stage`, `record_call` for repeat reads). The touch log is read only for the hooks' note actions, which exist nowhere else.
- **Sessions in tracked repos only.** A record counts when its `cwd` is under a listed, active repo's main folder, a worktree root the index synced, or a linked worktree git records, also when that folder is gone: worktrees are routinely deleted after a task, and their sessions are the ones that most need counting. Paused and unlisted repos are left out because their owner chose not to use Beacon there.
- **Searches for a name Beacon knows.** Only a pattern that is one plain identifier of 4 or more characters and exactly a symbol name in the index. For that, `locate` answers with the definition in a few dozen bytes. A regex, a phrase or a short word may mean something else (text, a partial name, many names), so it is not counted. The top names show Beacon's own answer size beside the bytes the searches returned, computed in the command by the library's `locate` on the index opened read-only ([decision 0030](0030-stats-read-state-on-the-side.md)'s reasoning: never wait for or block the daemon), so the report costs no ledger rows.
- **Common words are not misses (added 2026-11-15, after the first run on the real logs).** A search counts only when the name has at most 5 definitions in the repo's index (`MAX_DEFINITIONS`; a definition is a distinct file and parent over the repo's views; the pre-tool hook uses the same number). On the real logs the top names were `note`, `spec`, `help`, `release`, each defined in many places: there a grep was a text search, and Beacon's answer filled its whole budget, so calling them misses overstated the report. Such searches are left out of every count and listed in one line (`common_names` in the JSON).
- **Whole reads of large indexed files.** A Read without `offset` and `limit`, or `cat` of one file, of an indexed code or test file that returned more than 16 KB. Below that, a whole read costs about as much as a pointer and a ranged read; docs and config files are not what `read` serves by symbol.
- **Repeat reads** reuse the baseline's notion (same file, same range, no edit between), with the whole file as the range.
- **Not followed.** A `locate` answer with pointer lines where none of the next 5 file-touching calls touches a file it named. Five calls is enough for an agent to open what it was pointed to, and few enough that a later read of the same file is probably for another reason.
- **The rules are small named functions** (`shell_search_pattern`, `plain_identifier`, `searched_name`, `whole_read_target`) because the pre-tool hook of wave 10.3 applies the same sentences and was built at the same time; the two can be merged later.

## Consequences

- **What the figures cannot say.** A search for a name can be the right tool: `grep -rn cartTotal` lists every use, which `locate` does not, and `impact` may not have been the better call. A whole read can be needed (an edit of most of the file). "Not followed" is a rule of thumb: an agent may have learned enough from the pointer line itself, or followed it after five other calls. The bytes are what those calls returned, not what Beacon would have saved; no saving is claimed.
- A worktree folder outside the repo that Beacon never synced and git has pruned is not recognised; its sessions are missed.
- A path in a shell command is matched as written, after joining a relative one to the record's `cwd` (and reading Git Bash's `/d/x` as `d:/x` when the `cwd` has a drive letter); a path built by the shell (variables, globs) is not resolved.
- An index of another format, or no index at all, gives no symbols and no indexed files, so rules 1 and 2 count nothing for that repo; the report names such a repo.
- The report names repos, symbols and paths of the user's repos; it lives under `<home>/reports/` and never in this repo. Test fixtures are synthetic.

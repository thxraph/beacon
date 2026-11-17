# 0016: Hooks hand over the handoff only at session start, log paths and sizes only, write the state file directly, and never fail a session

- **Date:** 2026-11-14
- **Status:** accepted

## Context

Wave 4.3a builds the two commands Claude Code hooks will run (a later `beacon init` installs them): one hands the branch's saved handoff (decision 0015) to a new session, the other logs which files a session read, searched and edited, so the ledger can show how much work still goes around Beacon. A `PostToolUse` hook runs after every tool call, so its cost is paid many times per session, and anything a hook prints or how it exits can change what the session does.

Checked against the Claude Code hooks reference on 2026-11-14: a `SessionStart` hook returns `{"hookSpecificOutput": {"hookEventName": "SessionStart", "additionalContext": ...}}`, added before the first prompt; each hook string is capped at 10,000 characters (longer ones become a file with a 2,000-character preview); exit 2 blocks, other non-zero codes are non-blocking errors; a command hook can be marked `"async": true` to run in the background with the same input. The `PostToolUse` input has `tool_name`, `tool_input` and `tool_response`; the `Read` response's shape is not documented.

## Decision

- **The handoff is handed over only at session start**, as `additionalContext` of `SessionStart`. Nothing is injected mid-session: text added later lands after the cached prefix and changes what the agent's prompt cache can reuse, and a handoff is only useful at the start anyway. The block is cut to the default budget of 800 tokens (3,200 bytes), far under the 10,000-character cap.
- **The log holds paths and sizes only**: a `touch` table in `state.db` (step 3) with session, repo, worktree, tool name, action, repo-relative path and byte count. No file content, command text, search pattern or other input field is stored. Shell commands are classified by their leading command with the transcript rules, and only reads and searches are kept.
- **Rows are written by opening `state.db` directly**, not through the daemon. Asking the daemon would start one on the first tool call of any session in any repo, add a socket round trip, and still need a fallback when it is busy starting; SQLite in WAL mode with a busy timeout already allows several writers. Each step of the file's version now runs in an immediate transaction that rereads the version first, because parallel hooks can open a new file at once. The hook's own writes use `synchronous=NORMAL`: losing the last rows on a power failure is acceptable for a log. Finding the worktree reads only the repository's own git config, since loading the system and installation config costs about 40 ms on Windows. A release build records a row in a median 30 ms on Windows (20 runs); an ignored tool exits in 15 ms, before any git lookup.
- **Hooks never fail a session.** Both commands exit 0 whatever happens, print nothing on stderr, and print on stdout only the documented `SessionStart` JSON. Bad input, a folder outside git, a missing or locked file all mean "nothing to do".

## Consequences

- Sessions that never call a Beacon tool are still counted (`start` rows), so `beacon ledger` can show the share of sessions that used Beacon, and the reads and searches that went around it, without reading transcripts.
- `beacon init` should install `post-tool` with `"async": true` (it returns nothing the session needs), and `session-start` synchronously with a matcher that leaves out `resume` and `fork`, whose context already holds the handoff; the command itself hands it over for every source it is given.
- The `Read` size relies on `tool_response.file.content`, which the reference does not describe; if Claude Code changes it, `bytes` becomes NULL for built-in reads and nothing else breaks.
- A shell read or search is kept even when no argument names a file in the worktree (the path is NULL), so `cat` of a file outside the repo shows as a read with no path. Built-in tools pointing outside the worktree are not recorded at all.
- Shell paths are matched against `cwd`; a command that changes folder first (`cd sub && cat x`) gets a NULL path unless the name also resolves from `cwd`.

## Changes

- 2026-11-15: a third hook, `beacon hook pre-tool` (decision [0033](0033-pre-tool-hook-hints-and-briefs.md)), relaxes "nothing is injected mid-session" for short notes beside searches and whole reads (at most 600 bytes, one per name or path and five in all per session and agent) and for a brief appended to a subagent's prompt. It asks a daemon only when one is already running, gives up after 150 ms, and the daemon writes its `touch` rows (`hint`, `brief`). The other rules here hold for it.
- 2026-11-17, fourth audit (M1, M3, M5; decision 0010): when `cwd` is in no worktree, `post-tool` records the worktree of the path the tool named, so "Built-in tools pointing outside the worktree are not recorded" now holds only for a `cwd` inside one. `touch` stores the input's `agent_id` (state step 7). `session-start` records the session's start with Claude Code's process id (`CLAUDE_PID`) in `session_start`, in a folder in no repo too, so the follow can continue across `/clear`; still no path, content or input field beyond the source.
- 2026-11-17, fourth audit, second look (F2): the follow from a folder in no repo missed the shell's most common forms. A shell command's arguments are now split as a shell does (quotes taken off, so a quoted path with spaces is one argument) and taken from the folder its leading `cd`, `pushd` or `Set-Location` segments moved to; in a folder in no repo that folder names the repo first. A path may be `~` or `~/...` (the user's home folder) and, on Windows, Git Bash's `/c/...` (`rules::absolute`, shared with the pre-tool hook). The consequence above, "a command that changes folder first (`cd sub && cat x`) gets a NULL path unless the name also resolves from `cwd`", no longer holds: the path is taken from `sub`. A Grep or Glob without a path still writes no row from a folder in no repo, since it names no repo. Still no command text is stored.

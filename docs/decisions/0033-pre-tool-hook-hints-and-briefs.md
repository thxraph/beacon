# 0033: A pre-tool hook adds short capped notes beside searches and whole reads, and a brief to subagent prompts, asking only a daemon already running

- **Date:** 2026-11-15
- **Status:** accepted

## Context

Beacon's routing rule only asks the agent to use its tools. On the user's own sessions, `sed`, `grep` and `cat` through the shell returned about 60 MB of output against 32 MB from the Read tool, and 426 of 432 runs were subagents that each start knowing nothing of the repo. Wave 10 (3 and 4) adds a third hook that meets the agent where it already is: beside a search for a name Beacon knows, beside a whole read of a large file Beacon has indexed, and in the prompt of a subagent the main agent launches.

Decision 0016 says a hook never fails or delays a session and that nothing is injected mid-session, because text added after the start lands after the cached prefix and stays in the context, re-read on every later turn. A `PreToolUse` hook runs synchronously before every matching tool call, so its cost is paid many times per session.

Checked against the Claude Code hooks reference (code.claude.com/docs/en/hooks) on 2026-11-15:

- A `PreToolUse` hook receives `session_id`, `transcript_path`, `cwd`, `hook_event_name`, `tool_name`, `tool_input`, `tool_use_id`, and inside a subagent `agent_id` and `agent_type`. Hooks from settings files also run inside subagents.
- The `Agent` tool (older versions: `Task`) takes `prompt`, `description`, `subagent_type` and an optional `model`.
- Output: `{"hookSpecificOutput": {"hookEventName": "PreToolUse", "permissionDecision", "permissionDecisionReason", "updatedInput", "additionalContext"}}`. `additionalContext` is a "String added to Claude's context alongside the tool result". `updatedInput` "Replaces the entire input object, so include unchanged fields alongside modified ones. Claude Code evaluates permission rules ... against the input your hook returns, not the input Claude sent. Combine with `"allow"` to auto-approve, or `"ask"` to show the modified input to the user. ... With no `permissionDecision`, auto mode can deny the changed call."
- `permissionDecision`: "`"allow"` skips the permission prompt, except for actions no mode auto-approves and reads from network paths ... `"deny"` prevents the tool call. `"ask"` prompts the user to confirm. ... Deny and ask rules are still evaluated regardless of what the hook returns." Several hooks' decisions combine as `deny` > `defer` > `ask` > `allow`. `permissionDecisionReason` for `"allow"` is "written to the debug log only".
- A timed-out `PreToolUse` command hook does not block the call. A command hook's default timeout is 600 seconds; `timeout` (seconds) sets it. Matchers of letters, digits, `_`, `-`, spaces, `,` and `|` are exact lists. `additionalContext` and stdout are capped at 10,000 characters.

## Decision

- **One command, `beacon hook pre-tool`,** installed as one `PreToolUse` hook with matcher `Bash|Grep|Read|Agent|Task` and `"timeout": 5`.
- **It never fails or delays a session.** It exits 0 whatever happens, prints nothing on stderr, prints nothing or one JSON object. A call that is not a candidate returns before any connection (a JSON parse and string checks; a whole read also stats the file). A candidate asks the home's daemon only if one is running (`Client::connect_existing`, never starting or replacing one) and gives up silently after 150 ms. No daemon means nothing to do. It does nothing in a repo that is paused, ignored, or unlisted under "listed only" (the daemon's own refusal check).
- **Notes beside searches and whole reads** (`additionalContext`; the call is not changed and no permission decision is returned):
  - A search: the leading command (by the transcript rules) is `grep`, `rg`, `git grep` or `ag`, or the built-in `Grep`, and its pattern is one plain identifier of at least 4 characters (quoted, between `\b`, or with `-w` is fine; any other regex character means no note). If it is the exact name of a symbol in the worktree's code, the note names it and gives up to 3 pointer lines in `locate`'s own order, and the count of the rest.
  - A whole read: `cat <one file>` with no pipe or redirection, or the built-in `Read` without `offset` and `limit`, of an indexed code or test file of the view larger than 16 KB. The note gives the line count and up to 8 top-level symbols with their line ranges, and says `read <path>#<symbol>` returns one of them (the brief asked for `<path>:<symbol>`; `read` takes `path#symbol`, so the note says what works).
- **Hard caps, because every note stays in the context and is re-read on every later turn:** a note is at most 600 bytes; at most one note per name or path per session; at most 5 notes per session and agent (a subagent, told apart by `agent_id`, has its own count). The counts live in the daemon's memory (like session dedup, decision 0020) and are lost on a restart.
- **A brief for subagents.** For `Agent` or `Task`, the hook appends to `prompt` a block starting with the fixed line `[Beacon context]`, at most 1,600 bytes: one pointer line per symbol the prompt names (backticked names first, then camelCase, snake_case and `Class.method` words of at least 4 characters; at most 12 looked up, at most 8 lines; a name defined in several places gives the best and a count), each named file of the view with its module and line count, the module most of them belong to with `pack <module>` and the profile's test command, and one closing line naming `locate`, `read` and `impact`. Nothing the prompt names is known, or the prompt already holds the marker: nothing. `beacon brief <text...>` prints the same block (one shared function).
- **The permission choice for the brief is `"allow"`.** The page says deny and ask rules are still evaluated whatever the hook returns, so `"allow"` leaves the user's own rules in force; with no decision, auto mode can deny the changed call; `"ask"` would prompt on every subagent launch. What `"allow"` does change: it skips a permission prompt the `Agent` call would otherwise show. Whether launching a subagent ever prompts by default is not settled by the hooks page; in plan mode the page points to a separate rule not checked here.
- **The hook answers from the index as it is**: no refresh before a note or a brief, since a refresh can take longer than the hook waits. `beacon brief` refreshes as the other commands do.
- **Logged in the `touch` table by the daemon**, as its own action: `hint` (tool name, the repo-relative path for a read note, NULL for a search note, the note's byte count) and `brief` (its byte count). Never the search pattern or the prompt (decision 0016). The daemon writes the row because it already holds `state.db` open, so the hook process opens no database.
- **Decision 0016's "nothing is injected mid-session" is relaxed** for these short notes under the caps above, and for briefs, which go into a new subagent's first prompt rather than into a running context.

## Consequences

- The hook costs a process start on every `Bash`, `Grep`, `Read`, `Agent` and `Task` call, and about one local round trip on a candidate.
- A note the daemon computes after the hook gave up is still counted and logged, but never delivered; with the 150 ms limit this should be rare.
- The once-per-name cap is per session, so a subagent searching a name its parent was already told about gets no note (its parent's context holds it, its own does not). The brief usually covers that case.
- The routing rule still says "To find an exact identifier you already know, grep for it directly"; the search note does not contradict it, it answers the grep in place with pointers.
- None of this has run inside a real Claude Code session: the input shape, the `updatedInput` behaviour and the permission effect are as the reference describes them, exercised only with synthetic inputs.

# 0044: A call of Beacon's tools is answered for the caller's worktree, paired through the pre-tool hook

- **Date:** 2026-11-19
- **Status:** accepted

## Context

Claude Code starts one MCP process per session, in the session's start folder, and every Beacon call was answered for that folder's worktree (or the followed repo, decision 0010). Two kinds of caller share that process but work elsewhere: subagents with worktree isolation (`<repo>/.claude/worktrees/agent-<id>`) and sessions that enter a worktree mid-session (EnterWorktree, `.claude/worktrees/<name>`). They got the main checkout's answers: `read` of a file new in their worktree failed with `<path> is not a file in this worktree` (26 failed calls in the user's last 36 hours, the most common Beacon failure since the last install), and pointers to files changed in their worktree carried the main checkout's line numbers without an error. Decision 0010 recorded this as a known limit on 2026-11-14.

What each side knows:

- The MCP process knows its session id (`CLAUDE_CODE_SESSION_ID`, the id the session started with, kept across `/clear`) and the tool's arguments. Claude Code documents nothing about the caller in `tools/call` (no agent id, no folder, no tool-use id in `_meta`, checked 2026-11-19), and does not set `CLAUDE_PID` for MCP servers.
- The `PreToolUse` hook input carries `session_id` (the current id: subagents share the parent's; after `/clear` it is the new one), `cwd` (the caller's current folder: the worktree root after entering a worktree, per the hooks reference), `agent_id` inside a subagent, `tool_name` (`mcp__beacon__<tool>` for Beacon's tools) and `tool_input` (the arguments). Claude Code runs the hook to the end before the call.

## Decision

- **The matcher covers Beacon's tools.** `PRE_MATCHER` is `^(Bash|PowerShell|Grep|Read|Agent|Task|mcp__beacon__.*)$`. A matcher with `.*` is a JavaScript regular expression tested unanchored, so the list is anchored: unanchored, `Task` would also match `TaskCreate` and `Read` `ReadMcpResourceTool`.
- **The hook tells the daemon.** For `mcp__beacon__<tool>` the pre-tool hook sends `caller {session, agent, tool, input, cwd}` to a daemon already running (never starting one), within its usual 150 ms, and prints nothing. The daemon keeps the record only when `cwd` is in a worktree of a served repo, with that worktree's root.
- **Records live in the daemon's memory** (`caller::Callers`): at most 256, each for 60 seconds. A new record replaces an unused one of the same session, agent, tool and input (a call that never reached the MCP process; an agent's calls of one tool with one input do not overlap).
- **The MCP process sends the arguments** as `call` with each forwarded request, when Claude Code gave it the session id (a random id can match nothing).
- **Pairing.** The daemon takes the oldest unexpired record with the request's session, tool and equal input JSON, removes it, and answers for its worktree: the request's `cwd` becomes that root, so discovery, the refusal check, notes' branch, session dedup and the ledger row's `repo` and `worktree` all follow. With none, it tries the sessions a `/clear` started after the MCP process's in the same Claude Code process (`hook::cleared_after`, the `session_start` rows of decision 0010), newest first, only when some record of that tool and input exists. Otherwise the call is answered as before. The oldest, not the newest: when two subagents make the same call at once, their hooks run in the order their calls are then forwarded.
- **Absolute paths as a fallback.** When every absolute path among `read`'s targets (or `impact`'s target) lies in one other worktree of the caller's repo, the call is answered from that worktree, with the first line `repo root: <root>` (as for the follow, decision 0010 M4). `impact`'s absolute target is made relative to the worktree it lies in. This works without the new matcher.
- **Old installs.** `beacon init` rewrites the `PreToolUse` group with the new matcher, after showing the change and asking, as it does for any group that differs from what it writes. `beacon doctor` reports the older matcher as a PROBLEM that says it leaves out Beacon's own tools, with `run beacon init to set it`.
- No `state.db` or index format change.

## Consequences

- An isolated subagent's `read` of a file new in its worktree works, and its pointers carry its worktree's line numbers, once the user ran `beacon init` (the matcher) and the daemon was running when the hook ran. The first call of a session, which starts the daemon, is answered for the session's folder.
- Each Beacon call now also runs the pre-tool hook: one process start and one round trip to the daemon before the call (a few milliseconds to tens of milliseconds on Windows; capped at 150 ms).
- Two agents making the same call with the same input at once are paired in hook order; if Claude Code forwarded them in the other order, they would swap. A call whose hook ran but which never reached the MCP process leaves a record for a minute, which an identical call of another agent of the session could take.
- Equal input JSON assumes Claude Code passes `tool_input` to the MCP server unchanged as `arguments`. If it ever changes them, nothing pairs and the old behaviour returns; nothing breaks.
- A main agent whose folder moved (a `cd` in the shell tool that Claude Code keeps) into another served repo is now answered for that repo, since the hook's `cwd` is where it works.
- Session dedup stays per session id (decision 0020): a subagent that reads a file its parent already read gets `already served` and must pass `again`. The record knows the agent, so dedup per agent would be the next step; not done here.
- Plugin-bundled servers are named `mcp__plugin_<plugin>_<server>__<tool>`; Beacon is installed as the user server `beacon`, which the matcher names.

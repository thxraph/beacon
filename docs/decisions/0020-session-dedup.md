# 0020: A session is not sent the same unchanged source twice by `read`; the daemon remembers it in memory, and forgets on clear and compact

- **Date:** 2026-11-14
- **Status:** accepted

## Context

An agent often reads the same symbol again within a session, and every repeat puts the same text into its context. The daemon sees every `read` with the session id of the MCP process that sent it, and knows the blob hash of the file it served, so it can tell when a session asks for lines it already got from the same content. When Claude Code clears or compacts a session the model loses that text; the `SessionStart` hook then runs with `source` `clear` or `compact` (decision 0016).

Checked against the Claude Code environment variables reference on 2026-11-14: `CLAUDE_CODE_SESSION_ID` is set for hooks, the shell tools and stdio MCP servers; for hooks and the shell tools it "matches the `session_id` field in the hook JSON input and is updated on `/clear`", while "an MCP server subprocess retains the ID it was spawned with". Nothing says compaction changes it.

## Decision

- **Only `read` is deduplicated.** It is the tool that returns source; `locate` answers are short pointers that change with the index, and the other tools return state the agent asks for on purpose.
- **Kept in the daemon's memory, not in a table.** Per session, per blob hash, the merged line ranges sent. The data is only useful while the session's context lives, a daemon restart costs one extra send per range, and nothing new is written to disk. Sessions idle for 24 hours are dropped when another is recorded, which bounds the memory without a timer.
- **Only printed lines count.** A range cut by the budget records only the lines actually sent, so a repeat of a cut read is served again. The check runs after the pointer or symbol is resolved against the current file, so another hash (an edit, a moved symbol) is always served. Partial overlaps are served in full rather than stitched.
- **`again: true` always sends the source,** and the marker line says so, so an agent that lost the text can always get it back. The command line (`cli`) is never deduplicated.
- **`forget` on clear and compact.** The daemon method `forget` drops a session; `beacon hook session-start` calls it for `source` `clear` or `compact`, only when a daemon is running, ignoring every failure.

## Consequences

- A repeated read costs one line instead of the source; the ledger row shows the smaller served size, with no new column.
- After `/clear` the hook gets a new session id while the MCP process keeps sending the old one, so the two cannot be matched. On `clear` the daemon therefore forgets every session that last read from the hook's worktree. Other sessions in that worktree are sent a source once more.
- A restarted daemon serves everything again once.
- 2026-11-14: `compact` now forgets every session of the worktree too, as `clear` does. After a `/clear` the hook's id is new and stays so through a later compaction, while the MCP process keeps the old id; forgetting by session id alone forgot nothing, and `read` then answered "already served" for text the compaction removed.
- 2026-11-14: the hook's `forget` gives up after half a second (connect and answer together). A hook runs synchronously; with a request in flight and a shutdown sent, the hook had waited 41 seconds on Windows. A forget lost this way costs one extra send per range, as a restart does.
- 2026-11-14, known limit: dedup is keyed by session id alone. Subagents share the parent's MCP process and so its id, so a subagent's first `read` of a range the parent already read gets the "already served" marker although the subagent never saw the text. It costs one extra call per range (`again: true`).
- 2026-11-17, known limit observed in practice: a main agent got "already served" for a range only its subagent had read (the two share a session id). No change asked.
- 2026-11-17, fourth audit M2: a `clear` or `compact` in a session whose folder is in no worktree (served through the follow or the guess, decision 0010) forgot nothing, since the hook returned before asking. It now asks the daemon to forget every session (`every: true`): no worktree names the sessions to forget, and the cost is one more send per range for the others.
- 2026-11-17, fourth audit, second look F3: M2's `every: true` let any session in any folder Beacon does not serve, with no repo and no tools, wipe dedup for every session on the machine at each `/clear` or compaction, since the `SessionStart` hook runs for every session. Now the hook, in a folder in no repo, first records its `session_start` row, then forgets its own session and the sessions before it in its `/clear` chain (each `clear` row's `parent`; the MCP process keeps the chain's first id), with the daemon's `forget` taking them as `also`; and it asks nothing unless Beacon serves the session there (`ops::offers_tools`: a served listed repo below, or the hooks followed one of those sessions). `every` and `Served::forget_every` are gone. Without `CLAUDE_PID` there is no chain, so a `clear` there forgets only the hook's new id, which the MCP process never sends: its ranges stay, and a repeat read answers "already served" until asked with `again: true`, which the marker line says; that case is left, as `CLAUDE_PID` is documented from Claude Code v2.1.214.

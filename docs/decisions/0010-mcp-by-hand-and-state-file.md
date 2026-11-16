# 0010: The MCP server is written by hand, the routing rule travels in `instructions`, and the ledger lives in a separate versioned state file

- **Date:** 2026-11-14
- **Status:** accepted

## Context

Wave 1.5 exposes `locate` and `read` to an agent session through MCP and starts recording what each call cost. The earlier plan said to build the server on the `rmcp` crate. The MCP process is started by every agent session and must answer `initialize` in under 50 ms; the daemon already avoids an async runtime (decision 0006); and the server needs five messages: `initialize`, `notifications/initialized`, `ping`, `tools/list`, `tools/call`. The agent also needs a short rule saying when to use the tools rather than `grep` and `cat`, and Beacon must not write into a repo it serves (CLAUDE.md). The ledger is the first data Beacon keeps that cannot be rebuilt from git, while `index.db` is dropped and recreated whenever its schema changes (decision 0005).

Checked against the MCP specification on 2026-11-14: the current revision, 2026-07-28, drops the `initialize` handshake for per-request metadata and `server/discover`. A client that speaks both revisions probes with `server/discover` and falls back to `initialize` on any error that is not a recognised new-revision error; Claude Code's v2 client runtime does this for stdio servers. The last revision with the handshake is 2025-11-25.

## Decision

- **No MCP SDK, no async runtime.** `src/mcp.rs` reads stdin line by line, answers with `serde_json`, and calls the daemon through the existing blocking `Client`. It implements the `initialize`-based revisions 2024-11-05 to 2025-11-25, whose tool messages are identical for what Beacon uses, and answers `server/discover` like any unknown method (-32601) so that probing clients fall back to the handshake.
- **The routing rule is the `initialize` result's `instructions`.** It is a text file, `assets/routing-rule.md`, embedded with `include_str!`. Nothing is written into the agent's `CLAUDE.md` or the repo. The tool definitions plus the rule are capped at 700 tokens, checked by a test, because every session pays them up front.
- **The session id is `CLAUDE_CODE_SESSION_ID`** when the environment has it (Claude Code documents setting it for stdio MCP servers), otherwise 16 hex characters from a randomly keyed std hash of the pid and the time, without a random-number crate.
- **A separate `<home>/state.db` for original data.** It is never dropped: `PRAGMA user_version` counts additive steps, applied in order on open, and a file newer than the build is refused. Step 1 is the `ledger` table: one row per `locate` and `read` with sizes, tokens, time and success, never the query or the content. The daemon writes it; `beacon ledger` reads it directly, read-only.

## Consequences

- The MCP process starts fast: a release build answers `initialize` in a median 12.6 ms from process start (20 runs, Windows). It links no extra crates.
- Protocol changes are ours to follow. Moving to the 2026-07-28 revision means adding `server/discover` and reading the version from each request's `_meta`; until then a client that speaks only the new revision cannot use Beacon. Clients that speak both work.
- Some clients may not show server `instructions` to the model. Claude Code does (it also cuts them at 4,096 characters, far above the rule's length). If a client ignores them, the tool descriptions alone must carry the routing.
- Every later tool adds to the 700-token cap; the rule must stay compact as lines for `pack`, `schema`, `impact`, `note` and `run` are added.
- Schema changes to the ledger must be new steps that only add (columns with defaults, new tables). Editing or removing a step would leave existing files inconsistent.
- The ledger write happens in the daemon's handler after the answer is computed but before it is sent, so a slow disk adds to the call's latency. A failed write is dropped silently.
- 2026-11-14, known limit: the MCP process sends one `cwd` for its whole life, `CLAUDE_PROJECT_DIR` (the project root) or its start folder. An agent working in a linked worktree of the same repo, such as a subagent with worktree isolation that shares the parent's MCP process, gets pointers and source from the main checkout, and its notes go to the main checkout's branch.
- 2026-11-16, tools load up front: each tool in `tools/list` carries `"_meta": {"anthropic/alwaysLoad": true}`. Claude Code defers MCP tools behind its tool search by default (only names and server `instructions` load at start), and in the first 90 minutes after the user installed Beacon, 16 sessions seen by the hooks made no Beacon call while reading 520 KB through Read and the shell. The Claude Code docs (code.claude.com/docs/en/mcp, "Mark a tool to load upfront or stay deferred", checked 2026-11-16) document this per-tool mark, from v2.1.285, with no wait at startup; the per-server `alwaysLoad` in the user's config would do the same but needs a settings edit on every machine. The mark is metadata the model does not see, so the 700-token cap still counts the definitions without it (668 tokens). Whether sessions now call the tools is for `beacon ledger` and `beacon misses` to show.
- 2026-11-16, a firmer routing rule: with the tools loaded up front, a dashboard session still made 43 tool calls (grep, `sed -n`, Read with offsets, a builder subagent) and no Beacon call. On the user's choice the rule no longer says to grep for a name you already know: `locate` is for names and words alike, grep only lists every occurrence of a string, and the built-in Read is for a file about to be edited (Claude Code's Edit needs a Read of the file first). Tool definitions plus rule: 691 of 700 tokens.

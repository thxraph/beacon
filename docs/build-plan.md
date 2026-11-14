# Build plan

The spec's six milestones split into waves. Each wave is one brief, one builder branch and one check. The spec stays the reference for behaviour; this page says what gets built in what order, how it is checked and where it stands. M0 and M1 are detailed; M2 to M5 are coarse and re-planned after each gate.

Status as of 2026-11-14. Update the Status column in the same change that finishes a wave.

## How it runs

- Waves run in order; two builders run in parallel only where noted.
- Each milestone ends at the spec's "done when" line. At M1 and M2 work stops at the spec's gate for a report.
- How a wave is briefed, built and checked is in [development.md](development.md).

## M0: measurement

| Wave | Builds | Checked by | Status |
| --- | --- | --- | --- |
| 0.1 Scaffold | Cargo package, clap CLI with every spec command stubbed | Checks on both systems; `beacon --help` lists the commands | Done |
| 0.2 Baseline | `src/transcript.rs`, `src/baseline.rs`, `beacon baseline` | Synthetic fixture tests; two real sessions matched an independent count exactly | Done |
| 0.3 Task set | Benchmark tasks from real monorepo commits | Each check fails on the parent and passes on the commit | 10 web tasks done; 10 API tasks wait for a test database |
| 0.4 Bench harness | `src/bench.rs`, `beacon bench` | Tests with a fake agent; a two-task smoke run with the tool off (2 of 2 passed) | Done |

Done when (spec): the baseline shows where tokens go, and the task set runs with the tool off. Both are met for the ten web tasks: all ten pass with the tool off, in 6 to 26 turns each (2026-11-14).

## M1: locator

| Wave | Builds | Checked by | Status |
| --- | --- | --- | --- |
| 1.1 Store + git | `src/store/` (SQLite, tables `repo`, `worktree`, `blob`, `view`), `src/git.rs` (gix: repo and worktree identity, index entries, overlay of modified and untracked files), `beacon index` and `beacon status` | Temp-repo tests: identical blobs stored once across worktrees; an edited file appears in the overlay; a CRLF checkout of an LF blob does not; nothing is written into the repo. On monorepo: 10,456 files, first sync 1.4 s, git's index file unchanged | Done |
| 1.2 Indexer | `src/index/`: tree-sitter TypeScript/TSX/SQL symbols, import edges, trigram rows, parallel, unseen blobs only | Fixture files give the expected symbols; cold index of monorepo under 5 minutes. On monorepo: 23.8 s, 61,959 symbols, a 168 MB index file | Done |
| 1.3 Daemon + client | `src/ipc.rs`, `src/daemon/`, `src/client.rs`: local socket, start on demand, one instance, `ping` and `shutdown`, restart when the binary changed. Routing `index`, `status`, `locate` and `read` through the daemon moved to wave 1.4 | Twelve lifecycle tests on both systems; idle memory about 7.5 MB (target under 500 MB); connect to a running daemon about 16 ms including process start | Done |
| 1.4 Locate + read | `src/pointer.rs`, `src/locate.rs`, `src/budget.rs`: exact identifier match first, ranking, budget cut with a "N left out" line. Also the daemon's real handler: `index`, `status`, `locate` and `read` go through it, with the repo and worktree registry and a refresh before answering | Golden tests for the pointer line and the budget cut; 10 monorepo queries reviewed by hand; median `locate` under 100 ms; two CLIs in two worktrees get pointers for their own files | Not started |
| 1.5 MCP + ledger | `src/mcp.rs` (`beacon serve --mcp`, rmcp over stdio, `locate` and `read`), ledger writes, `beacon ledger` | MCP start under 50 ms; a headless session and a subagent both call the tools; tool definitions plus routing rule against the 700-token target | Not started |
| 1.6 Comparison | Full on/off bench run, only when asked | Spec gate: median input tokens down 20% or more and success rate not lower; otherwise fix ranking and budgets before M2 | Not started |

Order: 1.1, then 1.2 and 1.3 in parallel, then 1.4, 1.5, 1.6.

## M2 to M5

| Step | Waves | Settle first |
| --- | --- | --- |
| M2 | Profile TOML loader; manifest adapter (tree-sitter over monorepo's `manifest.ts`); `pack`; interface cards from `index.ts` exports and manifest slots; `schema` from the schema dump; the docs layer (moved here from M3); second comparison and the 30% gate | Contract cards: which external systems monorepo calls |
| M3 | Test map producing `./tools/test` check ids; `impact` | Check-id scheme for suite tests under `tests/<home>/`; web tests have one id per shard, not per file |
| M4 | `note`; handoff through a SessionStart hook; session dedup; file-touch logging hook; task-pack proposals; first install into `~/.claude` | How the MCP process learns the Claude session id; confirmation before anything is installed |
| M5 | mobileapp profile; `beacon init`; `beacon doctor`; `beacon run` (moved to last) | Languages of the other repos |

Dropped: the search-exclusion hook. Not scheduled: the Dashboard link (the spec gives it no milestone and the Dashboard repo is empty). The reasons are in [decision 0004](decisions/0004-baseline-changes-the-plan.md).

## What was learned about monorepo

The spec's draft profile was checked against the repo on 2026-11-13.

| Spec draft | Found |
| --- | --- |
| Tests under `tests/{module}/**`, patterns `*.spec.*` | Unit tests sit beside the code as `*.test.ts(x)`; `tests/<home>/` holds only suite tests; no `*.spec.*` |
| `pnpm test -- {files}` | `./tools/test --only <check id>` (bash, Node 22). API tests have per-file ids such as `unit:inventory:tools/actTools.test.ts`; web tests run per shard, or directly with `pnpm exec vitest run <file>` |
| The manifest gives kind, summary and needs | `apps/api/src/modules/<tag>/manifest.ts` gives `kind`, `requires` (hard) and `uses` (soft) as static literals. No summary field; use the file's top comment. The web side has `contract.ts` |
| Open: where a component declares its public surface | `index.ts` on the API side; `contract.ts`, `surfaces.ts`, `facts.ts` on the web side; plus slots in the manifest |
| 70 worktrees | 94, inside the repo at `.claude/worktrees/` (ignored by git), so the untracked-file overlay must honour gitignore |
| (not covered) | 3,414 working files are CRLF while git stores LF, so modified-file detection must use git's own conversion |

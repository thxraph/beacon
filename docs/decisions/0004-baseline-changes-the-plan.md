# 0004: The first baseline changes the plan

- **Date:** 2026-11-13
- **Status:** accepted

## Context

The spec says measurement starts before the indexer and that the baseline may reorder the milestones. `beacon baseline` was run over 14 days of Claude Code logs for monorepo (30 Oct to 13 Nov 2026): 432 runs (6 main sessions, 426 subagent runs), 39,192 turns. The report is `~/.beacon/reports/baseline-2026-11-13.md`.

What it showed:

- **Cost is turns × context size.** Total input was 11.47 billion tokens; 98.6% is cached context re-read on every turn, about 293,000 tokens per turn. New content entering context was 159 million tokens, and tool output is about 20% of that.
- **Tool output by purpose:** reading files 60%, searching 17%, test runs 2%, other 19%.
- **Agents read and search through the shell.** `sed`, `grep` and `cat` return 60 MB; the Read tool 32 MB and the Grep tool under 2 MB.
- **Read tool by file type:** code 44%, docs 25%, unclassified files 24.5% (saved command output and scratch files among them), migrations and config under 1%. Repeat reads of an unchanged file are 14.6%.
- **Builder subagents** (252 runs): median 81 turns and 16 million input tokens.

Limits of the figures: bytes read through `sed` and `cat` are not broken down by file type or repeats; 744 image results are not counted; tokens are bytes ÷ 4.

## Decision

- **Drop the search-exclusion hook.** Migrations and config are a tiny share, and a hook on Grep and Glob would not reach shell `grep`.
- **Move `beacon run` (test-output trimming) to last.** Test output is 2% of tool output.
- **Move the docs layer from M3 into M2.** Docs are a quarter of what the Read tool returns.
- **Treat turns as the main measure.** The routing rule must redirect shell `grep`, `sed` and `cat`, not only the built-in tools.

## Consequences

- Beacon pays off mainly by removing turns spent finding and re-reading code (`pack`, `locate`), less through byte budgets on answers.
- Getting agents to use Beacon at all is a bigger risk than the spec assumed. Adoption per session is tracked from M1.
- Session dedup can only see reads that go through Beacon's own `read` tool, so its value depends on adoption too.

## Changes

- 2026-11-15: a `PreToolUse` hook does exist now, but not the search-exclusion hook dropped here: it reaches shell `grep`, `rg`, `git grep`, `ag` and `cat` as well as the built-in tools, and adds a short note or a subagent brief instead of excluding anything (decision [0033](0033-pre-tool-hook-hints-and-briefs.md)).

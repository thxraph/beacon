# 0012: `beacon run` trims output with one generic failure rule, tail first, and keeps 50 logs

- **Date:** 2026-11-14
- **Status:** accepted

## Context

Test and build commands are the largest tool outputs an agent reads: a full test run prints hundreds or thousands of lines, of which the agent needs the counts at the end and the few lines around each failure. `beacon run -- <command>` (wave 5.2) runs the command, keeps everything on disk and prints a view under a token budget (800 by default). The repos Beacon serves use many runners (vitest, jest, pytest, cargo, tsc, eslint, TAP tools), and each has its own output format that changes between versions.

## Decision

- **One generic failure rule, not a parser per runner.** A line looks like a failure if it contains `FAIL`, `failed`, `✗`, `×`, `✖`, `not ok`, `panicked at`, `AssertionError`, `Traceback`, or `error` in any case directly followed by `:` or `[` (so `TypeError:` counts too). The list lives in one constant in `src/run.rs`. A failure block is that line with 2 lines before and 6 after.
- **The tail first.** The last 15 lines are always kept, because runners print their summary there. On a non-zero exit, failure blocks are then added from the top while the answer stays within the budget; the first block that does not fit stops the adding, so the earliest failures (usually the cause) win. On exit 0 only the tail is shown. Output that fits whole is shown whole.
- **Skipped lines are counted.** Each run of left-out lines becomes `… <n> lines left out`, and the header names the full log, so nothing is hidden without saying where it is.
- **The log is kept unchanged** (escapes and invalid bytes included) in `<home>/logs/`, and only the 50 newest run logs are kept from earlier runs.
- **No daemon.** `run` needs no index, so the CLI runs the command itself; it works without a repo and without a running daemon.

## Consequences

- A new runner works without code changes as long as its failure lines use one of the common words. A runner whose failure lines match none of them shows only the tail, which still holds the counts; the full log is one read away.
- The rule over-matches: a passing line that says `0 failed` or a log line with `error:` counts as a failure. That only matters on a failing run, where it can spend budget on a harmless block.
- The 15-line tail is kept even if it alone exceeds the budget (very long lines), so a small budget is a target, not a hard cap.
- 50 logs bound the disk used by a busy session; a log older than that is gone, which is fine for output an agent reads within minutes.

## 2027-01-02: `Failed `, `error <code>:`, and a repeated compile error once

A failed `dotnet test` or `dotnet build` showed the weak places of the rule, and none of them is that runner's own. The rule stays one for every tool.

- **A line that starts with `Failed `**, after any indent, is a failure line: the list had `FAIL` and `failed`, and a runner may head each failing test `Failed <test>`. A counts line (`Failed!  - Failed: 2, …`, `Passed!  - Failed: 0, …`) does not start so. It over-matches any other line that starts with the word, such as a log's `Failed to load …`.
- **`error <code>:`** in any case counts too, the code being letters then digits (`error CS1061:`, `error TS2322:`, `error MSB3073:`): compilers and build tools put their code between the word and the colon.
- **An `error <code>:` line opens a block once**, compared without its leading and trailing spaces. A build may print each compile error again in its summary, and the repeat took the room of another failure. The repeat may still stand in the tail or inside another block. Only these lines: they nearly always name their file and place, while two tests can fail with one `TypeError: …`, and two of Rust's errors can share their first line.
- **Limits.** Stack frames inside a block take room, a message longer than the block is cut, and `--json` gives blocks for `dotnet test`, not one entry per test. Two errors with exactly the same `error <code>:` line, such as one relative path in two npm workspaces, are shown once. In a log whose lines carry a prefix (a time, a build step), `Failed ` does not stand at the start and is not seen.

## 2027-01-02: a saved log gets the same answer

A job queue or a container keeps the log of a test run, and reading it whole costs an agent what running the tests again would. `beacon run --from-log <file> --exit <code>` answers for it by the same rules, starting and writing nothing. The log does not hold the exit code, which decides whether failure blocks are added, so the caller gives it.

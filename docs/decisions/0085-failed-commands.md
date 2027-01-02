# 0085: A command that ends with an error is recorded too

- **Date:** 2027-01-01
- **Status:** accepted

## Context

Claude Code runs the `PostToolUse` hook only after a tool call that succeeded (checked 2027-01-01 with the installed Beacon: a `Bash` command left a row when it exited 0 and none when it exited 1). A test run with one failing test looked as if it never happened, in every language, and the stop note (decision [0084](0084-a-note-before-the-agent-stops.md)) then said it saw no test command. The docs name a separate event, `PostToolUseFailure`: `tool_name`, `tool_input`, `error` (`"Exit code 1\n..."`), `is_interrupt` and `duration_ms`, no `tool_response`.

## Decision

- **A seventh entry:** `PostToolUseFailure`, running `beacon hook post-tool` in the background, as the `PostToolUse` entry does. Its matcher is `Bash|PowerShell`, not the `PostToolUse` one (below).
- **What is recorded:** a shell command that ran to its end, with the row it would have had after success, without a size. So a failing test run is a `test` row, and any other command a `shell` row (a `dotnet test` too, decision [0084](0084-a-note-before-the-agent-stops.md): a `test` row would silence other languages' tests), after which the daemon walks for untracked files (decision [0047](0047-untracked-walk-after-writes.md): a failed command may have written some).
- **A test behind another command** in a failed chain of `&&` or `|` is no `test` row: in `npm run lint && npm test` the lint may be what failed, and a `test` row would keep the note from naming tests that never ran. Only `cd`, `export`, `source`, `.` and `set` may stand before it; such a command is a `shell` row. After `set -e` or an `exit`, `;` and a line break carry the chain too; `|| exit` leaves the chain as it was before it. A subshell's parentheses and a comment line are passed over, and a line continued by `\` or by PowerShell's backtick is one line. A known limit: in `cd wrong-dir && npm test` the `cd` is what failed and no test ran, yet the line counts as a test run.
- **Not recorded:** a failed `Read`, `Grep`, `Glob`, `Edit` or `Write`; a shell command that only reads or searches; an interrupted one (`is_interrupt`), which is no run. `error` is not read (decision [0016](0016-hooks.md)).
- **Claude Code 2.1.101 or newer.** Before it, a hook event that Claude Code did not know made it ignore the whole `settings.json` (its public changelog for 2.1.101), so an older version is updated before `beacon init` writes this entry.
- **Why not the same matcher.** A build without this entry, run by it after going back, takes the input for a `PostToolUse` one and records what it is given as done: with the wider matcher, a failed edit as an edit and a failed read as a read. With the shell tools alone it records the command as a `test` or `shell` row, as this build does; it differs only for an interrupted command and for a failed read or search through the shell, which it records. It prints nothing and exits 0 (read in the code of a build without this entry).
- **Only `beacon init` writes it**; uninstall removes it. `beacon upgrade` writes the stop hook's entries because the replaced program's version tells it they are new to that install (decision [0084](0084-a-note-before-the-agent-stops.md)), while no release number marks this entry yet, so `upgrade` could not add it once without adding it back after a user removed it: when Beacon's other hooks are there without it, it prints one line saying what it is for and that `beacon init` adds it.
- **`doctor`** says the same in a `note:`, not a problem: the exit code is as without it. An entry that is there is compared whole, as the stop hook's are: another matcher, installed twice or a program that does not exist is a problem.

## Consequences

- The entry changes the user's Claude Code settings, so when it is installed is the user's decision.
- A test command that fails before any test runs (tests that do not compile) counts as a test run, as the command line says tests. Behind another command in a failed chain it does not count, also when it did run: the note then names the tests once more than needed. Beacon does not know whether a run passed.
- Going back to an older build leaves the entry, which its `doctor` does not know and its `init --uninstall` does not remove.

# 0077: The session-start hook remembers each logs root it sees, and the log readers read all of them

- **Date:** 2026-12-04
- **Status:** accepted

## Context

Everything that reads Claude Code's session logs without `--logs` looked only in `~/.claude/projects/`: `misses::default_logs` feeds `beacon misses`, `beacon misses --ranking` and the daemon's daily misses report ([decision 0064](0064-failure-kinds-and-daily-report.md)). `beacon baseline` takes its folders from `--logs`, which it requires, so it never used that default. Claude Code keeps a session's log under its config folder, `$CLAUDE_CONFIG_DIR/projects/<project>/<session>.jsonl`, `~/.claude` when the variable is unset. The user now also runs sessions with `CLAUDE_CONFIG_DIR=~/.claude-second` (a second account); on 2026-12-04, 18 of the 117 project folders (99 under `~/.claude/projects`, 18 under `~/.claude-second/projects`) were invisible to the reports, while Beacon's hooks ran in those sessions as in the others.

Two fixes were weighed: read `$CLAUDE_CONFIG_DIR/projects` too, or remember the logs folders the hooks see. The first only works where the reader runs with the variable set: the daemon and a `beacon misses` typed in another shell do not see it, and a person with two config folders has only one set at a time. Every hook input carries `transcript_path` (checked against the Claude Code hooks reference on 2026-12-04: a common input field, in the `SessionStart` example too), so the hooks see every config folder in use. The user chose the second.

Where to keep the roots: a table or column in `state.db` needs a state step, which is one-way and needs upgrade notes ([decision 0010](0010-mcp-by-hand-and-state-file.md)), for a list of a few paths that is rebuildable from the next session starts. A plain file needs neither.

## Decision

- **The session-start hook remembers the logs root** of its input's `transcript_path`: for `<root>/projects/<project>/<session>.jsonl`, the folder `<root>/projects`. Only an absolute path whose grandparent folder is named `projects` counts. It does so first, in any folder (a session outside every repo has a log too), before the rest of the hook's work.
- **In a plain file, `<home>/logs-roots.txt`**: one absolute path per line, with `/`. The hook reads the file and appends a line only when the root is not there already (compared with `/`, without a trailing `/`, and without case where the system ignores it, `desktop::PATHS_IGNORE_CASE`) and is not `~/.claude/projects`, which is always read; so the common case costs reading one small file, or finding none. One short line appended in one write: hooks starting at once may write a root twice, and the readers take each once. A line left without its end is ended before the next. No state step.
- **Only the folder is kept**, never the transcript's file name or anything else of the input ([decision 0016](0016-hooks.md)'s rule: paths only). Every failure (a relative path, no `projects` folder, a home that does not exist, a file that cannot be read or written) is nothing to do: the hook never fails or slows a session, and makes no home of its own.
- **`misses::default_logs` reads them all**: the folders under `~/.claude/projects/` as before, then those under each remembered root, in the file's order, each root once (by the same comparison) and its folders sorted. A remembered root that cannot be read (gone since) is skipped; an error only when `~/.claude/projects/` cannot be read and no other root can. `--logs` still overrides everything.
- **The report's header names each root**: with more than 3 folders, ``- Logs folders: 99 under `<root>`, 18 under `<root>` `` (the folders counted under each parent folder, in the order read), in `beacon misses` and `--ranking`; up to 3 are listed as before. The JSON is unchanged: it keeps the full list.
- **Nothing else**: no command, no setting. `beacon baseline` keeps its required `--logs`.

## Consequences

- A config folder is read once one of its sessions has started with this build's session-start hook. Sessions in a config folder whose sessions never ran the hook since are not counted until one does; `--logs <folder>` reads them meanwhile.
- The daemon's daily report reads the new roots from its next pass. Its "full report exists" check compares the logs folders, so the day a root is first learned the day's report is written again.
- Deleting `logs-roots.txt` loses nothing that cannot come back: the roots are learned again as their sessions start.
- A root whose folder is removed stays in the file and is skipped by the readers; nothing prunes the file, which holds one line per config folder ever used.
- If Claude Code changes where it keeps transcripts (no `projects` folder above the project folder), nothing new is remembered and the readers fall back to `~/.claude/projects/` and the roots already known.

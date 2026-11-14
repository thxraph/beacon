# Baseline and benchmark

Beacon is kept only if whole tasks get cheaper, so it is measured two ways: a baseline of how tokens are spent today, and a benchmark that runs the same tasks with the tool off and on.

## Baseline

```
beacon baseline --logs <claude logs folder> [--logs ...] [--repo <path>]... [--days 14] [--out <file>]
```

- `--logs` is a Claude Code project folder such as `~/.claude/projects/D--00-projects-otherapp`.
- `--repo` keeps only records whose working directory is inside that path (worktrees under it included).
- The report goes to `~/.beacon/reports/baseline-<date>.md` unless `--out` is given.
- The same figures are written as JSON beside it, with the extension `json` (`baseline-<date>.json`); when `--out` itself ends in `.json`, the JSON goes to `<stem>.data.json` so it never overwrites the report. The Markdown is rendered from that JSON, so the two always agree. `beacon stats baseline` and the page's Token use tab read the newest of these; a report from an older build has no JSON, and `beacon baseline` must be run again to see it there.

### Baseline JSON

One object: `since`, `now` (the window), `logs`, `repos` (the filters), `files_parsed`, `runs` (`main`, `subagent`), `lines_skipped`; `totals` (`turns`, `input_uncached`, `input_cache_write`, `input_cache_read`, `input_total`, `output`, `prompts`, `compactions`, `images`, `tool_output_bytes`); `categories` (`name` as in the report's category table, `calls`, `bytes`, `tokens` = bytes / 4, `persisted_bytes`); `tools` (top 20) and `commands` (top 25) as `name`, `calls`, `bytes`; `reads` (`bytes_by_kind`, `same_file`, `same_range`, `files` top 20); `search_file_names_by_kind`; `days`; `per_run` (main and subagent: count, median and p90 turns, input, tool output); `agent_types` (runs, median turns, median input); `top_runs` (top 10 by input).

The report gives totals (turns, input tokens split by cache use, output tokens), tool output by category and by tool, shell commands by leading command, what the Read tool returned by file type, repeat reads, per-day and per-run figures. How the figures are worked out is in [architecture.md](architecture.md). What the first one showed is in [decision 0004](decisions/0004-baseline-changes-the-plan.md).

## Benchmark

```
beacon bench --suite <dir> [--task <id>]... [--arm off|on|both] [--runs <n>] [--keep]
```

A suite is a folder:

```
bench.toml          settings
tasks/<id>.toml     one task each; the id is the file name
results/<stamp>/    written by the harness: runs.jsonl, report.md, and per run a result, patch and check output
work/               throwaway worktrees, created and removed by the harness
```

### One run

1. A worktree is made from the suite's repo at the parent of the task's commit.
2. The `setup` commands run in it.
3. The agent (`claude -p --output-format json` plus the suite's `args`, and `on_args` for the "on" arm) gets the request on stdin. A wall-clock limit applies.
4. Figures are read from the run's transcript with the same code the baseline uses.
5. The agent's patch is saved.
6. The task's test files are taken from the real commit and the `check` command runs. Exit status 0 is a pass.
7. The worktree is removed. On Windows git cannot delete deep `node_modules` paths, so the harness deletes what git leaves behind.

A failed run never stops the others. Medians in the report count runs where the agent ran and left a transcript.

Setup commands, the agent and the check each run under `timeout_minutes`. At the limit the whole process tree is killed (on Unix the command runs in its own process group and the group gets `SIGKILL`; on Windows `taskkill /T /F`); a setup command that times out fails the run as `setup_failed`, a check that times out is not a pass. Once a command has exited, its output pipes are read for 5 more seconds and what arrived by then is kept: a process the command left running can hold them open. Shell lines (`setup`, `check`) run through `sh -c <line>`, or `cmd /S /C "<line>"` on Windows, so a line may start with a quoted program path.

### Settings (`bench.toml`)

| Key | Meaning |
| --- | --- |
| `repo` | Git repo to make worktrees from; relative to the suite folder or absolute |
| `agent` | Program to run; default `claude` |
| `path_prepend` | Folders put in front of `PATH` for setup, agent and check |
| `setup` | Shell commands run in the worktree before the agent |
| `args` | Extra agent arguments for both arms |
| `on_args` | Extra agent arguments for the "on" arm only; required for `--arm on` or `both` |
| `request_suffix` | Text appended to every request |
| `check_dir`, `check` | Where and how the check runs; `{files}` is the task's test files relative to `check_dir`, each in double quotes |
| `timeout_minutes` | Wall-clock cap per setup command, agent run and check; default 30 |
| `claude_projects` | Override of `~/.claude/projects`, for tests |

A task file has `commit` (the real commit), `request` (what the agent is asked) and `test_files` (paths taken from that commit). Unknown keys are rejected.

## The monorepo suite

It lives at `~/.beacon/bench/monorepo/`, outside this repo, because it holds monorepo content.

- **Private copy:** `repo.git` is a bare repo fetched from monorepo's `origin/main`. The real monorepo checkout is never touched ([decision 0003](decisions/0003-other-repos-are-read-only.md)). To refresh it: `git -C ~/.beacon/bench/monorepo/repo.git fetch <monorepo path> refs/remotes/origin/main:refs/heads/main`.
- **Node:** monorepo's tools need Node 22. Version 22.23.5 is installed through nvm beside the others and is reached through `path_prepend`; it is not the active version.
- **Setup:** `pnpm install`, then a build of the shared packages the web app imports, because some (for example `@aicore/planning`) are only built on demand.
- **Check:** `pnpm exec vitest run <files>` in `apps/web`.
- **Isolation:** Opus, `--permission-mode dontAsk` with Read, Grep, Glob, Edit, Write and Bash allowed; `ssh`, `git push` and `git fetch` denied; no MCP servers; only user-level settings loaded, so monorepo's session-start hook does not fire; a $5 budget cap and 30 minutes per run.

### Tasks

Ten web tasks, each a real commit whose tests fail on the parent and pass on the commit (validated 2026-11-14): 05, 06, 07, 08, 12, 15, 16, 18, 19, 20. Ten API tasks were also shortlisted (01 to 04, 09 to 11, 13, 14, 17) but need monorepo's test database, which this machine does not have.

### Writing a task

1. Pick a commit with one clear behaviour change and tests that assert it.
2. Write a request of two to four sentences. Name any identifier or exact string the tests depend on that a correct solution could not guess.
3. Validate it on the private copy: with the commit's test files on the parent, the check must fail; with the whole commit applied, it must pass. Use a fresh worktree per task.

### Cost

One run of each of the ten web tasks with the tool off (2026-11-14): all ten passed, for $7.16 in total.

| Task | Turns | Input tokens | Cost |
| --- | --- | --- | --- |
| 05 | 16 | 623,746 | $0.57 |
| 06 | 10 | 331,358 | $0.35 |
| 07 | 14 | 650,826 | $0.66 |
| 08 | 14 | 613,009 | $0.61 |
| 12 | 6 | 157,928 | $0.17 |
| 15 | 17 | 856,558 | $0.72 |
| 16 | 26 | 1,778,880 | $1.28 |
| 18 | 16 | 596,097 | $0.54 |
| 19 | 22 | 1,282,710 | $0.90 |
| 20 | 26 | 1,971,755 | $1.36 |

Each run made 2 to 13 file reads and 2 to 15 searches, and took 1 to 10 minutes of agent time. These tasks are small next to real builder runs on monorepo (median 81 turns), so there is limited room for a saving to show on them.

A full comparison is tasks × runs × 2 arms: 60 runs for three runs per arm, about $45 at this rate. None is planned: the user decided on 2026-11-14 to build without on/off comparisons ([decision 0009](decisions/0009-no-comparisons-build-to-the-end.md)). The suite stays in place for whenever one is wanted.

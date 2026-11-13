## 1. Think Before Coding
Don't assume. Don't hide confusion. Surface tradeoffs.
Before implementing:

* State your assumptions explicitly. If uncertain, ask.
* If multiple interpretations exist, present them - don't pick silently.
* If a simpler approach exists, say so. Push back when warranted.
* If something is unclear, stop. Name what's confusing. Ask.

2. Simplicity First
Minimum code that solves the problem. Nothing speculative.

* No features beyond what was asked.
* No abstractions for single-use code.
* No "flexibility" or "configurability" that wasn't requested.
* No error handling for impossible scenarios.
* If you write 200 lines and it could be 50, rewrite it.

Ask yourself: "Would a senior engineer say this is overcomplicated?" If yes, simplify.
3. Surgical Changes
Touch only what you must. Clean up only your own mess.
When editing existing code:

* Don't "improve" adjacent code, comments, or formatting.
* Don't refactor things that aren't broken.
* Match existing style, even if you'd do it differently.
* If you notice unrelated dead code, mention it - don't delete it.

When your changes create orphans:

* Remove imports/variables/functions that YOUR changes made unused.
* Don't remove pre-existing dead code unless asked.

The test: Every changed line should trace directly to the user's request.
4. Goal-Driven Execution
Define success criteria. Loop until verified.
Transform tasks into verifiable goals:

* "Add validation" → "Write tests for invalid inputs, then make them pass"
* "Fix the bug" → "Write a test that reproduces it, then make it pass"
* "Refactor X" → "Ensure tests pass before and after"

For multi-step tasks, state a brief plan:

```
1. [Step] → verify: [check]
2. [Step] → verify: [check]
3. [Step] → verify: [check]

```

Strong success criteria let you loop independently. Weak criteria ("make it work") require constant clarification.

## Project

Beacon is a local context server that tells a coding agent where to look in a large repository. One Rust binary is the command line tool, the daemon and the MCP server. The behaviour is specified in the doc "Beacon spec v1", which is not public; the docs and decisions here record what it settled.

## Commands

- Build: `cargo build`
- All tests: `cargo test`
- One test: `cargo test <test name>` (for example `cargo test status_is_a_stub`); one test file: `cargo test --test cli`
- Format check: `cargo fmt --check`
- Lint: `cargo clippy --all-targets -- -D warnings`

A change is done when the format check, the lint and the tests pass on Windows and on Linux.

## Rules for this repo

- Work on `dev`. Branch from `dev` and merge back into `dev`; never commit to `main`.
- Beacon must build and pass its tests on Windows and Linux. Keep OS-specific code out of everything except the socket and daemon-start modules (`src/ipc.rs` and `src/daemon/spawn.rs`, added in M1) and `src/bench.rs` (shell helper). Store paths repo-relative with `/`.
- Beacon's own state lives in `~/.beacon/`. It never writes into a repo it indexes; `beacon bench` makes worktrees only from the suite's own copy of a repo.
- No real session-log content and no code from indexed repos goes into this repo; test fixtures are synthetic.
- Add a dependency in the change that first uses it.

## Layout

- `src/cli.rs`: the clap command definitions. Every tool the agent gets also has a command here.
- `src/main.rs`: dispatch. Commands not built yet print `not implemented yet` and exit 2.
- `src/filekind.rs`: classifies a path as code, test, docs, config, migration, generated or other.
- `src/transcript.rs`: summarises one Claude Code session transcript into token, tool and read figures.
- `src/baseline.rs`: finds transcripts in logs folders, aggregates them and writes the baseline report.
- `src/report.rs`: Markdown table, number formatting and percentile helpers shared by the reports.
- `src/bench.rs`: runs a bench suite's tasks through headless Claude Code in throwaway worktrees and writes the results and report.
- `src/home.rs`: Beacon's state folder: `BEACON_HOME` or `~/.beacon`.
- `src/git.rs`: finds a worktree and reads its index entries, working-tree changes and blobs through `gix`, read-only.
- `src/store/mod.rs`: the SQLite index database (schema, open, each worktree's effective path to blob view).
- `src/store/sync.rs`: brings one worktree's view and the blob table up to date with git in one transaction.
- `examples/fake_agent.rs`: a stand-in for `claude` that `tests/bench.rs` runs.
- `tests/cli.rs`: tests that run the built binary.
- `tests/store.rs`: sync tests against throwaway git repos.

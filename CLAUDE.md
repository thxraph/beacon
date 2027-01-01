## Asked to install Beacon or set it up for a repo?

Follow [docs/install.md](docs/install.md), section "Install with Claude Code" (updates: [docs/upgrading.md](docs/upgrading.md)). There, building and installing the program, running `beacon init` in the person's repo and indexing it ARE the job: `init` and the index write only to `~/.beacon/` and, after the person's yes, Claude Code's user settings and user-level `CLAUDE.md`, never into their repo. Ask the person before either of those is written. Everything below is for developing Beacon itself.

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
- One test: `cargo test <test name>` (for example `cargo test help_lists_every_command`); one test file: `cargo test --test it cli::`
- Format check: `cargo fmt --check`
- Lint: `cargo clippy --all-targets -- -D warnings`

A change is done when the format check, the lint and the tests pass on Windows and on Linux (the Linux checks on any Linux machine; the maintainer's is below).

## Rules for working on Beacon

How to apply them, and the reasons: [docs/development.md](docs/development.md).

- Branches. Contributing from GitHub, which carries `main` only: fork, branch from `main`, open a pull request. In the maintainer's checkout: work on `dev`; branch from `dev` and merge back into `dev`; never commit to `main`.
- Run `cargo clean` after any successful build, in the main checkout and in every worktree, once its output has been used (standing instruction of the user, 2026-11-21). A sequence that uses one build several times (checks, then the release binary for the page checks and the install) cleans at its end. See [docs/development.md](docs/development.md#cleaning-up).
- Beacon must build and pass its tests on Windows and Linux. Keep OS-specific code out of everything except the socket and daemon-start modules (`src/ipc.rs` and `src/daemon/spawn.rs`, added in M1) `src/bench.rs` (shell helper), `src/run.rs` (program lookup, starting one without a console window, signal exit status) and `src/desktop.rs` (browser opener, Windows drives, the page's exclusive listener, the machine's name, the interface prefixes, the firewall rule, file permissions and hard links, whether paths ignore case (`PATHS_IGNORE_CASE`), the command that moves a file over another). Store paths repo-relative with `/`.
- Beacon's own state lives in `~/.beacon/`. It never writes into a repo it indexes; `beacon bench` makes worktrees only from the suite's own copy of a repo.
- No real session-log content and no code from indexed repos goes into this repo; test fixtures are synthetic.
- No names of other real repos or tools (the maintainer's or anyone's) in source files: code, comments, tests, test strings, assets, `build.rs`, `Cargo.toml`. Use neutral names (`shop`, `shopapp`) and cite decisions by number. Docs may name them.
- Add a dependency in the change that first uses it.
- Every other repo on this machine is read-only: never create, install, check out or run anything inside one (docs/decisions/0003). The one exception: when the person asks you to set Beacon up for one of their repos, running `beacon init` and other `beacon` commands in it is that job (top of this file); still write nothing into it.
- Standing rule (the user, 2026-11-16): nothing moves into a repo Beacon tracks. No file is written, generated, copied or moved into one, by Beacon, by a session or by a builder: no checks, probes, fixtures, reports or tooling. The one exception is this repo, the project's own, which is tracked too and receives its code, tests and docs as usual.

## Documentation

- Project documentation goes in `docs/`, written in Markdown.
- When a change affects behaviour, setup or architecture, update the matching doc in `docs/` in the same commit, not at the end of a session.
- Record significant design decisions in `docs/decisions/`, one file per decision named `NNNN-short-title.md`, starting from `0000-template.md`.
- Keep this file short. It holds rules and pointers only. Explanations and reference material go in a doc under `docs/` (a new file if none fits); add that doc to [docs/README.md](docs/README.md) and add a row to the map below that says when to read it.

Read the doc that matches the task before changing code:

| Doc | Read it when |
| --- | --- |
| [docs/handoff.md](docs/handoff.md) | Starting a session that develops Beacon (current state, next steps, open questions); not needed to install Beacon |
| [docs/build-plan.md](docs/build-plan.md) | Choosing what to build next, or finishing a wave (update its status) |
| [docs/architecture.md](docs/architecture.md) | Changing a module, the transcript rules, or what is stored where |
| [docs/development.md](docs/development.md) | Starting a wave, briefing a builder, running the checks on Linux, running the page checks (`tests/page/`), writing docs and decisions with a change, or cleaning up what a run left (where temporary things go and who removes them) |
| [docs/adding-a-language.md](docs/adding-a-language.md) | Adding a language or changing what an extractor reads (symbols, imports and uses, the language's format number, the tests to add) |
| [docs/benchmark.md](docs/benchmark.md) | Running `beacon baseline` or `beacon bench`, or adding or validating a benchmark task |
| [docs/profile.md](docs/profile.md) | Writing or changing a repo's profile, or changing how modules, exclusions or budgets are read |
| [docs/ui.md](docs/ui.md) | Changing the repo list, `beacon repo`, paused or ignored repos, or the page from `beacon ui` and its access rules |
| [docs/install.md](docs/install.md) | Installing Beacon or setting it up for a repo (also when a person asks you to), or changing what `beacon init` or `beacon doctor` do |
| [docs/upgrading.md](docs/upgrading.md) | Installing a new build for an existing user, or making a change that an upgrade must handle (a state file step, an index format change, new hook entries); raise the Cargo version at each install and add the version's section |
| [docs/layout.md](docs/layout.md) | Looking for which file holds what, or adding, moving or removing a source or test file (add its line there) |
| [docs/decisions/](docs/decisions/) | Before reversing an earlier choice: 0001 stack, 0002 Windows and Linux, 0003 other repos read-only, 0004 plan changes from the baseline, 0005 index store, 0006 daemon transport, 0007 what the indexer stores, 0008 locate ranking and pointers, 0009 no on/off comparisons, 0010 MCP by hand and the state file, 0011 docs layer, 0012 run output trimming, 0013 profile and modules, 0014 index cleanup, 0015 notes, 0016 hooks, 0017 schema, 0018 packs and cards, 0019 impact, 0020 session dedup, 0021 init and doctor, 0022 task packs, 0023 large untracked folders, 0024 speed of the hot paths, 0025 index size, 0026 read several targets, 0027 repo list and states, 0028 browser UI, 0029 multi-word ranking, 0030 stats read state.db on the side, 0031 function index and symbol graph, 0032 impact of the uncommitted change, 0033 pre-tool hook (notes and subagent briefs), 0034 misses report, 0035 graph in 3D, 0036 Rust symbols, 0037 Python symbols, 0038 Shell symbols, 0039 daemon outlives sessions and stable page, 0040 PHP symbols, 0041 imports and uses for more languages, 0042 the CLAUDE.md section `init` offers, 0043 the page read-only on the LAN, 0044 answer for the caller's worktree, 0045 lenient answers (unknown module names, the MCP answer cap, schema discovery, a handoff's module), 0046 the ranking score and the ledger's hook line, 0047 the untracked walk only after writes, 0048 the read gate, 0049 the hook's start-up, 0050 JSON output for Dashboard, 0051 uses through this and super, 0052 the new page, 0053 the upgrade command, 0054 Taskapp's look for the page, 0055 the kept `impact --changed` answers, 0056 ranking diagnostics (why the file touched next was not first), 0057 the notice of a newer release, 0058 change counters per worktree, 0059 ranking steps measured and not adopted, 0060 refresh off the store lock, 0061 a score bonus for files holding every term (file coverage), 0062 answers on read-only connections, 0063 Rust's `Type::item` in the symbol graph, 0064 failure kinds in the ledger, the daily misses report and 90 days of hook rows, 0065 page speed (what the page's answers keep), 0066 test folders removed at a test's end, 0067 index format per language, 0068 the read gate's ranged reads and repeats without an outline, 0069 uses through self in Rust, Python and PHP, 0070 inherited methods (bases of classes and traits), 0071 one integration test binary, 0072 import lines cover no names, 0073 docs: a named file first, 0074 pointer bodies cut to 160 characters, 0075 no occurrences tool (measured), 0076 read by symbol name, 0077 logs folders from the hooks, 0078 TypeScript inherited methods, 0079 the occurrences tool, 0080 the card map (the board), 0081 Recent work, heat and agents miss this on the board, 0082 TypeScript uses by scope, destructured modules and calls through an instance, 0083 safer answers (impact by text when nothing resolves, look-alikes in locate, a recorded write ends the refresh window), 0084 a note before the agent stops (users and tests of its change it has not dealt with, once per agent), 0085 failed shell commands are recorded too |

## Session handoff (sessions developing Beacon)

`docs/handoff.md` is the running log that lets any session developing Beacon pick up where the last one stopped. A session that only installs Beacon or sets it up for a repo neither reads nor updates it.

- **At the start of a session:** read `docs/handoff.md` before doing anything else.
- **During a session:** update it as work happens, not only at the end, so an interrupted session still leaves an accurate record.
- **At the end of a session:** make sure it reflects the final state, including anything half-finished.

Keep these sections current:

1. **Current state:** what works, what's broken, and what's in progress right now.
2. **Next steps:** the concrete tasks to do next, in order.
3. **Open questions:** decisions waiting on the user, blockers, and unknowns.
4. **Session log:** newest entry first, one entry per session, dated `YYYY-MM-DD`. Each entry lists what was done, what was decided and why, and which files changed.

Rewrite the first three sections so they always describe the present. Only add to the session log; don't rewrite past entries.

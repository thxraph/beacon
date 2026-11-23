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
- One test: `cargo test <test name>` (for example `cargo test help_lists_every_command`); one test file: `cargo test --test cli`
- Format check: `cargo fmt --check`
- Lint: `cargo clippy --all-targets -- -D warnings`

A change is done when the format check, the lint and the tests pass on Windows and on Linux.

## Rules for this repo

- Work on `dev`. Branch from `dev` and merge back into `dev`; never commit to `main`.
- Push `dev` to `origin` after every commit or merge on it, without asking (standing instruction of the user, 2026-11-16: "always push to dev automatically"). Builders do not push their branches; only `dev` is pushed. `main` is merged or pushed only when the user asks.
- Run `cargo clean` after any successful build, in the main checkout and in every worktree, once its output has been used (standing instruction of the user, 2026-11-21, after 97 GB of `target/` had piled up). A sequence that uses one build several times (checks, then the release binary for the page checks and the install) cleans at its end. See [docs/development.md](docs/development.md#cleaning-up).
- Beacon must build and pass its tests on Windows and Linux. Keep OS-specific code out of everything except the socket and daemon-start modules (`src/ipc.rs` and `src/daemon/spawn.rs`, added in M1) `src/bench.rs` (shell helper), `src/run.rs` (program lookup, signal exit status) and `src/desktop.rs` (browser opener, Windows drives, the page's exclusive listener, the machine's name, the interface prefixes, the firewall rule, file permissions and hard links). Store paths repo-relative with `/`.
- Beacon's own state lives in `~/.beacon/`. It never writes into a repo it indexes; `beacon bench` makes worktrees only from the suite's own copy of a repo.
- No real session-log content and no code from indexed repos goes into this repo; test fixtures are synthetic.
- Add a dependency in the change that first uses it.
- Every other repo on this machine (monorepo and the rest) is read-only: never create, install, check out or run anything inside one (docs/decisions/0003).
- Standing rule (the user, 2026-11-16): nothing moves into a repo Beacon tracks. No file is written, generated, copied or moved into one, by Beacon, by a session or by a builder: no checks, probes, fixtures, reports or tooling. The one exception is this repo, the project's own, which is tracked too and receives its code, tests and docs as usual.

## Documentation

- Project documentation goes in `docs/`, written in Markdown.
- When a change affects behaviour, setup or architecture, update the matching doc in `docs/` in the same commit, not at the end of a session.
- Record significant design decisions in `docs/decisions/`, one file per decision named `NNNN-short-title.md`, starting from `0000-template.md`.
- Keep this file short. It holds rules and pointers only. Explanations and reference material go in a doc under `docs/` (a new file if none fits); add that doc to [docs/README.md](docs/README.md) and add a row to the map below that says when to read it.

Read the doc that matches the task before changing code:

| Doc | Read it when |
| --- | --- |
| [docs/handoff.md](docs/handoff.md) | Starting any session (current state, next steps, open questions) |
| [docs/build-plan.md](docs/build-plan.md) | Choosing what to build next, or finishing a wave (update its status) |
| [docs/architecture.md](docs/architecture.md) | Changing a module, the transcript rules, or what is stored where |
| [docs/development.md](docs/development.md) | Starting a wave, briefing a builder, running the checks on Linux, running the page checks (`tests/page/`), or cleaning up what a run left (where temporary things go and who removes them) |
| [docs/benchmark.md](docs/benchmark.md) | Running `beacon baseline` or `beacon bench`, or adding or validating a benchmark task |
| [docs/profile.md](docs/profile.md) | Writing or changing a repo's profile, or changing how modules, exclusions or budgets are read |
| [docs/ui.md](docs/ui.md) | Changing the repo list, `beacon repo`, paused or ignored repos, or the page from `beacon ui` and its access rules |
| [docs/install.md](docs/install.md) | Setting Beacon up for a repo or changing what `beacon init` or `beacon doctor` do |
| [docs/upgrading.md](docs/upgrading.md) | Installing a new build for an existing user, or making a change that an upgrade must handle (a state file step, an index format change, new hook entries); raise the Cargo version at each install and add the version's section |
| [docs/decisions/](docs/decisions/) | Before reversing an earlier choice: 0001 stack, 0002 Windows and Linux, 0003 other repos read-only, 0004 plan changes from the baseline, 0005 index store, 0006 daemon transport, 0007 what the indexer stores, 0008 locate ranking and pointers, 0009 no on/off comparisons, 0010 MCP by hand and the state file, 0011 docs layer, 0012 run output trimming, 0013 profile and modules, 0014 index cleanup, 0015 notes, 0016 hooks, 0017 schema, 0018 packs and cards, 0019 impact, 0020 session dedup, 0021 init and doctor, 0022 task packs, 0023 large untracked folders, 0024 speed of the hot paths, 0025 index size, 0026 read several targets, 0027 repo list and states, 0028 browser UI, 0029 multi-word ranking, 0030 stats read state.db on the side, 0031 function index and symbol graph, 0032 impact of the uncommitted change, 0033 pre-tool hook (notes and subagent briefs), 0034 misses report, 0035 graph in 3D, 0036 Rust symbols, 0037 Python symbols, 0038 Shell symbols, 0039 daemon outlives sessions and stable page, 0040 PHP symbols, 0041 imports and uses for more languages, 0042 the CLAUDE.md section `init` offers, 0043 the page read-only on the LAN, 0044 answer for the caller's worktree, 0045 lenient answers (unknown module names, the MCP answer cap, schema discovery, a handoff's module), 0046 the ranking score and the ledger's hook line, 0047 the untracked walk only after writes, 0048 the read gate, 0049 the hook's start-up, 0050 JSON output for Dashboard, 0051 uses through this and super |

## Session handoff

`docs/handoff.md` is the running log that lets any session pick up where the last one stopped.

- **At the start of a session:** read `docs/handoff.md` before doing anything else.
- **During a session:** update it as work happens, not only at the end, so an interrupted session still leaves an accurate record.
- **At the end of a session:** make sure it reflects the final state, including anything half-finished.

Keep these sections current:

1. **Current state:** what works, what's broken, and what's in progress right now.
2. **Next steps:** the concrete tasks to do next, in order.
3. **Open questions:** decisions waiting on the user, blockers, and unknowns.
4. **Session log:** newest entry first, one entry per session, dated `YYYY-MM-DD`. Each entry lists what was done, what was decided and why, and which files changed.

Rewrite the first three sections so they always describe the present. Only add to the session log; don't rewrite past entries.

## Layout

- `src/cli.rs`: the clap command definitions. Every tool the agent gets also has a command here.
- `src/main.rs`: dispatch of every command.
- `src/filekind.rs`: classifies a path as code, test, docs, config, migration, generated or other.
- `src/transcript.rs`: summarises one Claude Code session transcript into token, tool and read figures.
- `src/baseline.rs`: finds transcripts in logs folders, aggregates them and writes the baseline report.
- `src/misses.rs`: `beacon misses`: from the session logs, the repo list and the index (read-only), what sessions in tracked repos did around Beacon; the report and its JSON; each `locate` call with its logged answer and the file touched next, for the ranking score.
- `src/ranking.rs`: `beacon misses --ranking`: each logged `locate` answer and a read-only replay of its query, scored against the file the session touched next (rank 1, top 3, top 5, MRR), per repo; text and JSON, no file written.
- `src/report.rs`: Markdown table, number and byte-size formatting, the ISO time, percentile helpers and the JSON accessors shared by the reports and `beacon stats`.
- `src/rules.rs`: the rules the hooks and `beacon misses` share: what counts as a search for one plain name and as a whole read of one file, the options that take a value per search command, shell words with their `cd` targets, Git Bash paths, and the limits (name length, 16 KB, 5 definitions).
- `src/bench.rs`: runs a bench suite's tasks through headless Claude Code in throwaway worktrees and writes the results and report.
- `src/home.rs`: Beacon's state folder: `BEACON_HOME` (an absolute path, else an error) or `~/.beacon`.
- `src/ipc.rs`: the daemon's local socket name per Beacon home, and listen and connect through `interprocess`.
- `src/daemon/mod.rs`: the daemon: single instance, one thread per connection, newline-delimited JSON, `ping` and `shutdown`.
- `src/daemon/spawn.rs`: starts `beacon daemon` as a detached process; on Windows outside the caller's job (breakaway, else through WMI), inside it only when both fail.
- `src/trace.rs`: the daemon's per-request timing lines (`BEACON_TRACE=1`).
- `src/client.rs`: connects to the home's daemon, starting it or replacing an older build first.
- `examples/daemon_client.rs`: a short-lived client that `tests/daemon.rs` runs; with `--wait`, it waits on stdin before and after, so a test can put it in a job.
- `tests/daemon.rs`: daemon lifecycle, protocol and client tests.
- `src/git.rs`: finds a worktree and reads its index entries, working-tree changes and blobs through `gix`, read-only.
- `src/store/mod.rs`: the SQLite index database (schema, open, each worktree's effective path to blob view).
- `src/store/sync.rs`: brings one worktree's view and the blob table up to date with git in one transaction.
- `src/store/prune.rs`: removes worktrees whose folder is gone and blobs no view references, with what was derived from them.
- `src/taskpack.rs`: task packs in the state file, served per worktree, and proposals from the hooks' touch log.
- `src/index/mod.rs`: indexes a worktree's not-yet-indexed blobs in parallel and writes symbols, import edges and full-text rows.
- `src/index/ts.rs`: symbols and import specifiers for TypeScript, TSX and JavaScript.
- `src/index/sql.rs`: symbols for SQL `CREATE` statements.
- `src/index/rust.rs`: symbols for Rust items, inline modules' items and `impl` and `trait` items.
- `src/index/rust_uses.rs`: a Rust blob's imports and uses: `use` trees, `mod name;`, paths written in items, `pub use` exports, what each item refers to, `#[cfg(test)]` items.
- `src/index/shell.rs`: symbols for shell scripts (`.sh`, `.bash`): function definitions.
- `src/index/python.rs`: symbols for Python: functions, classes, methods and nested classes.
- `src/index/python_uses.rs`: a Python blob's imports and uses: `import` and `from` statements, file-level imports as re-exports, attribute chains on imported modules, what each function, class and method refers to.
- `src/index/php.rs`: symbols for PHP: functions, classes, interfaces, traits, enums and their methods.
- `src/index/php_uses.rs`: a PHP blob's imports and uses: `use` statements, every class, function and constant name resolved to its fully qualified specifier against the namespace, literal `require`/`include` paths, and its declarations as exports.
- `src/hook.rs`: `beacon hook session-start`, `post-tool` and `pre-tool`, run by Claude Code hooks: hands over the handoff, logs touched paths and sizes, asks a running daemon for a note or a subagent brief, and tells it the folder each call of Beacon's tools comes from; what the hooks saw, with sessions split by the repo list, for `beacon ledger` and `stats.activity`.
- `src/caller.rs`: the daemon's `caller` (decision 0044): the calls of Beacon's tools the pre-tool hook announced with the caller's worktree, kept in memory by tool-use id and paired with the MCP process's forward by that id, else by session, tool and input hash; absolute paths in another worktree of the repo; paths relative to a parent session folder (decision 0045).
- `tests/caller.rs`: answers for the caller's worktree: the pre-tool hook and the MCP process against a real daemon, linked worktrees, pairing by id, two agents with the same input, a call that never arrived, the fallback without ids, a paused repo, after a clear, absolute and mixed targets, share paths, the trace.
- `src/hint.rs`: the daemon's `hint` and `brief`: notes beside searches and whole reads (a file's largest symbols, from the worktree holding it) with their per-session caps, and the subagent brief behind the hook and `beacon brief`.
- `tests/hook.rs`: the hook commands fed synthetic hook inputs (the pre-tool hook against a real or stand-in daemon; the read gate's whole and repeat reads per agent, after edits and clears, and where it never applies; the outline in new and nested worktrees), `beacon brief`, and the hook part of `beacon ledger`.
- `src/init.rs`: `beacon init`: proposes and writes a profile, indexes, installs the MCP server and hooks after asking, then asks about the CLAUDE.md section.
- `src/settings.rs`: Beacon's entries in Claude Code's user settings (`.claude.json`, `settings.json`): paths, install, uninstall, recognition; the checked temp-file-and-rename write.
- `src/claude_md.rs`: Beacon's section in the user's `<claude dir>/CLAUDE.md`: finding it (markers, a hand-written copy), the questions to add, update or remove it, `doctor`'s state.
- `src/doctor.rs`: `beacon doctor`: one `ok` or `PROBLEM` line per check, changes nothing.
- `src/agents.rs`: Claude Code agent definitions (project and user `.claude/agents`), read by one parser, telling whether a subagent can call Beacon's tools; used by the pre-tool hook (no brief) and `doctor`.
- `tests/agents.rs`: the hook's skipped brief and doctor's line against synthetic definitions in a temp repo and a temp claude dir.
- `src/registry.rs`: `<home>/repos.toml`, the list of tracked repos: states, the unlisted policy, comment-keeping atomic writes.
- `src/repo.rs`: the `repo.*` daemon methods behind `beacon repo` and the page, and their text for the command line.
- `tests/repo.rs`: paused and ignored repos through the daemon, hooks and MCP; each `beacon repo` subcommand; caches after forget and remove.
- `src/ui.rs`: `beacon ui`: the daemon's own HTTP listener on every address, IPv6 and IPv4 (one request per connection; header, time and LAN connection limits), its access rules, the read-only method list for the LAN, the page's API (`daemon`, `fs.list`), and the port and token remembered in `<home>/ui.json` and served again at every daemon start.
- `src/stats.rs`: the `stats.*` daemon methods behind `beacon stats` and the page's statistics tabs, and their text.
- `tests/stats.rs`: the `stats.*` methods against synthetic `state.db` rows, an index, baseline reports and bench results; `beacon stats`.
- `src/desktop.rs`: opens the default browser, lists Windows drives, writes a file readable by the user only, binds the page's listener exclusively, the machine's name, its interfaces' addresses and prefixes, the firewall rule `doctor` looks for, and a file's hard-link count (OS-specific).
- `assets/ui/`: the page: `index.html`, `app.css`, `app.js`, `favicon.svg`, embedded in the binary.
- `assets/ui/graph.js`: the page's Graph tab: the `graph.*` answers drawn as SVG (layered module graph, a module's files in groups packed to the canvas, three-column file and symbol views) beside lists, each level's 3D scene with the `2D | 3D` switch, the repo map (3D only) and its impact and changed overlays.
- `assets/ui/graph3d.js`: the Graph tab's 3D renderer in hand-written WebGL2: draws a scene it is handed (spheres, curved edges with pulses, shells, rings, labels), restyles it, orbit, zoom, picking of nodes, shells and names, the keyboard; knows nothing of the levels.
- `tests/ui.rs`: the page and API over raw HTTP: access rules, headers, one full flow, `beacon ui --no-open`, the address kept across daemon restarts, a LAN peer read-only, every method in one of the two lists, the listener's limits, the port shared with nothing, `doctor`'s LAN line.
- `tests/page/`: the page checks in headless Edge (Node 22, not `cargo test`): `run.js` (the runner), `checks.js`, `lib.js` (scratch home, driver), `gen.js` (synthetic repos), `speed/` (figures only).
- `tests/init.rs`: profile proposals, install, update, uninstall, the CLAUDE.md section and `doctor`, against temp homes and temp Claude folders.
- `src/index/md.rs`: splits Markdown into sections by ATX heading, skipping fenced code.
- `src/docs.rs`: `locate --kind docs` over Markdown sections, and the section lookups `read` uses.
- `tests/index.rs`: symbol extraction golden tests and indexing tests against throwaway git repos.
- `tests/index_size.rs`: ignored; builds a generated corpus and prints the index file's size per table and the text stage's times.
- `src/budget.rs`: the token estimate (bytes / 4), the default answer budget, and the budget cut shared by the answers.
- `src/pointer.rs`: formats and parses the pointer line `path:start-end  signature  # doc  [hash7]`.
- `src/locate.rs`: ranked pointers for a query from one worktree's view, cut to the budget; a `module` that names no module read as a folder, a close module or the whole repo.
- `src/fulltext.rs`: the text stage's 30 best blobs: trigram candidates read, checked and ordered by their matching lines.
- `src/read.rs`: the source lines for one or several pointers, paths or symbols, following stale pointers to the moved symbol.
- `src/served.rs`: session dedup: the line ranges `read` sent each session, in the daemon's memory, and `forget`.
- `src/gate.rs`: the read gate (decision 0048): what each agent of each session read of each large indexed file and which reads were held back, per file version, in the daemon's memory.
- `src/ops.rs`: the daemon's handler: `index`, `status` and the six tools (`locate`, `read`, `pack`, `note`, `schema`, `impact`), with the refresh window, each worktree's profile and modules kept in memory, and the ledger row per call.
- `src/profile.rs`: the per-repo profile: lookup, parsing, exclusions and the default budget.
- `src/modules.rs`: modules from a worktree's view through the `directory`, `manifest` and `workspaces` adapters; a name read as a folder, a module's folder, and the one module named close to a name.
- `src/impact.rs`: `impact`: the import graph from stored import edges (kept per worktree in the daemon), the importers and tests of a file, and the users and tests of a symbol.
- `src/imports/mod.rs`: the languages with imports and uses (`Imports`) and the per-language resolver the import graph calls (decision 0041); `imports/ts.rs` (workspace packages, tsconfig aliases, then `impact::resolve`) and `imports/rust.rs` (module paths through the file layout, crate roots and the Cargo workspace), `imports/python.rs` (module paths through the package roots: `__init__.py` chains, `src/`, the roots build configs declare, namespace packages) and `imports/php.rs` (Composer PSR-4 and PSR-0 maps, the names the PHP files declare, include paths).
- `src/impact/changed.rs`: `impact --changed`: the symbols the working tree changed, added or removed against `HEAD`, their users, and the tests to run.
- `src/tsconfig.rs`: the `paths` and `baseUrl` of the view's `tsconfig.json` and `jsconfig.json` files (with `extends`), and the specifiers they resolve for the import graph.
- `src/index/uses.rs`: a blob's import bindings, exports, what each symbol uses and its test-code symbols, and their one-row encoding (the same forms for every language with imports).
- `src/symgraph.rs`: the symbol graph of a worktree's view, resolved through bindings and re-exports, and the cache that keeps the graphs of four worktrees.
- `src/graph.rs`: the `graph.*` daemon methods behind `beacon graph` and the page's graph, and their text.
- `tests/graph.rs`: resolution, the graph following edits and worktrees, the cache, each `graph.*` method, the CLI, and the build, `graph.map` and `impact --changed` timings (ignored).
- `tests/impact.rs`: specifier resolution, tsconfig path aliases, impact for files and symbols, the budget cut, `impact --changed`, the CLI, and a small TypeScript repo's answers pinned whole.
- `tests/profile.rs`: profile lookup, the adapters, `locate --module`, picked modules, exclusions, and the daemon following profile edits.
- `tests/locate.rs`: in-process `locate` and `read` tests against throwaway git repos.
- `tests/ops.rs`: the daemon's methods through the daemon and the CLI, the caches following every change, and the 3,000-file timing (ignored).
- `tests/walk.rs`: the walk for untracked files only after writes (decision 0047): after a recorded write, after a shell call, by age, after the git index changed, `read`'s walk and retry, a write in another worktree.
- `src/mcp.rs`: `beacon serve --mcp`, the hand-written stdio MCP server that forwards the six tools to the daemon, with a `cap` on every call's budget for Claude Code's limit (`MAX_MCP_OUTPUT_TOKENS`) and a last-resort cut.
- `assets/routing-rule.md`: the routing rule the MCP server sends as its `instructions`.
- `assets/claude-md-section.md`: the section `beacon init` offers for the user's `CLAUDE.md` (decision 0042), written between `<!-- beacon:start -->` and `<!-- beacon:end -->`.
- `src/state.rs`: `<home>/state.db`, the versioned file that is never dropped, holding the ledger, notes, the hooks' touch log and task packs; `beacon ledger`'s report.
- `tests/mcp.rs`: the MCP process over stdin and stdout, the ledger, and the start-up timing (ignored).
- `tests/served.rs`: session dedup through the daemon, the session-start hook and the MCP process.
- `src/note.rs`: notes (decisions, dead ends, handoffs) in `state.db` per repo and branch; the resume block.
- `tests/note.rs`: notes in-process against temp repos, and through the CLI.
- `src/pack.rs`: `beacon pack`: the module list, a module's pack, its interface card, and hand-written contract cards.
- `tests/pack.rs`: packs, cards and the module list in-process, through the CLI and MCP, and the 5,000-file timing (ignored).
- `tests/fixtures/`: synthetic TypeScript, TSX, SQL and Markdown samples for the golden tests (`uses.ts`, `uses.tsx`: every binding, export and use form; `this_uses.ts`: uses through `this`, `super` and a class's name).
- `tests/fixtures/sample.rs`: the synthetic Rust sample for the Rust golden test (every item kind, `impl`, `trait`, nested modules).
- `tests/fixtures/uses.rs`: the synthetic Rust module of the Rust imports and uses golden test (every `use` form, `mod`, `extern crate`, paths, macros, `#[cfg(test)]`).
- `tests/fixtures/uses.php`: the synthetic PHP file of the PHP imports and uses golden test (every `use` form, names in every position, includes, declarations).
- `tests/php_imports.rs`: PHP imports and uses on synthetic Composer repos: extraction, resolution (PSR-4, PSR-0, declared names, includes, a monorepo, vendor), the symbol graph, `impact` of a file, a class, a method and `--changed`, the `graph.*` methods, the `run:` line, PHP beside TypeScript, and the build timing (ignored).
- `tests/rust_imports.rs`: Rust imports and uses on synthetic Cargo workspaces: resolution, the symbol graph, `impact` of a file, a symbol and `--changed`, the `graph.*` methods, a pack, TypeScript beside Rust (a name both define, the `run:` line), and the fifth audit's cases.
- `tests/fixtures/sample.sh`: the synthetic shell script of the Shell golden test (both definition forms, docs, heredoc, `case`, nested functions).
- `tests/fixtures/sample.py`: the synthetic Python sample for the Python golden test.
- `tests/fixtures/uses.py`: the synthetic Python sample of every import and use form, for `tests/python_imports.rs`.
- `tests/python_imports.rs`: Python imports and uses: the golden extraction, locals, globs, resolution (flat, `src/` and declared layouts, relative imports, namespace packages, the standard library), the symbol graph, `impact` of a file, a symbol and `--changed`, the `graph.*` methods, the `run:` line, and Python beside TypeScript and Rust.
- `tests/fixtures/sample.php`: the synthetic PHP sample for the PHP golden test (inline HTML, namespace, every class-like, each visibility, a closure, an anonymous class, a syntax error).
- `tests/docs.rs`: Markdown splitter golden tests, docs ranking and `read` of sections.
- `src/run.rs`: `beacon run`: runs a command (with `--timeout`, ended with what it started after that long), logs its full output under `logs/` and prints a view trimmed to the budget, or with `--json` the result with the runner's summary line.
- `src/json.rs`: the `--json` answers of Dashboard's contract v1 (decision 0050): the envelope with `"v": 1`, the error codes, the time format and `--since`.
- `build.rs`: embeds the git commit the binary is built from (`beacon --version`, `status --json`).
- `tests/json.rs`: `status` (also with a repo list that does not parse), `impact --changed` (pinned, `--base`, renames, each cap alone, every listed test in `run`, a file not read, errors), `note --list` and `ledger` as JSON through the binary, an argument that is not Unicode, and the ignored 50-file timing.
- `examples/run_fixture.rs`: a command with chosen output, failure lines, colour and exit status that `tests/run.rs` runs; it can start a sleeping child and write its pid.
- `tests/run.rs`: `beacon run` tests, with `--json` and `--timeout`.
- `tests/fixtures/run/`: hand-written synthetic outputs of vitest, jest, cargo test and pytest for the per-test `failures` of `run --json`.
- `examples/fake_agent.rs`: a stand-in for `claude` that `tests/bench.rs` runs.
- `tests/common/mod.rs`: helpers the test files share: `exe`, `spawn_copy`, `beacon`, `hook` (with `HOOK_WAIT`), `git`, `write`, `folder`, `init`, `repo`, `open_store`, `stdout`, `stop` and the daemon `Guard`.
- `tests/cli.rs`: tests that run the built binary, and the files `build.rs` watches (it includes `build.rs` as a module).
- `src/lib.rs`: the library crate's module list; `src/main.rs` and the tests use Beacon through it.
- `tests/baseline.rs`: `beacon baseline` on synthetic session logs.
- `tests/misses.rs`: `beacon misses` on synthetic logs and repos indexed in a temp home: each rule's counted and not-counted cases, `--repo`, `--days`, the report and JSON; `--ranking`: rank 1, rank 3, missing, a repeat, the calls skipped, its JSON and text, and replays writing nothing.
- `tests/bench.rs`: `beacon bench` with the stand-in agent, on a throwaway suite.
- `tests/store.rs`: sync tests against throwaway git repos.
- `tests/speed.rs`: ignored timing tests that print the daemon's trace on two generated repos.
- `tests/prune.rs`: prune tests against throwaway git repos.
- `src/schema.rs`: `schema`: a statement scanner over the profile's schema dump, or without one a dump or the SQL migrations found in the view (version order, down sections and files left out), the dump rule `init` shares, the parsed tables kept in memory per worktree and blobs, and the three kinds of answer.
- `tests/schema.rs`: schema golden tests on synthetic dumps, the budget cut, the daemon and CLI, and the parse timing (ignored).
- `tests/lenient.rs`: decision 0045 on throwaway repos: `locate --module` and `pack` with names that are no module, the MCP answer cap with and without `MAX_MCP_OUTPUT_TOKENS`, schema discovery from migrations and dumps, a handoff given a module, and one test per seventh-audit finding (L1 to L13).
- `tests/fixtures/schema/`: a synthetic pg_dump-style dump and a hand-written schema file.

# Layout

Which file holds what: a line for every Rust source, test and example file and every folder of test fixtures; the page's files and the assets under the line of their folder where they share one. Grouped by area. Add a line when you add a file, and move or remove it when the file moves or goes; `tests/it/docs_layout.rs` checks that the list is complete.

## Commands and dispatch

- `src/cli.rs`: the clap command definitions. Every tool the agent gets also has a command here.
- `src/main.rs`: dispatch of every command.
- `src/lib.rs`: the library crate's module list; `src/main.rs` and the tests use Beacon through it.
- `src/home.rs`: Beacon's state folder: `BEACON_HOME` (an absolute path, else an error) or `~/.beacon`; the guard that refuses a build under `target/` the user's own home (decision 0053).
- `src/json.rs`: the `--json` answers of Dashboard's contract v1 (decision 0050): the envelope with `"v": 1`, the error codes, the time format and `--since`.

### Tests

- `tests/it/cli.rs`: tests that run the built binary, the files `build.rs` watches (it includes `build.rs` as a module), and the shared test folders' removal and sweep (decision 0066).
- `tests/it/json.rs`: `status` (also with a repo list that does not parse), `impact --changed` (pinned, `--base`, renames, each cap alone, every listed test in `run`, a file not read, errors), `note --list` and `ledger` as JSON through the binary, an argument that is not Unicode, and the ignored 50-file timing.

## Daemon and transport

- `src/ipc.rs`: the daemon's local socket name per Beacon home, and listen and connect through `interprocess`.
- `src/daemon/mod.rs`: the daemon: single instance, one thread per connection, newline-delimited JSON, `ping` and `shutdown`.
- `src/daemon/spawn.rs`: starts `beacon daemon` as a detached process; on Windows outside the caller's job (breakaway, else through WMI), inside it only when both fail.
- `src/client.rs`: connects to the home's daemon, starting it or replacing an older build first (in the user's own home only from the same program file); stops it.
- `src/ops.rs`: the daemon's handler: `index`, `status` and the seven tools (`locate`, `read`, `pack`, `note`, `schema`, `impact`, `occurrences`), with the refresh window, the refresh that holds the store's lock only for its writes, one at a time per worktree (decision 0060), the answers on snapshots of read connections without the lock, keeping what they work out only for the state they read (decision 0062), the background thread that walks for untracked files and prunes after the answers, each worktree's profile and modules kept in memory, and the ledger row per call.
- `src/trace.rs`: the daemon's per-request timing lines: written for every request of 250 ms or more, and for every request with `BEACON_TRACE=1`.

### Tests

- `examples/daemon_client.rs`: a short-lived client that `tests/it/daemon.rs` runs; with `--wait`, it waits on stdin before and after, so a test can put it in a job.
- `tests/it/daemon.rs`: daemon lifecycle, protocol and client tests.
- `tests/it/ops.rs`: the daemon's methods through the daemon and the CLI, the caches following every change, and the 3,000-file timing (ignored).
- `tests/it/speed.rs`: ignored timing tests that print the daemon's trace on generated repos, among them a repo's calls while another indexes from cold, a change of one language's format number, `occurrences`' times and answer sizes against grep's on 12,000 files, and `stats.recent` and `stats.heat` on 90 days of synthetic hook rows (decision 0081).

## Index store, state file and sync

- `src/git.rs`: finds a worktree and reads its index entries, working-tree changes and blobs through `gix`, read-only.
- `src/filekind.rs`: classifies a path as code, test, docs, config, migration, generated or other.
- `src/store/mod.rs`: the SQLite index database (schema, open, each worktree's effective path to blob view), what it keeps in memory (change counters, file lists, symbols), shared by the writer and the read-only snapshots answers run on (decision 0062).
- `src/store/sync.rs`: brings one worktree's view and the blob table up to date with git in one transaction, in three steps: a plan read from the store, a scan of git and the disk without it, and the write when the store still holds what the plan read.
- `src/store/prune.rs`: removes worktrees whose folder is gone and blobs no view references, with what was derived from them.
- `src/profile.rs`: the per-repo profile: lookup, parsing, exclusions and the default budget.
- `src/modules.rs`: modules from a worktree's view through the `directory`, `manifest` and `workspaces` adapters; a name read as a folder, a module's folder, and the one module named close to a name.
- `src/state.rs`: `<home>/state.db`, the versioned file that is never dropped, holding the ledger, notes, the hooks' touch log and task packs; `beacon ledger`'s report.
- `src/failure.rs`: the kind of a failed tool call, from its error, kept in its ledger row (decision 0064).

### Tests

- `tests/it/store.rs`: sync tests against throwaway git repos.
- `tests/it/failures.rs`: the failure kind each failed call gets in its ledger row, from the errors the daemon really returns, and `beacon ledger`'s table of them.
- `tests/it/prune.rs`: prune tests against throwaway git repos.
- `tests/it/walk.rs`: the walk for untracked files only after writes (decision 0047): after a recorded write, after a shell call, by age, after the git index changed, `read`'s walk and retry, a write in another worktree.
- `tests/it/profile.rs`: profile lookup, the adapters, `locate --module`, picked modules, exclusions, and the daemon following profile edits.

## Indexers per language

- `src/index/mod.rs`: indexes a worktree's not-yet-indexed blobs in parallel and writes symbols, import edges and full-text rows, in batches the daemon writes one lock at a time (`Run`); a content whose syntax tree is deeper than `MAX_DEPTH` gets its text row only.
- `src/index/ts.rs`: symbols and import specifiers for TypeScript, TSX and JavaScript.
- `src/index/sql.rs`: symbols for SQL `CREATE` statements.
- `src/index/rust.rs`: symbols for Rust items, inline modules' items and `impl` and `trait` items.
- `src/index/rust_uses.rs`: a Rust blob's imports and uses: `use` trees, `mod name;`, paths written in items, `pub use` exports, what each item refers to, `#[cfg(test)]` items.
- `src/index/shell.rs`: symbols for shell scripts (`.sh`, `.bash`): function definitions.
- `src/index/python.rs`: symbols for Python: functions, classes, methods and nested classes.
- `src/index/python_uses.rs`: a Python blob's imports and uses: `import` and `from` statements, file-level imports as re-exports, attribute chains on imported modules, what each function, class and method refers to.
- `src/index/php.rs`: symbols for PHP: functions, classes, interfaces, traits, enums and their methods.
- `src/index/php_uses.rs`: a PHP blob's imports and uses: `use` statements, every class, function and constant name resolved to its fully qualified specifier against the namespace, literal `require`/`include` paths, and its declarations as exports.
- `src/index/md.rs`: splits Markdown into sections by ATX heading, skipping fenced code.
- `src/index/uses.rs`: a blob's import bindings, exports, what each symbol uses and its test-code symbols, and their one-row encoding (the same forms for every language with imports).
- `src/index/check.rs`: the invariants of what every extractor returns (`index::check`), run after each extraction in debug builds.

### Tests

- `tests/it/index.rs`: symbol extraction golden tests and indexing tests against throwaway git repos.
- `tests/it/index_size.rs`: ignored; builds a generated corpus and prints the index file's size per table and the text stage's times.
- `tests/it/extractor_safety.rs`: every fixture through `index::check`, and each grammar's deep nesting at 3,000, 6,000 and 20,000 levels: no crash, linear time, the text row only (the depth limit); a new language adds its fixtures and deep cases here. Each extractor's output on `tests/fixtures/format/` pinned to its format number (decision 0067).

### Fixtures

- `tests/fixtures/`: synthetic TypeScript, TSX, SQL and Markdown samples for the golden tests (`uses.ts`, `uses.tsx`: every binding, export and use form; `this_uses.ts`: uses through `this`, `super` and a class's name).
- `tests/fixtures/inherited.ts` and `tests/fixtures/inherited.js`: the synthetic TypeScript and JavaScript modules of the bases and inherited members golden tests (bases of every form, inherited calls through `this`, `super` and the class's name, own fields and abstract methods, a base from a package, a global, a call and a class expression; decision 0078).
- `tests/fixtures/sample.rs`: the synthetic Rust sample for the Rust golden test (every item kind, `impl`, `trait`, nested modules).
- `tests/fixtures/uses.rs`: the synthetic Rust module of the Rust imports and uses golden test (every `use` form, `mod`, `extern crate`, paths, macros, `#[cfg(test)]`).
- `tests/fixtures/self_uses.rs`: the synthetic Rust module of the uses through `self` and `Self` golden test (decision 0069).
- `tests/fixtures/inherited.rs`: the synthetic Rust module of the traits-as-bases golden test (`impl Trait for Type` with and without items, trait bounds, paths, standard traits; decision 0070).
- `tests/fixtures/sample.py`: the synthetic Python sample for the Python golden test.
- `tests/fixtures/uses.py`: the synthetic Python sample of every import and use form, for `tests/it/python_imports.rs`.
- `tests/fixtures/self_uses.py`: the synthetic Python module of the uses through `self`, `cls`, `super()` and the class's name golden test (decision 0069).
- `tests/fixtures/inherited.py`: the synthetic Python module of the bases and inherited members golden test (bases of every form, calls of members a class does not declare, `super()`; decision 0070).
- `tests/fixtures/sample.php`: the synthetic PHP sample for the PHP golden test (inline HTML, namespace, every class-like, each visibility, a closure, an anonymous class, a syntax error).
- `tests/fixtures/uses.php`: the synthetic PHP file of the PHP imports and uses golden test (every `use` form, names in every position, includes, declarations).
- `tests/fixtures/self_uses.php`: the synthetic PHP file of the uses through `$this`, `self`, `static`, `parent` and the class's name golden test (decision 0069).
- `tests/fixtures/inherited.php`: the synthetic PHP file of the bases and inherited members golden test (`extends`, used traits, a trait using a trait, an enum using one; decision 0070).
- `tests/fixtures/sample.sh`: the synthetic shell script of the Shell golden test (both definition forms, docs, heredoc, `case`, nested functions).
- `tests/fixtures/md/`: synthetic Markdown files (`guide.md`, `plain.md`, `empty.md`) for the splitter and docs tests in `tests/it/docs.rs`.
- `tests/fixtures/format/`: copies of the language fixtures above, which no other test uses, whose extraction `tests/it/extractor_safety.rs` pins to each extractor's format number (decision 0067); they only grow, by the case an extractor change is about.
- `tests/fixtures/format/sample.rs`: the frozen copy of `tests/fixtures/sample.rs` for the Rust extractor's golden output.
- `tests/fixtures/format/uses.rs`: the frozen copy of `tests/fixtures/uses.rs` for the Rust extractor's golden output.
- `tests/fixtures/format/self_uses.rs`: the frozen copy of `tests/fixtures/self_uses.rs` for the Rust extractor's golden output.
- `tests/fixtures/format/inherited.rs`: the frozen copy of `tests/fixtures/inherited.rs` for the Rust extractor's golden output.
- `tests/fixtures/format/self_uses.py`: the frozen copy of `tests/fixtures/self_uses.py` for the Python extractor's golden output.
- `tests/fixtures/format/inherited.py`: the frozen copy of `tests/fixtures/inherited.py` for the Python extractor's golden output.
- `tests/fixtures/format/self_uses.php`: the frozen copy of `tests/fixtures/self_uses.php` for the PHP extractor's golden output.
- `tests/fixtures/format/inherited.php`: the frozen copy of `tests/fixtures/inherited.php` for the PHP extractor's golden output.
- `tests/fixtures/format/inherited.ts`: the frozen copy of `tests/fixtures/inherited.ts` for the TypeScript extractor's golden output.
- `tests/fixtures/format/inherited.js`: the frozen copy of `tests/fixtures/inherited.js` for the TypeScript extractor's golden output (JavaScript).
- `tests/fixtures/format/scopes.ts`: the TypeScript extractor's golden output for scopes, patterns destructured from a namespace and unused destructured names (decision 0082); written for this test alone, with no copy outside `format/`.

## Imports, symbol graph and impact

- `src/imports/mod.rs`: the languages with imports and uses (`Imports`) and the per-language resolver the import graph calls (decision 0041); `imports/ts.rs` (workspace packages, tsconfig aliases, then `impact::resolve`) and `imports/rust.rs` (module paths through the file layout, crate roots and the Cargo workspace), `imports/python.rs` (module paths through the package roots: `__init__.py` chains, `src/`, the roots build configs declare, namespace packages), `imports/php.rs` (Composer PSR-4 and PSR-0 maps, the names the PHP files declare, include paths) and `imports/outside.rs` (which unresolved specifiers name an outside package the `Cargo.toml` and `package.json` files declare, or Python's not in the standard library; decision 0080).
- `src/tsconfig.rs`: the `paths` and `baseUrl` of the view's `tsconfig.json` and `jsconfig.json` files (with `extends`), and the specifiers they resolve for the import graph.
- `src/symgraph.rs`: the symbol graph of a worktree's view, resolved through bindings and re-exports, and the cache that keeps the graphs of four worktrees.
- `src/impact.rs`: `impact`: the import graph from stored import edges (kept per worktree in the daemon), the importers and tests of a file, and the users and tests of a symbol.
- `src/impact/changed.rs`: `impact --changed`: the symbols the working tree changed, added or removed against `HEAD`, their users, and the tests to run.
- `src/graph.rs`: the `graph.*` daemon methods behind `beacon graph` and the page's graph, and their text.
- `src/board.rs`: `graph.board`, one level of the card map: grouping, folding, pills (outside packages among them), links, descriptions, front doors, test badges, the levels kept per view, and what changed against `HEAD`, the notes and what sessions did (heat, missed files, a session's edits; decision 0081) laid over them, and its text (decision 0080).
- `src/recent.rs`: what sessions did, for the card map: `stats.recent` (the sessions that edited a repo lately, with their handoff notes) and `stats.heat` (read and edit rows per path) from the hooks' `touch` rows, kept until the largest `touch.id` moves; the heat's steps; the newest misses report's `missed_files` per repo (decision 0081).
- `src/describe.rs`: the card map's descriptions from the source: a file's leading comment per language and a README's first paragraph, from the first 4 KB of the content the view holds, never from a `never_index` file, kept per content hash (decision 0080).

### Tests

- `tests/it/impact.rs`: specifier resolution, tsconfig path aliases, impact for files and symbols, the budget cut, `impact --changed`, the CLI, and a small TypeScript repo's answers pinned whole.
- `tests/it/graph.rs`: resolution, the graph following edits and worktrees, the cache, each `graph.*` method, the CLI, and the build, `graph.map` and `impact --changed` timings (ignored).
- `tests/it/board.rs`: `graph.board`: each level, a repo without modules, the single-folder collapse, the 60-card and 12-pill limits, descriptions, the front door, what changed after `reset --soft`, errors and empty states, the CLI's text and JSON; `stats.recent` and `stats.heat` on synthetic `touch` rows (a handoff joined, a subagent, a worktree edit, the window, kept until a new row) and the heat, a session's edits and the missed files on the cards, an old misses report without `missed_files` (decision 0081).
- `tests/it/rust_imports.rs`: Rust imports and uses on synthetic Cargo workspaces: resolution, the symbol graph, `impact` of a file, a symbol and `--changed`, the `graph.*` methods, a pack, TypeScript beside Rust (a name both define, the `run:` line), and the fifth audit's cases.
- `tests/it/python_imports.rs`: Python imports and uses: the golden extraction, locals, globs, resolution (flat, `src/` and declared layouts, relative imports, namespace packages, the standard library), the symbol graph, `impact` of a file, a symbol and `--changed`, the `graph.*` methods, the `run:` line, and Python beside TypeScript and Rust.
- `tests/it/php_imports.rs`: PHP imports and uses on synthetic Composer repos: extraction, resolution (PSR-4, PSR-0, declared names, includes, a monorepo, vendor), the symbol graph, `impact` of a file, a class, a method and `--changed`, the `graph.*` methods, the `run:` line, PHP beside TypeScript, and the build timing (ignored).

## Answers: locate, read, pack, schema, notes, run

- `src/budget.rs`: the token estimate (bytes / 4), the default answer budget, and the budget cut shared by the answers.
- `src/pointer.rs`: formats and parses the pointer line `path:start-end  signature  # doc  [hash7]`.
- `src/locate.rs`: ranked pointers for a query from one worktree's view, cut to the budget; a `module` that names no module read as a folder, a close module or the whole repo.
- `src/fulltext.rs`: the text stage's 30 best blobs: trigram candidates read, checked and ordered by their matching lines; and the set of blobs holding every term (decision 0061).
- `src/docs.rs`: `locate --kind docs` over Markdown sections, and the section lookups `read` uses.
- `src/read.rs`: the source lines for one or several pointers, paths or symbols, following stale pointers to the moved symbol.
- `src/occurrences.rs`: `occurrences`: every line holding a text or a regex in one worktree's view, the files the index skips included, from the text cache kept by blob hash; the layout per file, the budget cut and the JSON (decision 0079).
- `src/served.rs`: session dedup: the line ranges `read` sent each agent of each session and the `occurrences` answers each was given, in the daemon's memory, and `forget`.
- `src/pack.rs`: `beacon pack`: the module list, a module's pack, its interface card, and hand-written contract cards.
- `src/taskpack.rs`: task packs in the state file, served per worktree, and proposals from the hooks' touch log.
- `src/schema.rs`: `schema`: a statement scanner over the profile's schema dump, or without one a dump or the SQL migrations found in the view (version order, down sections and files left out), the dump rule `init` shares, the parsed tables kept in memory per worktree and blobs, and the three kinds of answer.
- `src/note.rs`: notes (decisions, dead ends, handoffs) in `state.db` per repo and branch; the resume block.
- `src/run.rs`: `beacon run`: runs a command (with `--timeout`, ended with what it started after that long), logs its full output under `logs/` and prints a view trimmed to the budget, or with `--json` the result with the runner's summary line; with `--from-log`, the same answer for a saved log.

### Tests

- `tests/it/locate.rs`: in-process `locate` and `read` tests against throwaway git repos.
- `tests/it/shop_ranks.rs`: which searches in words on an invented shop put test support aside, and which do not (decision 0029, 2027-01-01).
- `tests/it/docs.rs`: Markdown splitter golden tests, docs ranking and `read` of sections.
- `tests/it/served.rs`: session dedup through the daemon, the session-start hook and the MCP process.
- `tests/it/pack.rs`: packs, cards and the module list in-process, through the CLI and MCP, and the 5,000-file timing (ignored).
- `tests/it/schema.rs`: schema golden tests on synthetic dumps, the budget cut, the daemon and CLI, and the parse timing (ignored).
- `tests/it/note.rs`: notes in-process against temp repos, and through the CLI.
- `tests/it/occurrences.rs`: `occurrences` through the daemon and the CLI: each mode, `path`, `glob`, `case`, `context`, the budget and `all`, files the index skips, files the profile excludes, binary files, regex errors, the JSON, untracked files, another worktree and session dedup (the MCP side is in `tests/it/mcp.rs`).
- `tests/it/lenient.rs`: decision 0045 on throwaway repos: `locate --module` and `pack` with names that are no module, the MCP answer cap with and without `MAX_MCP_OUTPUT_TOKENS`, schema discovery from migrations and dumps, a handoff given a module, and one test per seventh-audit finding (L1 to L13).
- `tests/it/run.rs`: `beacon run` tests, with `--json` and `--timeout`.
- `examples/run_fixture.rs`: a command with chosen output, failure lines, colour and exit status that `tests/it/run.rs` runs; it can start a sleeping child and write its pid.

### Fixtures

- `tests/fixtures/schema/`: a synthetic pg_dump-style dump and a hand-written schema file.
- `tests/fixtures/run/`: hand-written synthetic outputs of vitest, jest, cargo test and pytest for the per-test `failures` of `run --json`, and of `dotnet test` and `dotnet build` for the failure rule.

## Hooks, MCP and agent rules

- `src/hook.rs`: `beacon hook session-start`, `post-tool`, `pre-tool` and `stop`, run by Claude Code hooks: hands over the handoff, appends a new logs root to `<home>/logs-roots.txt` (decision 0077), logs touched paths and sizes, asks a running daemon for a note or a subagent brief, and tells it the folder each call of Beacon's tools comes from, and before an agent stops asks it for the note of decision 0084; what the hooks saw, with sessions split by the repo list, for `beacon ledger` and `stats.activity`.
- `src/rules.rs`: the rules the hooks and `beacon misses` share: what counts as a search for one plain name and as a whole read of one file, the options that take a value per search command, shell words with their `cd` targets, Git Bash paths, and the limits (name length, 16 KB, 5 definitions).
- `src/hint.rs`: the daemon's `hint` and `brief`: notes beside searches and whole reads (a file's largest symbols, from the worktree holding it) with their per-session caps, and the subagent brief behind the hook and `beacon brief`.
- `src/stop.rs`: the daemon's `stop` (decision 0084): from the hooks' `touch` rows and `impact --changed`, the users and tests of what an agent changed that it has not dealt with, given once per session and agent.
- `src/gate.rs`: the read gate (decision 0048): what each agent of each session read of each large indexed file and which reads were held back, per file version, in the daemon's memory.
- `src/caller.rs`: the daemon's `caller` (decision 0044): the calls of Beacon's tools the pre-tool hook announced with the caller's worktree, kept in memory by tool-use id and paired with the MCP process's forward by that id, else by session, tool and input hash; absolute paths in another worktree of the repo; paths relative to a parent session folder (decision 0045).
- `src/agents.rs`: Claude Code agent definitions (project and user `.claude/agents`), read by one parser, telling whether a subagent can call Beacon's tools; used by the pre-tool hook (no brief) and `doctor`.
- `src/mcp.rs`: `beacon serve --mcp`, the hand-written stdio MCP server that forwards the seven tools to the daemon, offering only those that can work in the repo (`pack`, `schema`), with a `cap` on every call's budget for Claude Code's limit (`MAX_MCP_OUTPUT_TOKENS`) and a last-resort cut.
- `assets/routing-rule.md`: the routing rule the MCP server sends as its `instructions`, one line per tool so a tool left out takes its line with it.

### Tests

- `tests/it/hook.rs`: the hook commands fed synthetic hook inputs (the pre-tool hook against a real or stand-in daemon; the read gate's whole and repeat reads per agent, after edits and clears, and where it never applies; the outline in new and nested worktrees), `beacon brief`, and the hook part of `beacon ledger`.
- `tests/it/stop.rs`: `beacon hook stop` after edits recorded through `post-tool`, against a real daemon: the note once, `stop_hook_active`, users and tests dealt with, a subagent's own note, a committed edit, a paused repo and no daemon.
- `tests/it/caller.rs`: answers for the caller's worktree: the pre-tool hook and the MCP process against a real daemon, linked worktrees, pairing by id, two agents with the same input, a call that never arrived, the fallback without ids, a paused repo, after a clear, absolute and mixed targets, share paths, the trace.
- `tests/it/agents.rs`: the hook's skipped brief and doctor's line against synthetic definitions in a temp repo and a temp claude dir.
- `tests/it/mcp.rs`: the MCP process over stdin and stdout, the ledger, and the start-up timing (ignored).

## Setup: init, doctor and the user's settings

- `src/init.rs`: `beacon init`: proposes and writes a profile, indexes, installs the MCP server and hooks after asking, then asks about the CLAUDE.md section.
- `src/settings.rs`: Beacon's entries in Claude Code's user settings (`.claude.json`, `settings.json`): paths, install, uninstall, recognition; the checked temp-file-and-rename write.
- `src/claude_md.rs`: Beacon's section in the user's `<claude dir>/CLAUDE.md`: finding it (markers, a hand-written copy), the questions to add, update or remove it, `doctor`'s state.
- `assets/claude-md-section.md`: the section `beacon init` offers for the user's `CLAUDE.md` (decision 0042), written between `<!-- beacon:start -->` and `<!-- beacon:end -->`.
- `assets/claude-md-section-history/`: earlier wordings of the section, one file each (the first the user's hand-written one of 2026-11-17, then the text shipped from 2026-11-18 until decision 0079 pointed at `occurrences`), which `src/claude_md.rs` recognises as Beacon's; the old text goes here whenever the section changes.
- `src/doctor.rs`: `beacon doctor`: one `ok` or `PROBLEM` line per check, changes nothing but the stored check for a newer release.
- `src/update.rs`: the check for a newer release (decision 0057): the daemon's daily thread, `curl` against GitHub's latest release, `<home>/update.json`, the version comparison, the page's `update` field and doctor's line.
- `src/daily.rs`: the daemon's daily work (decision 0064): the day's misses report, the newest 30 days of reports kept, the hooks' rows older than 90 days deleted.
- `tests/it/update.rs`: `beacon doctor`'s line on a newer release, with curl reading a `file://` fixture through `BEACON_UPDATE_URL`: a newer release, a stored check read again, up to date, a failed check, checks off.
- `tests/fixtures/update/`: synthetic answers of GitHub's latest-release call (`release.json`, a newer version; `older.json`) for `tests/it/update.rs` and `src/update.rs`.
- `src/upgrade.rs`: `beacon upgrade` (decision 0053): installs the running build over the installed program: the `state.db` backup, the daemon stopped, the old program aside, the copy, the installed program's first start, `ui --no-open` and `doctor`, the background re-index; `--dry-run`; refusing another home, an unsure target and itself; the rollback when the installed program does not run; the names of programs moved aside.
- `tests/it/upgrade.rs`: `beacon upgrade` against a scratch install and home (the settings' target, the page's address kept, the `state.db` backup, the re-index, a dry run, refusing itself, an old program still running on Windows, another home, `--to` and settings it cannot be sure of, the rollback, an open MCP session across an upgrade), the development-build guard per entry point (with `--json`), and the same-program-file rule.

### Tests

- `tests/it/init.rs`: profile proposals, install, update, uninstall, the CLAUDE.md section and `doctor`, against temp homes and temp Claude folders.

## Repo list, page and statistics

- `src/registry.rs`: `<home>/repos.toml`, the list of tracked repos: states, the unlisted policy, comment-keeping atomic writes.
- `src/repo.rs`: the `repo.*` daemon methods behind `beacon repo` and the page, and their text for the command line.
- `src/ui.rs`: `beacon ui`: the daemon's own HTTP listener on every address, IPv6 and IPv4 (one request per connection; header, time and LAN connection limits), its access rules, the read-only method list for the LAN, the page's API (`daemon`, `fs.list`), and the port and token remembered in `<home>/ui.json` and served again at every daemon start.
- `src/stats.rs`: the `stats.*` daemon methods behind `beacon stats` and the page's Activity, Repos and Savings views (`stats.savings`: what `read` sent against the whole files it named, and the read gate's counts), and their text.
- `src/desktop.rs`: opens the default browser, lists Windows drives, writes a file readable by the user only, binds the page's listener exclusively, the machine's name, its interfaces' addresses and prefixes, the firewall rule `doctor` looks for, a file's hard-link count, whether the system ignores case in paths, and the command that moves a file over another (OS-specific).
- `assets/ui/`: the page: `index.html` (the top bar, the read-only line, the newer-release line and the view's header in `<header>`), `app.css` (Taskapp's look and the fonts' `@font-face`, then the Graph tab's rules), `app.js` (the shell, the views Activity, Repos, Savings and Settings, their figures and charts, routing), `favicon.svg`, embedded in the binary (decisions 0052, 0054).
- `assets/ui/fonts/`: the page's fonts, IBM Plex Sans and IBM Plex Mono, Latin, weights 400, 500 and 600 (`ibm-plex-<sans|mono>-latin-<weight>-normal.woff2`, from the `@fontsource` packages 5.3.0), embedded with `include_bytes!` and served at `/fonts/<file>`; `LICENSE-ibm-plex-sans.txt` and `LICENSE-ibm-plex-mono.txt`, the SIL Open Font License 1.1 they come under (decision 0054).
- `assets/ui/graph.js`: the page's Graph tab: the `graph.*` answers drawn as SVG (layered module graph, a module's files in groups packed to the canvas, three-column file and symbol views) beside a column of lists (the chosen thing pinned at its top, lists that filter, sort and fold, a width set with a handle; on a wide window the tab is the window's height), each level's 3D scene with the `2D | 3D` switch, the repo map (3D only) and its impact and changed overlays.
- `assets/ui/board.js`: the Graph tab's board (decision 0080): one level of `graph.board` as cards in three columns, its hand-written layered layout, the lines, focus on select, search marks, copy for the agent and the editor links.
- `assets/ui/graph3d.js`: the Graph tab's 3D renderer in hand-written WebGL2: draws a scene it is handed (spheres, curved edges with pulses, shells, rings, labels), restyles it, orbit, zoom, picking of nodes, shells and names, the keyboard; knows nothing of the levels.

### Tests

- `tests/it/repo.rs`: paused and ignored repos through the daemon, hooks and MCP; each `beacon repo` subcommand; caches after forget and remove.
- `tests/it/stats.rs`: the `stats.*` methods against synthetic `state.db` rows (`stats.savings`: totals, days, repos, tools, the read gate, `cli` left out, the period), an index, baseline reports and bench results; `beacon stats`.
- `tests/it/ui.rs`: the page and API over raw HTTP: access rules, headers, the fonts, one full flow, `beacon ui --no-open`, the address kept across daemon restarts, a LAN peer read-only, every method in one of the two lists, the listener's limits, the port shared with nothing, `doctor`'s LAN line, the `daemon` answer's newer release.
- `tests/page/`: the page checks in headless Edge (Node 22, not `cargo test`): `run.js` (the runner), `checks.js`, `lib.js` (scratch home, driver), `gen.js` (synthetic repos), `speed/` (figures only; `speed/board.js`: the board's answer times, cold and kept, and its drawing).
- `tests/page/shots.js`: screenshots of the Graph tab's four 2D levels on the generated `big` repo, to compare a change pixel for pixel (`--sw`); asserts nothing.

## Measurement: baseline, bench, misses, ranking

- `src/transcript.rs`: summarises one Claude Code session transcript into token, tool and read figures.
- `src/baseline.rs`: finds transcripts in logs folders, aggregates them and writes the baseline report.
- `src/report.rs`: Markdown table, number and byte-size formatting, the ISO time, a report's file name, percentile helpers and the JSON accessors shared by the reports and `beacon stats`.
- `src/misses.rs`: `beacon misses`: the logs folders to read by default (`default_logs`: `~/.claude/projects` and the roots in `<home>/logs-roots.txt`, decision 0077); from the session logs, the repo list and the index (read-only), what sessions in tracked repos did around Beacon; the report and its JSON; each `locate` call with its logged answer and the file touched next, for the ranking score.
- `src/ranking.rs`: `beacon misses --ranking`: each logged `locate` answer and a read-only replay of its query, scored against the file the session touched next (rank 1, top 3, top 5, MRR), per repo; for each replay that does not rank that file first, why (decision 0056), per repo, by number of words and by kind; text and JSON, no file written.
- `src/bench.rs`: runs a bench suite's tasks through headless Claude Code in throwaway worktrees and writes the results and report.

### Tests

- `tests/it/baseline.rs`: `beacon baseline` on synthetic session logs.
- `tests/it/misses.rs`: `beacon misses` on synthetic logs and repos indexed in a temp home: each rule's counted and not-counted cases, table 6's classes, `--repo`, `--days`, the report and JSON, the daemon's daily report, report clean-up and hook row deletion; `--ranking`: rank 1, rank 3, missing, a repeat, the calls skipped, its JSON and text, replays writing nothing, and one miss for each reason a replay gives; `missed_files` (decision 0081).
- `tests/it/bench.rs`: `beacon bench` with the stand-in agent, on a throwaway suite.
- `examples/fake_agent.rs`: a stand-in for `claude` that `tests/it/bench.rs` runs.
- `examples/old_beacon.rs`: a stand-in for an installed Beacon of an older version (`--version` only) that `tests/it/upgrade.rs` upgrades from.

### Fixtures

- `tests/fixtures/logs/`: a synthetic session log with a subagent's log (`sess-1.jsonl`, `sess-1/subagents/`), read by `tests/it/baseline.rs` and `tests/it/stats.rs`.

## Shared test helpers and this list

- `tests/it/main.rs`: the one integration test binary (decision 0071): `common` and a `mod` line for each test file in `tests/it/`; a new test file gets its line here.
- `tests/common/mod.rs`: helpers the test files share (`use crate::common;`, included by path from `tests/it/main.rs`): `exe`, `spawn_copy`, `beacon`, `hook` (with `HOOK_WAIT`), `git`, `write`, `folder` (removed when its test ends; the first call in a test binary sweeps the folders of runs whose process is gone, decision 0066), `init`, `repo`, `open_store`, `stdout`, `stop` and the daemon `Guard`.
- `src/test_folder.rs`: a fresh temp folder removed when its test ends (decision 0066), for the unit tests (`crate::test_folder`) and, included by path, `tests/common/mod.rs`.
- `tests/it/docs_layout.rs`: a line in `docs/layout.md` starts with every `.rs` file under `src/`, `tests/` and `examples/`, `build.rs` and every folder under `tests/fixtures/`, and with each file under `assets/` and `tests/page/` or a folder holding it; every path a line starts with exists.

## Build

- `build.rs`: embeds the git commit the binary is built from (`beacon --version`, `status --json`).

## Scripts

- `scripts/check-linux.sh`: runs the checks on Linux on the maintainer's `linuxbox` for a branch or commit ([development.md](development.md)).

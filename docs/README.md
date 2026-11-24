# Beacon documentation

| Doc | Purpose |
| --- | ------- |
| [handoff.md](handoff.md) | Running session log: current state, next steps, open questions. Read it first. |
| [build-plan.md](build-plan.md) | The milestones M0 to M5 and the work added after them, split into waves, with what each wave builds, how it is checked and where it stands |
| [architecture.md](architecture.md) | How Beacon is built: the modules that exist today, the data they read and write, and what the spec adds next |
| [layout.md](layout.md) | Which file holds what: every source, test and example file and every fixture folder, one line each, grouped by area (kept complete by `tests/docs_layout.rs`) |
| [development.md](development.md) | How work is done here: branches, briefs and builders, the checks on Windows and Linux, test conventions, where runs leave temporary things and who removes them |
| [benchmark.md](benchmark.md) | The baseline report and the benchmark: suite layout, the monorepo suite, how a task is written and validated, what a run costs |
| [profile.md](profile.md) | The per-repo profile file: its keys, where it is looked up, and the three module adapters |
| [ui.md](ui.md) | The repo list (active, paused, unlisted), `beacon repo`, and the page from `beacon ui` with its access rules |
| [install.md](install.md) | Building and installing on Windows and Linux (what you need, updating), setting Beacon up for a repo with `beacon init` and what it asks, `beacon doctor`, how to remove it |
| [upgrading.md](upgrading.md) | Upgrading an existing install: which build you have (`beacon --version`), the steps around each update, and what changes underneath, version by version (state file steps, index rebuilds, when `beacon init` is needed, the read gate) |
| [decisions/](decisions/) | Decision records, one file per decision (below) |

The behaviour Beacon is meant to have is specified outside this repo, in the doc "Beacon spec v1". The docs here cover what has been built and decided since.

## Decisions

A new decision starts from [0000-template.md](decisions/0000-template.md) and takes the next free number.

| # | Decision |
| --- | --- |
| [0001](decisions/0001-stack-from-the-spec.md) | The stack and scope settled by the spec: one Rust binary, SQLite with trigram search, tree-sitter, Claude Code as the target, state in `~/.beacon/` |
| [0002](decisions/0002-windows-and-linux.md) | Beacon runs on Windows and Linux: OS-specific code in named files only, every change checked on both |
| [0003](decisions/0003-other-repos-are-read-only.md) | Beacon never writes into another repo; the benchmark works on a private copy |
| [0004](decisions/0004-baseline-changes-the-plan.md) | What the first baseline showed and the four plan changes that follow from it |
| [0005](decisions/0005-index-store.md) | The index store: one rebuildable SQLite file with no migrations, a view made of index rows plus overlay rows, git read through gix and never written to |
| [0006](decisions/0006-daemon-transport.md) | The daemon's transport: blocking threads instead of an async runtime, a namespaced local socket, newline-delimited JSON, restart when the executable changed |
| [0007](decisions/0007-what-the-indexer-stores.md) | What the indexer stores: code and test files only, search text kept out of the database, how symbols and signatures are cut, and what it costs in time and size |
| [0008](decisions/0008-locate-ranking-and-pointers.md) | The one-line pointer, the four ranking stages of `locate`, stale pointers in `read`, and the daemon's 2-second refresh window |
| [0009](decisions/0009-no-comparisons-build-to-the-end.md) | No on/off comparisons and no gate stops; build every wave through M5 |
| [0010](decisions/0010-mcp-by-hand-and-state-file.md) | The MCP server is written by hand, the routing rule travels in its `instructions`, and the ledger lives in a separate versioned state file |
| [0011](decisions/0011-docs-layer.md) | Markdown is indexed by heading without a parser; a section's range includes its sub-sections; docs text goes into the search table |
| [0012](decisions/0012-run-output-trimming.md) | `beacon run` trims with one generic failure rule, keeps the tail first, and keeps 50 logs |
| [0013](decisions/0013-profile-and-modules.md) | Where a profile is looked up, modules kept in memory, the manifest read as a fixed shape, picked modules boosting instead of restricting |
| [0014](decisions/0014-index-cleanup.md) | Contents no worktree references are removed on `beacon index` and hourly, with no grace period and no vacuum |
| [0015](decisions/0015-notes.md) | Notes live in the state file by repo and branch; handoffs are free text and the newest wins; dead ends expire after 14 days |
| [0016](decisions/0016-hooks.md) | The handoff is handed over only at session start, the hook log holds paths and sizes only, hooks write the state file directly and never fail a session |
| [0017](decisions/0017-schema-from-a-dump.md) | `schema` reads one dump file with a small statement scanner and keeps it in memory per content |
| [0018](decisions/0018-packs-and-cards.md) | Surface files named in the profile, re-exports followed one level, cards referenced by name from a pack, contract cards as hand-written files, no cache |
| [0019](decisions/0019-impact-from-import-edges.md) | `impact` comes from import edges and name matching, with tests chosen by name, direct import and one further level |
| [0020](decisions/0020-session-dedup.md) | A session is not sent the same unchanged source twice by `read`; kept in memory, with `again` and forgetting on clear and compact |
| [0021](decisions/0021-init-and-doctor.md) | `init` proposes a profile but never overwrites one, edits Claude Code's settings in place with a backup and a question, and writes nothing into instruction files |
| [0022](decisions/0022-task-packs.md) | Task-pack items are a path and a symbol name resolved per worktree; proposals come from files three sessions touched together; the compact card form |
| [0023](decisions/0023-large-untracked-folders.md) | An untracked folder with more than 500 files is left out of the view; uncommitted files are re-read only when their size or time changed |
| [0024](decisions/0024-speed-of-the-hot-paths.md) | Symbol names matched in memory, file lists and module checks kept until the index changes, unchanged syncs write nothing, a left-out folder is not counted again while unchanged; `BEACON_TRACE=1`, and a trace line for every request of 250 ms or more |
| [0025](decisions/0025-index-size.md) | The trigram table keeps no positions, so the index file is 7 to 28 times smaller; the text stage orders its files by reading them; a schema-version rebuild compacts the file |
| [0026](decisions/0026-read-several-targets.md) | `read` takes several targets in one call, with a budget for the whole answer; the ledger's `full_bytes` compares `read` with reading whole files |
| [0027](decisions/0027-repo-list-and-states.md) | A list file of tracked repos with three states; unlisted repos tracked by default; remove keeps notes and the profile |
| [0028](decisions/0028-browser-ui.md) | The page is served by the daemon on request, bound to 127.0.0.1 with a token and Host and Origin checks, plain files with no framework (since 0043: every IPv4 address, read-only from the LAN) |
| [0029](decisions/0029-multi-word-ranking.md) | With two or more words, question words are dropped, a short symbol's own lines count toward the words it covers, and docs sections whose headings cover more words rank first |
| [0030](decisions/0030-stats-read-state-on-the-side.md) | The statistics read `state.db` through their own read-only connection per request; days are cut in local time where the offset can be had, else UTC |
| [0031](decisions/0031-function-index-and-symbol-graph.md) | The indexer records, per file content, its import bindings, re-exports and what each symbol uses; the daemon resolves them into a symbol graph per worktree, which `impact <symbol>` and the `graph.*` methods answer from |
| [0032](decisions/0032-impact-of-the-uncommitted-change.md) | `impact --changed` compares the working tree with `HEAD` symbol by symbol and answers with the users of what changed and the tests to run |
| [0033](decisions/0033-pre-tool-hook-hints-and-briefs.md) | A `PreToolUse` hook adds a short note with Beacon's pointers beside a search for a known name or a whole read of a large file, and appends a brief to a subagent's prompt, under hard caps |
| [0034](decisions/0034-misses-report.md) | `beacon misses` counts, from Claude Code's session logs and the index, the searches and whole reads that went around Beacon and the Beacon answers that were not followed |
| [0035](decisions/0035-graph-in-3d.md) | The Graph tab is drawn in 3D with hand-written WebGL2 (no library), the 2D drawing kept as fallback and choice, the lists unchanged, the renderer knowing nothing of the levels |
| [0036](decisions/0036-rust-symbols.md) | Rust files get symbols (items, `impl` and `trait` items, parents, `pub` as exported) but no imports or uses yet; the index format goes to 8 so every index rebuilds once |
| [0037](decisions/0037-python-symbols.md) | Python files get symbols only (functions, classes, methods), no imports or uses; the index format goes to 8 so every index rebuilds once |
| [0038](decisions/0038-shell-symbols.md) | Shell scripts (`.sh`, `.bash`) get their function definitions as symbols, and nothing else |
| [0039](decisions/0039-daemon-outlives-sessions-and-stable-page.md) | On Windows a daemon whose caller's job refuses breakaway is started through WMI, outside every job; the page's port and token are remembered in `ui.json` and served again at every daemon start |
| [0040](decisions/0040-php-symbols.md) | PHP files get symbols only (functions, classes, interfaces, traits, enums, methods), no imports or uses (since added, decision 0041); namespaces are not parents; the index format goes to 9 so every index rebuilds once |
| [0041](decisions/0041-imports-and-uses-for-more-languages.md) | Imports and uses go through one layer per language (`src/imports/`): the contract a language fills; Rust's `use` paths, modules, re-exports, uses and `#[cfg(test)]` code, resolved through the file layout, the crate roots and the Cargo workspace; PHP's `use` statements and names resolved against the namespace, includes, and Composer's PSR-4 and PSR-0 maps |
| [0042](decisions/0042-offer-the-claude-md-section.md) | `init` offers a section for the user's own `CLAUDE.md`, shown in full and written between markers only on an explicit yes or `--claude-md` (not `--yes`); `--uninstall` removes the marked block; partly reverses 0010 and 0021 |
| [0043](decisions/0043-page-read-only-on-the-lan.md) | The page answers on every IPv4 address with an exclusive bind; this machine keeps every method, other computers on the LAN get a deny-by-default read-only list with the same token and a Host check; Beacon's own listener with header, time and connection limits; the firewall left to the user, `doctor` reporting |
| [0044](decisions/0044-answer-for-the-callers-worktree.md) | A call of Beacon's tools is answered for the caller's worktree: the pre-tool hook (matcher now with `mcp__beacon__.*`, anchored) tells the running daemon the caller's folder, and the daemon pairs the MCP process's forward by Claude Code's tool-use id (both sides carry it), else by session, tool and input only when no other agent's worktree is possible; the answer names the worktree; when every target is an absolute path in another worktree of the repo it is answered from it; `init` shows and updates the matcher, `doctor` reports the old one |
| [0045](decisions/0045-lenient-answers.md) | A `module` that names no module answers for a folder, a close module or the whole repo; MCP answers sized for Claude Code's limit at 1.5 bytes a token, with a `cap` sent to the tools; `schema` without a source reads a dump or the SQL migrations it finds; a handoff given a module drops it; each says so in one line |
| [0046](decisions/0046-ranking-score.md) | `beacon misses --ranking` scores each logged `locate` answer and a read-only replay of its query against the file the session touched next (an approximation); `beacon ledger` counts the hooks' sessions in listed repos and names the rest |
| [0047](decisions/0047-untracked-walk-after-writes.md) | A refresh runs the tracked part of the sync every time, but walks for untracked files only on an explicit sync, a worktree's first refresh, a reloaded profile, a walk 30 seconds old (on the background thread, after the answer), a reread git index, or a write the hooks logged since the last walk; `read` walks and retries once when its target is missing |
| [0048](decisions/0048-read-gate.md) | The pre-tool hook denies the first whole read of a large indexed code or test file, with its outline, and a read of lines the same agent already read from the same file version, each once per agent; the retry goes ahead |
| [0049](decisions/0049-hook-start-up.md) | The hook keeps starting through `beacon` and clap: measured from a parent process, its start is about 6 ms over an empty program on Windows and 1 ms on Linux, so neither a fast path before clap nor a separate hook binary is built; the rest of what Claude Code times is its own and the machine's |
| [0050](decisions/0050-json-for-dashboard.md) | `--json` on `status`, `impact --changed` (with `--base`), `run` (with `--timeout`), `note --list` and `ledger` gives Dashboard's contract v1: one object with `"v": 1`, five error codes, fixed caps; `beacon --version` and the build commit; notes keep their writing session and ledger rows whether Claude Code gave the id (state step 8); command-line calls are no session |
| [0051](decisions/0051-this-and-super-uses.md) | In TypeScript and JavaScript, `this.m` and `C.m` inside or of a class that declares the method `m`, and `super.m` through a plain `extends B`, are uses of that method: the symbol graph resolves them to the class's methods, so a method has resolved users in `impact`, `impact --changed` and the graph; calls on other instances stay unseen; index format 17 |
| [0052](decisions/0052-new-page.md) | The page has five views in a left rail (Activity first, Repos, Graph, Savings, Settings) in a night-sea palette, with a status bar and a period picker; Overview's figures moved to Repos, Token use and Benchmark into Savings; the Graph tab unchanged; `stats.savings` gives what `read` sent against the whole files it named, per day, repo and tool, and the read gate's counts |
| [0053](decisions/0053-upgrade-command.md) | `beacon upgrade`, run from a new build, installs it over the program Claude Code's settings run in one command (state backup, daemon stop, the old program kept aside, the copy, the installed program's first start, page, doctor, background re-index; `--dry-run`; the user's own home only, a checked target, a rollback when the new program does not run); a build under `target/debug` or `target/release` refuses the user's own home on every other command (hooks silent); in that home only a client of the same program file replaces the daemon |
| [0054](decisions/0054-taskapp-look.md) | The page takes Taskapp's look: its palette on the page's variable names, square corners, sections edge to edge, IBM Plex Sans and Mono served with the page (OFL), a 48 px top bar with the five tabs, Find (Ctrl K), the build, Copy LAN link and the daemon's state in place of the rail and the status bar, a page header per view and a row of figures with OK, WATCH and ACT NOW; the Repos view a table; what each view shows, the addresses and the API unchanged |

<!-- Add a row here for each new document, and link it from CLAUDE.md -->

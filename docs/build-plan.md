# Build plan

The spec's six milestones split into waves. Each wave is one brief, one builder branch and one check. The spec stays the reference for behaviour; this page says what gets built in what order, how it is checked and where it stands. Every milestone is split into waves below.

Status as of 2026-11-14: every wave of M0 to M5 is done except the ten API benchmark tasks of wave 0.3, which are not needed while no comparison is planned. The waves added afterwards are in the last table, "After the plan". Update the Status column in the same change that finishes a wave.

## How it runs

- Waves run in order; two builders run in parallel only where noted.
- Work runs straight through to the end of M5. The spec's on/off comparisons and its M1 and M2 gates are not run ([decision 0009](decisions/0009-no-comparisons-build-to-the-end.md)); each wave is judged by its own checks and by trying it on monorepo by hand, reading only.
- How a wave is briefed, built and checked is in [development.md](development.md).

## M0: measurement

| Wave | Builds | Checked by | Status |
| --- | --- | --- | --- |
| 0.1 Scaffold | Cargo package, clap CLI with every spec command stubbed | Checks on both systems; `beacon --help` lists the commands | Done |
| 0.2 Baseline | `src/transcript.rs`, `src/baseline.rs`, `beacon baseline` | Synthetic fixture tests; two real sessions matched an independent count exactly | Done |
| 0.3 Task set | Benchmark tasks from real monorepo commits | Each check fails on the parent and passes on the commit | 10 web tasks done; 10 API tasks wait for a test database |
| 0.4 Bench harness | `src/bench.rs`, `beacon bench` | Tests with a fake agent; a two-task smoke run with the tool off (2 of 2 passed) | Done |

Done when (spec): the baseline shows where tokens go, and the task set runs with the tool off. Both are met for the ten web tasks: all ten pass with the tool off, in 6 to 26 turns each (2026-11-14).

## M1: locator

| Wave | Builds | Checked by | Status |
| --- | --- | --- | --- |
| 1.1 Store + git | `src/store/` (SQLite, tables `repo`, `worktree`, `blob`, `view`), `src/git.rs` (gix: repo and worktree identity, index entries, overlay of modified and untracked files), `beacon index` and `beacon status` | Temp-repo tests: identical blobs stored once across worktrees; an edited file appears in the overlay; a CRLF checkout of an LF blob does not; nothing is written into the repo. On monorepo: 10,456 files, first sync 1.4 s, git's index file unchanged | Done |
| 1.2 Indexer | `src/index/`: tree-sitter TypeScript/TSX/SQL symbols, import edges, trigram rows, parallel, unseen blobs only | Fixture files give the expected symbols; cold index of monorepo under 5 minutes. On monorepo: 23.8 s, 61,959 symbols, a 168 MB index file | Done |
| 1.3 Daemon + client | `src/ipc.rs`, `src/daemon/`, `src/client.rs`: local socket, start on demand, one instance, `ping` and `shutdown`, restart when the binary changed. Routing `index`, `status`, `locate` and `read` through the daemon moved to wave 1.4 | Twelve lifecycle tests on both systems; idle memory about 7.5 MB (target under 500 MB); connect to a running daemon about 16 ms including process start | Done |
| 1.4 Locate + read | `src/pointer.rs`, `src/locate.rs`, `src/budget.rs`: exact identifier match first, ranking, budget cut with a "N left out" line. Also the daemon's real handler: `index`, `status`, `locate` and `read` go through it, with the repo and worktree registry and a refresh before answering | Golden tests for the pointer line and the budget cut; 10 monorepo queries reviewed by hand; median `locate` under 100 ms; two CLIs in two worktrees get pointers for their own files. On monorepo: about 45 ms per `locate` after process start; a 3,000-file test repo gives a 26 ms median in a release build | Done |
| 1.5 MCP + ledger | `src/mcp.rs` (`beacon serve --mcp`, hand-written MCP over stdio, `locate` and `read`), the ledger in `state.db`, `beacon ledger` | MCP start under 50 ms; a headless session and a subagent both call the tools; tool definitions plus routing rule against the 700-token target. Start to `initialize` reply 12.6 ms; tool definitions plus routing rule 297 tokens; a scripted MCP session against monorepo answered `locate`, `read` and a docs query. No real agent session has used it yet | Done |
| 1.4b Ranking | Multi-word queries rank by how many of the words a result covers; a file whose name equals the query ranks near the top | The ten monorepo queries from wave 1.4 reviewed again by hand. On monorepo, "command center popup", "skills admin dialog" and "invitation token expiry" now lead with the right module; "timeline filter" still does not | Done |
| 1.7 Large untracked folders | An untracked folder with more than 500 files is left out of the view; `never_index` applies before a file is read; unchanged uncommitted files are not read again on each sync | Temp-repo tests; a sync with a 20,000-file untracked folder stays well under a second after the first; mobileapp indexes. Measured: first sync 120 to 136 ms and repeat sync 40 ms with a 20,000-file untracked folder. mobileapp: `init` finishes in 53 s, `.claude/worktrees/` is left out, a repeat sync takes about 0.8 s | Done |
| 1.6 Cleanup | Removes contents no worktree uses any more, and worktrees whose folder is gone | Temp-repo tests; the index file stops growing after a worktree is deleted. Runs on `beacon index` and at most hourly in the daemon | Done |

Order: 1.1, then 1.2 and 1.3 in parallel, then 1.4, then 1.4b and 1.5 in parallel, then 1.6. The on/off comparison that was wave 1.6 is dropped. Wave 1.7 was added last, after mobileapp showed the problem.

## M2: profile, modules, packs, cards, schema, docs

| Wave | Builds | Checked by | Status |
| --- | --- | --- | --- |
| 2.1 Profile + modules | `~/.beacon/profiles/<repo>.toml` loader; the three module adapters (manifest, directory pattern, package workspaces); `locate --module` and the two-stage `locate`; the profile's exclusions | Fixture repos for each adapter; on monorepo, every manifest module is found with its kind and needs. On monorepo: 40 modules with kind, needs and summary; `--module projects` finds the timeline code that the plain query misses; `locate` takes about 70 ms for an identifier and 110 to 170 ms for several words, measured in the daemon | Done |
| 2.2 Docs layer | Markdown split at headings, `locate --kind docs`, `read` of a section (moved here from M3) | Fixture docs give the expected sections; monorepo doc queries reviewed by hand. On monorepo: 2,072 Markdown files, 33,297 sections; the index file grew from 168 MB to 313 MB | Done |
| 2.3 Schema | Tables, columns, constraints and indexes from the profile's schema dump; `beacon schema` and the `schema` tool | Fixture dump; monorepo tables looked up by hand. On monorepo's dump (27,000 lines, 333 tables): tables, columns and partial names answer correctly and the pointer line reads back through `read`; a 25,000-line dump parses in about 39 ms | Done |
| 2.4 Packs + cards | `beacon pack` and the `pack` tool: module packs (1,500 tokens), interface cards from a component's exports (400), hand-written contract cards (400), cached by the contents they were built from | Packs for every monorepo manifest module stay within the cap; cards for `ai_access`, `archiver`, `invitations`, `skills`, `sharing`. On monorepo all 40 packs fit (largest 1,350 tokens) and all cards fit 400, but a card shows only 5 to 7 of a component's 50 to 150 exports; wave 4.3b adds a compact form | Done |

Order: 2.2 can run beside 1.5; 2.1 next; then 2.3 and 2.4 in parallel.

## M3: test map and impact

| Wave | Builds | Checked by | Status |
| --- | --- | --- | --- |
| 3.1 Test map + impact | Import specifiers resolved to files; test file to module and to the source files it imports; `beacon impact` and the `impact` tool, with the command that runs only those tests | Fixture repo; on monorepo, `impact` of a file names its colocated test and its importers. On monorepo a leaf file gives its same-name test and one more; a hub file reports 680 tests and lists 20 | Done |

## M4: notes, handoff, dedup, hooks

| Wave | Builds | Checked by | Status |
| --- | --- | --- | --- |
| 4.1 Notes | `beacon note` and the `note` tool: decisions (served in the module's pack), dead ends (expire after 14 days), handoffs per branch with a resume block | Tests; notes survive an index rebuild. Tool definitions plus routing rule are now 432 tokens | Done |
| 4.2 Session dedup | The daemon remembers what each session was served; a repeat `read` of unchanged content returns a one-line marker | Tests with two sessions. A clear forgets every session of the worktree, because the hook and the MCP process disagree on the session id after `/clear` | Done |
| 4.3a Hooks | `beacon hook session-start` (hands the branch's handoff to a new session) and `beacon hook post-tool` (logs path and size, never content); use figures in `beacon ledger` | Tests feed the hook commands the JSON Claude Code sends. `beacon hook post-tool` takes about 30 ms; rows are written straight to `state.db` | Done |
| 4.3b Task packs + compact cards | A compact card form (export names by file) for components with many exports. Task-pack proposals from the hook log (files that three or more sessions touch together across modules); approved task packs served by `pack` | Tests on a synthetic log. On monorepo a compact card shows 26 to 35 export names where the full form showed 5 to 7 | Done |

## M5: init, doctor, run, second repo

| Wave | Builds | Checked by | Status |
| --- | --- | --- | --- |
| 5.1 Init + doctor | `beacon init`: registers the repo, proposes a profile, installs the MCP entry, hooks and routing rule at user level. `beacon doctor` checks grammars, hooks and registration | Tests against a throwaway Claude settings folder. The real `~/.claude` is only written when the user runs `beacon init`. Run against monorepo with a scratch home and scratch settings folder: the proposed profile matches the hand-written one (manifest adapter, both roots, tests, schema source), install and uninstall leave other entries alone | Done |
| 5.2 Run | `beacon run -- <command>`: keeps the full log on disk and returns failures, counts and the log path within the budget | Tests with fake test-runner output on both systems | Done |
| 5.3 Second repo | A profile for mobileapp, and whatever grammar its main language needs | `beacon init` in a copy of the repo gives a working profile. `beacon init --no-install` proposes the right profile for mobileapp (directory adapter, `apps/*` and `packages/*`, vitest), but indexing does not finish: the checkout holds 76,516 untracked files. After wave 1.7: 6 modules, 18,413 symbols, `locate` answers from the real project only; the index file is 429 MB | Done |

Order: 5.2 depends on nothing and runs early, beside 1.5.

Dropped: the search-exclusion hook ([decision 0004](decisions/0004-baseline-changes-the-plan.md)) and the on/off comparisons ([decision 0009](decisions/0009-no-comparisons-build-to-the-end.md)). Not scheduled: the Dashboard link (the spec gives it no milestone and the Dashboard repo is empty) and the git-signals layer (last change per file, files that change together); the spec lists that layer but puts it in no milestone.

## After the plan: the weak points

Added on 2026-11-14, after every wave above was merged. The user asked to fix the weak points the finished plan showed.

| Wave | Builds | Checked by | Status |
| --- | --- | --- | --- |
| 6.1 Speed | Per-phase timings in the daemon (`BEACON_TRACE=1`); symbol names matched in memory, file lists and module checks kept until the index changes, unchanged syncs write nothing, a left-out folder is not counted again while nothing it depended on changed ([decision 0024](decisions/0024-speed-of-the-hot-paths.md)) | `locate` under 30 ms for an identifier and under 60 ms for several words on monorepo; a repeat sync under 150 ms on mobileapp; answers unchanged; a test per cache that it is dropped when its input changes. Measured on monorepo: identifier 29 to 35 ms (was 73), several words 40 to 75 ms (was 108 and more), 17 answers byte-identical. mobileapp's repeat sync: 45 to 70 ms (was 750 to 1,170), after a follow-up that stops the count from entering ignored folders | Done |
| 6.2 Index size | The trigram table keeps no positions; the text stage picks its files by reading the candidates; a schema-version rebuild compacts the file ([decision 0025](decisions/0025-index-size.md)) | At least half the size on the real repos; `locate` answers compared before and after on 15 monorepo queries. Measured: monorepo 313 MB to 46 MB, mobileapp 429 MB to 15.5 MB; 7 of 15 answers identical, the rest differ by one to four lines near the end | Done |
| 6.3 Ranking | With two or more words: a short symbol's own lines count toward the words it covers, each file's text hits are picked by coverage, and a docs section whose heading covers more words ranks first. Question and function words, punctuation at a word's ends and a possessive `'s` are dropped from a query's terms ([decision 0029](decisions/0029-multi-word-ranking.md)) | 19 monorepo queries (four also for docs) judged before and after; a single-identifier answer unchanged. Result on monorepo, judged by reading the first ten pointers: 5 of 23 answers better, 2 worse, 16 the same after the ranking rules; then every answer that changed with the word rules got better or stayed the same. A single identifier answers byte for byte as before | Done |
| 6.4 Use by agents | `read` takes several targets in one call; the routing rule says so; `beacon ledger` compares what `read` served with the whole files; a cut card says what budget shows all of it; `beacon init` proposes `[modules] surface` | Tests; the 700-token cap; `init --no-install` on monorepo proposes the surface files that were added by hand; a real session re-run to see whether `read` is used. Result: the proposal names six files, three of them not public surface, so the profile now says the list is a guess to prune. In the re-run the main session opened code with `read` (two calls, four targets each: 3,834 tokens against 48,237 for the whole files); the subagent run used no Beacon tool | Done |

Order: 6.1 and 6.2 in parallel, 6.4 beside 6.1, 6.3 after 6.1 (both edit `src/locate.rs`).

## The browser UI

Added on 2026-11-14 on the user's request: a real UI in the browser, served by the same binary, to select and manage the folders Beacon tracks and to show its statistics. A UI was not in the spec.

| Wave | Builds | Checked by | Status |
| --- | --- | --- | --- |
| 7.1 Repo list + UI | `<home>/repos.toml`: listed repos, paused repos, and whether unlisted repos are tracked. `beacon repo list, add, remove, pause, resume, worktrees, forget, exclude, folders, unlisted`. `beacon ui`: the daemon serves a local page (127.0.0.1, a token, host and origin checks) with Repos (add through a folder browser, pause, remove), a repo's worktrees and folders (leave out of search, never index), and Settings | Tests for the list file, the states through the daemon, the hooks and the MCP process, every command, the HTTP rules; the page walked by hand in a browser against a scratch home. Checked on a scratch home with monorepo and mobileapp added through the page's API (add, pause, leave a folder out, worktrees, remove; the repos themselves untouched), the access rules by hand, and the three views in headless screenshots. Not yet clicked through in a visible browser | Done |
| 7.2 Statistics | Panels on the same page, from what Beacon already records: the daemon and index (size per table), calls and tokens served by tool and by day, time per call, how many sessions used Beacon and what still went through the shell (hook log), `read` against whole files (wave 6.4), the latest baseline and benchmark results | Tests for the figures against a synthetic state file; the page checked by hand. Checked: `beacon stats` against `beacon ledger` on the scratch home the real-session trials used, and every tab in headless screenshots. Left out because Beacon does not record them: memory use, "saved by Beacon", and whether a read covered a whole file | Done |
| 7.3a Function index | The indexer records, per file content, its import bindings, its re-exports and what each symbol uses. The daemon resolves that into a symbol graph per worktree (through barrel files), `impact <symbol>` answers from it instead of from the name appearing in importers, and `graph.modules`, `graph.module`, `graph.file`, `graph.symbol`, `graph.find` with `beacon graph` expose module, file and symbol graphs | Golden extraction tests; resolution on throwaway repos; index size at most 15% larger and cold indexing at most 10% slower; the graph built in under 400 ms for 10,000 files; `impact` and `beacon graph` read by hand on monorepo. On monorepo: the `uses` table is 3.9 MB of a 52 MB index (7.5%); a cold index takes 21 to 26 s as before; the first `impact <symbol>` after a change takes about 400 ms with both graphs built, later ones about 18 ms; `impact runAgentTurn` lists 9 uses (one reached through a barrel, four in tests that import it with `await import`) and 10 tests to run where the old answer listed 6 files and 185 tests; `beacon graph modules` gives 40 modules and 229 edges, 22 of them not declared in a manifest | Done |
| 7.3b Graph tab | A Graph tab in the page, drawn as SVG without a library: the module graph, a module's files, a file's symbols, and a symbol with what it uses and what uses it; a search box; every graph also as a list | The page's tests; every level seen against monorepo on a scratch home. Checked in headless screenshots on monorepo: 40 modules and 229 edges read as columns by dependency, with the 22 undeclared edges dashed; a module's files are drawn in groups that import each other, with the other modules as boxes at the sides (97 files for one module, the 200 most connected of 780 for another, which is a dense ball where only the list and the hover tell files apart); a file with 56 symbols; a symbol with its 9 users and what it uses. The first layout of a module's files scattered real modules to dots and was redone. Hover, drag, zoom, keyboard and search were checked by the builder with a script on a synthetic repo, not by a person in a visible browser | Done |

Order: 7.1, then 7.2. The user asked for 7.3 on 2026-11-14; it was split in two, 7.3a then 7.3b.

## The audit

Added on 2026-11-14 on the user's request, after everything above was built: audit, debug, remove duplication, optimise, then push.

| Step | What | Result | Status |
| --- | --- | --- | --- |
| 8.1 Review | Five read-only reviewers, one per area: index and search core; daemon, socket, MCP process and hooks; repo management, the page and the installer; packs, schema, impact, run and the measuring tools; duplication, dead code and docs across the whole code | 65 findings worth acting on, most reproduced by running; the page's access rules, the schema scanner on real dump shapes, the budgets, lock order and the state file's steps were checked and found sound | Done |
| 8.2 Fixes | One builder per area, each finding reproduced by a failing test before its fix; the commit messages name the finding ids (A, B, C, D, E, M) | 61 fixed in code, 4 recorded as known limits in the decisions (0010, 0020, 0028) and [ui.md](ui.md). About 655 lines of copied test helpers moved to `tests/common/mod.rs`; six marginal duplications left alone | Done |
| 8.3 Check | The three checks on both systems on the merged result; `locate` answers on monorepo compared before and after; per-phase times on monorepo | All pass; the answers are byte for byte the same; times unchanged (identifier about 32 ms, several words 40 to 83 ms, repeat sync about 120 ms) | Done |

The worst of what was found: a malformed string in one file made every `locate` and `read` in that worktree fail; one unreadable file did the same; `read` could serve a file's old text within two seconds of an edit; a hook could wait on a stopping daemon for as long as another session's request ran (41 s measured); `beacon run` printed nothing and kept no log when it was killed; `beacon repo pause <name>` could pause a different repo; `beacon init` could write back a stale copy of Claude Code's settings.

## The second audit

Added on 2026-11-15 on the user's request ("is beacon fully audited? if not, audit, then use opus agents to debug, dedup, optimise"). It covers wave 7.3, which was built after the first audit.

| Step | What | Result | Status |
| --- | --- | --- | --- |
| 9.1 Review | Three reviewers, one per area, each in its own worktree and reproducing what it could: the function index (extraction, the `uses` row); the symbol graph, its caches, `impact <symbol>` and the `graph.*` methods; the Graph tab (headless Edge over the DevTools protocol on synthetic repos) | 56 findings: P1 to P15, G1 to G23, U1 to U18. Found sound: the row decoding under 400,000 corrupt inputs, malformed source, the `graph.*` parameters, determinism, the page's CSP rules and its handling of names as text | Done |
| 9.2 Fixes | Three Opus builders: `fix/audit2-index` (extraction and edge resolution), `fix/audit2-graph` (caches and answers, the daemon side of the page's symbol addresses), `fix/audit2-page` (the Graph tab). Each bug got a test that failed first; the page fixes were checked by probes | 55 fixed; P14 (a redundant test) left. Index version 6 to 7. Duplication removed: one name lookup for `impact` and `graph.symbol`, shared test selection, shared helpers, one list of derived-row deletes, the page's repeated builders. Measured on the 10,000-file corpus: graph rebuild 149 to 163 ms down to 95 to 108 ms; `graph.modules` 36 to 9 ms; `graph.find` 10 to 24 down to 5 to 9 ms; `impact <symbol>` 19 to 7 ms; extraction of the uses 1.4 to 1.5 down to 0.8 to 0.9 ms per file; a 1 MB file of 32,000 `require` lines 2,515 to 931 ms; a resize of a 200-file module drawing 1,654 to 231 ms of script | Done |
| 9.3 Check | The three checks on both systems on the merged result; 1,185 answers on monorepo compared between the builds before and after, in scratch homes | All pass (378 tests on Windows, 377 on Linux). All 361 `impact` and all `locate` answers identical; graph answers differ by the new fields and by package sub-path imports now reaching the real file. The first comparison caught a regression in the sub-path rule, which was corrected and compared again. Cold index of monorepo unchanged (about 21 s), index file 52 MB as before | Done |

The worst of what was found: a 24 KB file with a destructuring pattern nested 6,000 deep killed the daemon on every call in that worktree; both graphs stayed stale after a `never_index` edit, and a `graph.find` on the stale graph hid a file's symbols until the daemon restarted; a dynamic import inside one function captured that name for the whole file; the page opened the wrong symbol when two shared a line range, and a late answer could rewrite the address of a tab that had been left.

## Wave 10: five additions

Added on 2026-11-15. The user asked what would have a great impact; five additions were proposed from the baseline report and the tracked repos, and the user said "ok, do 1 to 5".

| Wave | Builds | Why | Result | Status |
| --- | --- | --- | --- | --- |
| 10.1 Path aliases | `tsconfig.json` `paths` and `baseUrl` followed when an import specifier is resolved, in the import graph and the symbol graph | dashboard has 433 imports written `@/…` or `~/…` that `impact` and the graph could not follow | `src/tsconfig.rs`: the nearest `tsconfig.json` or `jsconfig.json`, `paths`, `baseUrl`, relative `extends`; tried before workspace packages. On dashboard a file imported only through `@/` now has its importer. No cost without aliases (import graph of the 10,000-file corpus 61 ms before and after) | Done |
| 10.2 Misses report | `beacon misses`: from Claude Code's session logs and the index, the searches for a name Beacon knows, the whole-file reads of indexed code, and the Beacon answers that were not followed; a report under `reports/`, shown in the page | With no on/off comparison, the only way to see whether Beacon is used where it would help | `src/misses.rs`, `stats.misses`, a section in the Token use tab. On the real logs (14 days, 2,852 files, 13 s): 183 whole reads of large indexed files returned 5.0 MB, 576 searches for a known name 1.2 MB, 0 of 535 runs called Beacon (not installed). A name counts only when defined in at most 5 places | Done |
| 10.3 Hints on searches and reads | `beacon hook pre-tool` (a `PreToolUse` hook on `Bash`, `Grep`, `Read`): a short note with Beacon's pointers beside a search for a known name or a whole read of a large indexed file | In the baseline `sed`, `grep` and `cat` returned about 60 MB against 32 MB from Read; the routing rule only asks | `src/hint.rs`, `beacon hook pre-tool`: at most 600 bytes a note, one per name or path and five in all per session and agent, only names with at most 5 definitions, never starts a daemon, gives up after 150 ms. Whole process 21 ms for a call that is no candidate, 30 ms with a note. Tried on dashboard with sample inputs; never run inside a real Claude Code session | Done |
| 10.4 Subagent briefs | the same hook on the `Agent` tool: Beacon's pointers for what the subagent's prompt names, appended to that prompt; `beacon brief <text>` prints the same block | 426 of 432 measured runs were subagents, each starting with no knowledge of the repo | the same hook on `Agent` and `Task`: a block of at most 1,600 bytes appended to the prompt through `updatedInput` with `permissionDecision: allow` (the user's deny and ask rules still apply, per the hooks reference); `beacon brief <text>`. Never run inside a real session | Done |
| 10.5 Impact of the uncommitted change | `impact --changed`: the symbols the working tree changed against `HEAD`, their users and the tests to run | One call before finishing a task, in place of a hunt for callers and a whole test run | `src/impact/changed.rs`: working tree against `HEAD`, symbol by symbol; a class is changed only by its own lines; through MCP as the reserved target `--changed` (tool text 694 of 700 tokens). 24 to 27 ms a call on the 10,000-file corpus after the first | Done |

Three builders: 10.1 and 10.5 (`wave/10a-aliases-changed`), 10.3 and 10.4 (`wave/10b-pre-tool-hook`), 10.2 (`wave/10c-misses`). All merged into `dev` on 2026-11-15 after the checks on both systems (414 tests on Windows, 413 on Linux). Also from this wave: a `BEACON_HOME` that is not an absolute path is refused (a relative one had made Beacon's home inside the current folder, which can be a repo).

## Wave 11: the page (favicon, loading line, the graph in 3D)

Added on 2026-11-16 from three requests of the user: "can we give the web ui a nice favicon"; a loading indicator, after the repos took a while to show in the page following a daemon restart and looked removed; and "the graph view, we need to make it way cooler, full 3D with webgl, make it as cool as possible and add the functionality you see fit".

| Wave | Builds | Why | Result | Status |
| --- | --- | --- | --- | --- |
| 11.0 Favicon and loading line | `assets/ui/favicon.svg` (the header's beacon mark, amber on a dark tile) served at `/favicon.svg`; a `Loading…` line in every view once an answer takes more than 300 ms, and after 3 s a sentence that the daemon may be indexing | The tab had no icon; an empty panel while the daemon is slow reads as "nothing there" | Merged on 2026-11-16 (414 tests on Windows, 413 on Linux). The loading line lives in `attempt()` in `app.js`, which every view's first load already went through, so no view changed. Seen in headless screenshots with `api()` slowed by 5 s: `Loading…` at 1 s, the longer sentence at 4 s, the list afterwards. Not looked into: why the page waited so long after the daemon restart | Done |
| 11.1 The graph in 3D | `assets/ui/graph3d.js`: a hand-written WebGL2 renderer (no library; the page loads nothing from elsewhere) and the four levels drawn in 3D: shaded nodes, pulses along edges in the dependency direction, fog, labels on an overlay canvas, orbit, zoom, pan, camera flights between levels, keyboard. The 2D drawing stays as the fallback and behind a `2D / 3D` switch; the lists and the address do not change | The user's request | Merged on 2026-11-16 (419 tests on Windows, 418 on Linux), decision [0035](decisions/0035-graph-in-3d.md). `graph3d.js` is 1,071 lines: one draw call per kind of thing, one canvas and context for every scene. Measured through the renderer's API on this machine's GPU (RTX 3080 Ti): 60 fps for 3,000 nodes with 10,000 edges and for 20,000 points in 40 groups; no integrated GPU was measured. Checked by script in headless Edge on synthetic repos (input, keyboard, 2D fallback, context loss, reduced motion, no leaks over 50 level changes). Then seen on monorepo (scratch home): the module graph holds up; **a large module's 200 files collapse into a speck** between beams to the other modules, and a hub file's 41 symbols overlap on their ring. Both were fixed with 11.3 and seen fixed on monorepo | Done |
| 11.2 Map and changed methods | `graph.map` (every code and test file with its module, kind and import counts, and the import edges among them, in one answer) and `graph.changed` (the files the working tree changed against `HEAD`); `beacon graph map` and `beacon graph changed` | The data for 11.3 | Merged on 2026-11-16 (419 tests on Windows, 418 on Linux). On the 10,000-file corpus a warm `graph.map` takes 61 ms in the daemon and its answer is 1.5 MB (10,100 files, 39,992 links); at most 20,000 files, most connected first. `graph.changed` uses the comparison of `impact --changed` (`impact::against_head`): an untracked file git does not ignore counts as added. Not yet run on a real repo | Done |
| 11.3 Repo map and overlays | A level above the modules: the whole repo as one scene, each module a cluster of its files. Two overlays worked out in the page from `graph.map`: the impact radius of a chosen file or module (what depends on it, coloured by distance) and the working tree's changed files with their users | "Add the functionality you see fit": the map answers where things are, the overlays answer Beacon's own question, what a change touches | Merged on 2026-11-16 (419 tests on Windows, 418 on Linux; the page only). The map is the tab's opening level in 3D (`level=map`); `&impact=users` or `needs` and `&changed=1` in the address. On a generated 20,000-file repo: layout 35 to 41 ms in the page, the impact walk under 1.5 ms, 60 fps on this machine's GPU, about 4 s from address to a ready map (a 4.2 MB answer). Counts of both overlays checked by script against an independent count from the `graph.map` JSON. Seen on monorepo (scratch home): the map reads at a glance, a large module's 200 files now fill the canvas, the impact of a module lights its dependents by distance. The fan of impact lines into the `no module` cloud is heavy. Not seen by a person in a visible browser before the merge | Done |
| 11.4 The graph filling the window | A `Full` button and the `F` key make the drawing cover the browser window, and it stays so while moving between the levels; the repo picker, the search box and the breadcrumb float at the top, the lists slide in over the right edge on a `Lists` button; the legend and the note are hidden | The user, 2026-11-16: "i want to be able to make the 3D view full screen to navigate a project". They chose the window over the browser's full-screen mode (Escape keeps its meaning; F11 gives the whole monitor) and the lists on demand | Merged on 2026-11-16 (448 tests on Windows, 447 on Linux, 103 page checks; the page only). Two classes on `<html>` make the page's main element a fixed grid over the window, so a move between levels never paints the normal layout; `graph3d.js` did not change. Two new page checks (`full window`, `full window narrow`), seen failing first. The 2D drawings in the normal layout are pixel-identical but for the bar, which has the new button. Seen in headless screenshots by the main session (map, lists open, module level after a move, 2D, search results). Known: with the lists closed, the overlays' spoken status line is inside the hidden lists | Done |

## The third audit

Added on 2026-11-16 on the user's request ("audit everything since the last audit, then use opus agents to debug, dedup, optimise"). It covers what was built after the second audit's last merge (`e508112`): wave 10 and wave 11.

| Step | What | Result | Status |
| --- | --- | --- | --- |
| 12.1 Review | Four reviewers, one per area, each in its own worktree and reproducing what it can: R, import resolution (`tsconfig` aliases), `impact --changed`, `graph.map` and `graph.changed`; H, the pre-tool hook, notes, subagent briefs and their install; M, the misses report, its panel in the page, the loading line and the favicon; W, the Graph tab in 3D with the repo map and overlays (starts when wave 11.3 is merged, since that code is still changing) | H: 18 findings (1 high), M: 14 (1 high), R: 12 (2 high), W: 24 (2 high); 68 in all, listed below | Done |
| 12.2 Fixes | Opus builders, one per area: each bug with a test that fails first; duplication removed with the tests passing before and after; speed with a measurement before and after | **Hook and shared rules, merged** (`fix/audit3-hook`, 433 tests on Windows, 432 on Linux): H1 to H18, M1, M6 and M9 fixed, each bug with a test that failed first. One module `src/rules.rs` now holds what a search for a name and a whole read are, for the hook and the misses report. Briefs carry path, lines, kind and name, no text of the files. After a hook answer the daemon brings that worktree up to date on a thread of its own. On a 20,002-file repo: a 1.5 MB prompt held the daemon's lock 33 s, now 5.7 ms; a search note 35.8 to 4.7 ms in the daemon; the hook's whole process with a brief 154 to 26 ms. **Misses, merged** (`fix/audit3-misses`, 439 tests on Windows, 438 on Linux): M2 to M5, M7, M8 and M11 to M14 fixed; M10 left, since nothing in the transcript format shows that records are copied across files (a read-only count command was given to the user). A name counts as known only when `locate` could return it (visible code files of the working tree, one definition per file and line), and only the names the logs searched for are looked up: on 11 worktrees of 90,000 symbols the report takes 0.09 to 0.34 s with no logs (1.7 s before) and 1.7 to 1.8 s with 100 transcripts (2.5 to 2.75 s). Files last written before the window are not opened (2.1 to 2.4 s down to 0.6 to 0.7 s on 2.4 GB of old logs). A log line is read without copying a result's text (peak on eight files of one 256 MB line: 3.9 to 5.5 GB down to 2.9 to 3.6 GB; the rest is the line buffer). The page keeps an error on a shared message line, and one unusable misses file no longer hides the Token use tab. **Resolution, merged** (`fix/audit3-resolution`; with all three merged, 448 tests on Windows, 447 on Linux): R1 to R12 fixed, and R13 (a closed pipe ends a command quietly, status 141). `impact --changed` now names the importers and tests of a file that lost symbols, no longer parses, or was deleted or renamed; it and `graph.changed` refresh on every call (about 80 to 100 ms more per call on 10,000 files: 28.5 ms before, 105.7 ms now); a `never_index` file's content at `HEAD` is never read; aliases of a referenced `tsconfig` resolve; a matched `paths` pattern with no file stops, as TypeScript does. Measured: 10,100 files staged as new 7.7 s down to 0.65 to 0.79 s, with another repo's `locate` waiting 0.36 s where it waited 8.1 s; a changed 3 MB file 2.4 to 4.1 s down to 17 ms; warm `graph.map` 66.8 to 34.9 ms. Left: `impact --changed` still runs under the daemon's one lock (moving its git reads out needs the handler restructured); a `tsconfig` that `never_index` matches is still read for its aliases. **Page, merged** (`fix/audit3-page`): W1 to W22 and W24 fixed, except W22a (the 2D and 3D force layouts cannot be one function without changing the 2D picture) and W23 (work redone per frame: no decision was taken, two parts were done with W6). The page checks are in the repo: `node tests/page/run.js <beacon>`, 70 checks ([development.md](development.md)). A left route's calls are aborted. On the 20,000-file map: a choice 42 to 52 ms down to 2 to 9 ms, with Impact 44 to 59 down to 3 to 11 ms; with 20,124 changed files a choice 179 to 237 ms down to 5 to 10 ms; with Pause pressed the view uses 1% of a core (33% before), and on software GL it goes still by itself (it used 12 to 15 cores for one frame a second) | Done |
| 12.3 Check | The three checks on both systems on the merged result; answers on a real repo compared between the builds before and after, in scratch homes | With the hook, misses and resolution fixes merged: the three checks pass on both systems (448 tests on Windows, 447 on Linux). 741 answers on monorepo (scratch homes, release builds of `e49f81a` and of `dev` after the three merges): `locate` for 120 names and 8 phrases in code, tests and docs, `impact` for 220 files and 220 symbols, `impact --changed`, every `graph.*` method, 12 packs. 698 identical. The 40 `graph.module` answers differ only in the order of `edges` (now the order of `graph.map`'s links); 3 `impact <symbol>` answers show one item fewer before `… N more`, since the cut now counts its marker (R10). Cold index of monorepo 20 s before, 23 s after. After the page's merge: the three checks pass again on both systems (448 and 447), the page runner passes 70 of 70 on the merged build, and the map and a large module were seen on monorepo | Done |

Findings of the third audit, by id (kind, severity). The reviewers' full texts, with the reproductions, were in the session's scratch folder and went to the fix builders; the fix commits name the ids.

H, the pre-tool hook:

- **H1** (bug, high): A large `Agent` prompt makes `brief` hold the daemon's lock for seconds to minutes
- **H2** (bug, medium): A note the hook gave up on is counted, logged and never delivered
- **H3** (bug, medium): A whole read of a path on an unreachable network host blocks the hook for up to 42 s
- **H4** (bug, medium): `cd sub && cat file` gets a note about another file, and a search aimed at another folder gets this repo's note
- **H5** (bug, medium): A brief puts up to 100 characters of repository text per symbol into the subagent's prompt, and the hook approves the changed call
- **H6** (bug, medium): The hook never syncs or refreshes: an unsynced worktree gets nothing, and notes state positions from an index of unbounded age
- **H7** (bug, medium): `brief` panics on a repo under a folder whose name changes length in lower case, and misses absolute paths there
- **H8** (test, medium): The pre-tool tests fail when the machine is busy: they assert a note that the 150 ms limit drops
- **H9** (speed, medium): Every `hint` and `brief` rebuilds a map of the whole view and scans every symbol name for an exact match
- **H10** (duplication, medium): `src/misses.rs` and `src/hook.rs` each parse "a search for one plain name" and "a whole read", and they disagree
- **H11** (duplication, low): `hint::exact` and `Code::of` restate `locate`'s scope filter and ranking
- **H12** (bug, low): An option value the hook does not know is taken as the search pattern
- **H13** (bug, low): `beacon init` panics on a `hooks.<event>` entry that is not an object, and writes `"hooks": null` into a user's group that has no handlers
- **H14** (bug, low): `doctor` says the `PreToolUse` hook is ok when `init` would rewrite it
- **H15** (bug, low): On Windows a `cat` of a Git Bash path gets no note, and the `PowerShell` tool is not covered at all
- **H16** (bug, low): A brief gives the test command with its `{files}` placeholder
- **H17** (docs, low): After install into a folder with no settings and then uninstall, empty entries stay and the backups hold Beacon's own entries
- **H18** (duplication, low): Test helpers copied again in `tests/hook.rs`

R, import resolution, `impact --changed`, `graph.map` and `graph.changed`:

- **R1** (bug, high): `impact --changed` says `no test covers the change` when a file's symbols were only removed, when it no longer parses, or when it was deleted or renamed
- **R2** (bug, high): Inside the refresh window `impact --changed` and `graph.changed` answer from before the edit: `nothing changed against HEAD` right after a change
- **R3** (bug, medium): `impact --changed` reads a `never_index` file's content at `HEAD` and prints its symbol names
- **R4** (speed, medium): `impact --changed` scans the whole view once per changed symbol and repeats all its work on every call, holding the daemon's lock
- **R5** (speed, medium): A changed TS/JS file over the indexer's 1 MB limit has its `HEAD` blob parsed in full on every call, and the result thrown away
- **R6** (bug, medium): Aliases set in a config that the folder's `tsconfig.json` only references are not resolved (create-vue's and Vite's layout)
- **R7** (bug, low): A `paths` pattern that matches but names no file goes on to `baseUrl`; TypeScript stops there, and the decision says this follows TypeScript
- **R8** (speed, low): `graph.map` copies its whole answer once more before returning it
- **R9** (speed, low): Each non-relative import is compared with every exact `paths` key in turn
- **R10** (duplication, low): `impact/changed.rs` writes again what `impact.rs` already has
- **R11** (duplication, low): Three more things done twice around the graphs
- **R12** (test (dead code), low): `Graph::entries()` and the `entries` field it returns have no caller

Found sound by R: the tsconfig parser (comments, trailing commas, a BOM, an `extends` cycle), the nearest config per worktree and both graphs following a config edit, `against_head` against `git status` in every state tried, the symbol comparison, the budget of `impact --changed`, `graph.map` against `graph.modules` and `graph.module`, the refusal of a relative `BEACON_HOME`.

W, the Graph tab in 3D:

- **W1** (bug, high): With reduced motion, choosing a node blanks the 3D scene
- **W2** (bug, high): Every visit to the map or a module level leaves a document listener that holds the whole answer and scene
- **W3** (bug, medium): A late `graph.changed` answer rewrites the address of a view that was left
- **W4** (bug, medium): The module level opens with none of its lines, and the Lines choice is undone by every overlay update
- **W5** (bug, medium): On the module level the overlays vanish from the drawing after a 2D/3D switch, and the impact's start file is in no address
- **W6** (speed, medium): Every overlay update rebuilds and re-uploads every edge
- **W7** (speed, medium): The Changed panel lists every changed file with no cut and is rebuilt on every choice
- **W8** (speed, medium): With lines shown the loop never idles; on software GL the opening view takes twelve cores for about one frame a second
- **W9** (test, medium): No check of the 3D page is kept in the repo, and two of the builder's assertions cannot fail
- **W10** (speed, low): The module layout compares all pairs for 300 steps with no limit on modules, on the map and again on the modules level
- **W11** (speed, low): The module level computes the 2D force layout while 3D is shown; the file and symbol levels build their SVG
- **W12** (bug, low): After a context loss, what the tab shows depends on when the level's answer arrives
- **W13** (bug, low): Choosing a search result on the map with ArrowDown and Enter drops the focus to the body
- **W14** (bug, low): Escape clears the choice in the view but not in `mount`; a 2D/3D switch chooses the module again
- **W15** (bug, low): On the map drawn in 2D, choosing a module makes the `3D` button open the module graph, not the map
- **W16** (bug, low): A key the canvas does not handle cancels the slow turn until the next input
- **W17** (bug, low): Three fingers on the canvas send the scene spinning
- **W18** (bug, low): The 3D view does not fit again when its box changes, and does not follow the pixel ratio while the loop sleeps
- **W19** (bug, low): Overlay results are not announced, the 3D view has no keyboard pan, and the canvas says it is an image
- **W20** (docs, low): Sentences that say the wrong thing
- **W21** (bug, low): The map's legend lists every kind, grey after the fifth, and shell names and legend entries are not clipped
- **W22** (duplication, low): Duplication
- **W23** (speed, low): Work done again every frame or every view that could be done once
- **W24** (docs, low): Dead code from today's waves

Found sound by W: every name stays text on all five levels (lists, label canvas, tooltips, address), no inline style, `eval` or remote load, no randomness in layouts; degenerate answers (0 or 1 file, 300 modules, self and mutual links) give no NaN; the impact counts equal an independent walk in both directions; GL objects are flat over 100 level changes, repo switches and 2D/3D switches; the fallbacks (WebGL2 refused, context lost and restored); addresses typed by hand and history. Seen outside its area: the page never aborts the calls of a route it left; `beacon graph map --json | head` panics on the closed pipe.

M, the misses report and the page's additions of wave 11.0:

- **M1** (bug, high): Rules 1 and 2 give a call the output of the whole command line, so `cat small.ts && <anything loud>` is a large whole read
- **M2** (bug, medium): Rule 4 takes a Beacon `read` of any file with the same extension as following the answer
- **M3** (bug, medium): A name counts as "known to Beacon" when `locate` would not return it, and the top list shows the size of `nothing found` as Beacon's answer
- **M4** (bug, medium): With two actions on one message line, an error is shown as a grey loading status and then erased
- **M5** (bug, medium): One transcript that disappears or cannot be opened aborts the whole report
- **M6** (bug, medium): Rule 1 misses searches that use `--exclude-dir`, `--iglob`, `--max-depth` or `grep.exe`
- **M7** (speed, medium): The report reads every symbol of every synced worktree before it looks at a log: 145 ms per worktree per 90,000 symbols
- **M8** (bug, medium): One misses file the page cannot use hides the whole Token use tab, the baseline included
- **M9** (duplication, medium): The rules for "a search for one known name" and "a whole read" exist twice and have drifted
- **M10** (bug, low): The same records in two transcript files are counted twice
- **M11** (speed, low): Files with no record in the window are parsed in full
- **M12** (bug, low): Memory is about twice the longest line per thread, with no cap: 3.9 GB for eight files of one 256 MB line
- **M13** (duplication, low): Small helpers copied instead of shared
- **M14** (docs, low): Docs and behaviour that disagree

Found sound by H: the hook never breaks a call (exit 0, empty stderr, at most one JSON line for every malformed or hostile input), gives up in time against hung and stopping daemons on both systems, never starts a daemon, keeps every field of the tool input in `updatedInput`, and installs beside a user's own hooks. Found sound by M: hostile log lines, the read-only opens, what the report holds (names and paths, no log content), hostile report strings shown as text in the page, the loading line with a single action.

Result of the third audit: 68 findings and 2 seen outside the areas; 66 fixed, each bug with a test or page check that failed first. Left: M10 (records copied across transcript files: no evidence that they occur), W22a and W23 (above). Not fixed and known: `impact --changed` still runs under the daemon's one lock; a `tsconfig` that `never_index` matches is still read for its aliases; `beacon baseline` still writes its report in place and parses old files. Not done at all: the hook in a real Claude Code session, the page in a visible browser by a person, an integrated GPU.

## After the third audit

Built on the user's requests from 2026-11-16 on, each wave audited (reviewers, fixes, a second look, a third where a fix touched more than its finding) and checked on both systems before it was installed. The decisions hold the detail and what each audit left; [handoff.md](handoff.md) has the session-by-session record. From 2026-11-21 the Cargo version is raised at each install; [upgrading.md](upgrading.md) says what each version changes for an existing install.

| Built | Decisions | Installed | Status |
| --- | --- | --- | --- |
| Rust, Python and Shell symbols; the Languages section | [0036](decisions/0036-rust-symbols.md), [0037](decisions/0037-python-symbols.md), [0038](decisions/0038-shell-symbols.md) | 2026-11-16 | Done |
| The daemon outlives sessions; the page keeps its address | [0039](decisions/0039-daemon-outlives-sessions-and-stable-page.md) | 2026-11-17 | Done |
| PHP symbols; imports and uses for Rust, Python and PHP (fourth to sixth audits) | [0040](decisions/0040-php-symbols.md), [0041](decisions/0041-imports-and-uses-for-more-languages.md) | 2026-11-17, 2026-11-18 | Done |
| The CLAUDE.md section `init` offers; the page read-only on the LAN | [0042](decisions/0042-offer-the-claude-md-section.md), [0043](decisions/0043-page-read-only-on-the-lan.md) | 2026-11-18 | Done |
| Answers for the caller's worktree; lenient answers; the ranking score; the whole-read note (seventh audit) | [0044](decisions/0044-answer-for-the-callers-worktree.md), [0045](decisions/0045-lenient-answers.md), [0046](decisions/0046-ranking-score.md) | 2026-11-20 | Done |
| The untracked walk only after writes; agents without Beacon's tools; short words; parent-folder paths (eighth audit) | [0047](decisions/0047-untracked-walk-after-writes.md) | 2026-11-20 | Done |
| The read gate (ninth audit, second and third looks); the hook's start-up measured | [0048](decisions/0048-read-gate.md), [0049](decisions/0049-hook-start-up.md) | 2026-11-21 | Done |
| JSON output for Dashboard, `impact --changed --base`, `run --timeout`, `beacon --version` (tenth audit, second look); version 0.2.0 | [0050](decisions/0050-json-for-dashboard.md) | 2026-11-21 | Done |
| The read gate's switch, global (`beacon repo read-gate`, the page's Settings) and per repo (`[hooks] read_gate`) (eleventh audit); version 0.2.1 | [0048](decisions/0048-read-gate.md) | 2026-11-21 | Done |
| `this.member`, `super.member` and the class's name as uses of methods for TypeScript and JavaScript (twelfth audit); version 0.2.2, index format 17 | [0051](decisions/0051-this-and-super-uses.md) | 2026-11-21 | Done |
| The architecture review's chosen proposals (artifact 34): A1 dedup per agent, A2 tools per repo, A3–A6 answers, D1–D3 daemon speed, L1 extractor safety, B2 docs diet, O1 `beacon upgrade`; the new page; `run --json` failures per test (fourteenth and fifteenth audits); version 0.2.5 | [0052](decisions/0052-new-page.md), [0053](decisions/0053-upgrade-command.md) and dated entries in 0008, 0010, 0011, 0020, 0024, 0029, 0041, 0047, 0048, 0050 | 2026-11-24 | Done |
| The page follow-up (artifact 44): the Graph tab's own scrolling lists column, Needs attention fixes and Fix all, the page in Taskapp's look; no version bump | [0054](decisions/0054-taskapp-look.md) and dated entries in 0023, 0052 | 2026-11-24 | Done |
| The usage review (artifact 90) and the rest of the architecture review (artifact 34): the prune cache, kept `impact --changed` answers, A7 ranking reasons, A8 measured and not adopted, the file-coverage bonus, D4 refresh off the lock, D5 change counters, D7 answers on read-only connections, the notice of a newer release, O2 failure kinds and the daily report (state step 9), page speed, L2 index format per language (format 18), L3 Rust `Type::item`, L4 uses through `self`/`$this`, L5 inherited members, the read gate's ranged reads, B1 test folders and one test binary (audits 16 to 35); version 0.2.6 | [0055](decisions/0055-impact-changed-cache.md) to [0071](decisions/0071-one-test-crate.md) and a dated entry in 0024 | 2026-12-01 | Done |
| The usage look of 2026-12-03 (two days of 0.2.6): the ledger and Activity count agents only (audit 36); `locate` ranking measured on 14 days of real logs: import lines, a named docs file first, pointer bodies cut (audit 37, three looks); the occurrences tool measured and not built; the read gate on Markdown files (audit 38); `read` by symbol name (audit 39); version 0.2.7 | [0072](decisions/0072-import-lines-cover-no-names.md) to [0076](decisions/0076-read-by-symbol-name.md) and dated entries in 0030, 0048 | 2026-12-04 | Done |
| The usage look of 2026-12-05 (Dashboard artifact 113): the read gate follows shell variables and a last `\| head`, holds back a whole `cat` after `cd`, and says how to get ready for an Edit (audit 43); the logs folders (audit 40); the occurrences tool measured again on every logs folder; leftovers: audit 40's tests, the Repos view's last call, three timing tests (audit 41); `impact` names one module of a single test binary (audit 42, two looks); TypeScript `this.m()` through `extends` (audit 44, two looks); version 0.2.8, TypeScript's index format 2 | [0077](decisions/0077-logs-folders-from-the-hooks.md), [0078](decisions/0078-typescript-inherited-methods.md) and dated entries in 0030, 0048, 0055, 0058, 0071, 0075 | 2026-12-05 | Done |
| The occurrences tool (audit 45, two looks) and the card map from Floorplan's ideas (Dashboard artifacts 127, 129, 130): the Graph tab's board with descriptions, outside packages, open in editor, front door, focus, search, copy for the agent, test and notes badges, semantic zoom (audits 46, 47 with two looks), Recent work, heat and agents miss this (audit 48, two looks); version 0.3.0 | [0079](decisions/0079-occurrences-tool.md), [0080](decisions/0080-the-card-map.md), [0081](decisions/0081-recent-work.md) and dated entries in 0010, 0033, 0034, 0042, 0043, 0075 | 2026-12-08 | Done |
| The board's lines (Floorplan's screenshots): each line its own port and lane, routed between card rows, colours by kind, gaps sized for the lines shown (Dashboard artifact 135); audits 49 (with a second look) and 50; version 0.3.1 | [0080](decisions/0080-the-card-map.md) (Lines section) | 2026-12-08 | Done |
| TypeScript uses the language server found and Beacon missed (TypeScript 7.0.2's references compared on dashboard and monorepo): lexical scopes, names destructured from a namespace or a dynamic import, a method's calls through an instance in the files using its class; no slower (index, graph build, `impact`, `locate` timed before and after); audit 51 with a second look; version 0.3.2 | [0082](decisions/0082-typescript-uses-by-scope-and-instance.md) | 2026-12-09 | Done |
| Safety (the user's picks 1, 3, 4 and 7): `impact` by text when nothing resolves, look-alikes in `locate`, a recorded write ends the refresh window, a note before the agent stops or hands back; audits 52 and 53, each with a second look; version 0.3.3 | [0083](decisions/0083-safer-answers.md), [0084](decisions/0084-a-note-before-the-agent-stops.md) | 2026-12-09 | Done |

## What was learned about monorepo

The spec's draft profile was checked against the repo on 2026-11-13.

| Spec draft | Found |
| --- | --- |
| Tests under `tests/{module}/**`, patterns `*.spec.*` | Unit tests sit beside the code as `*.test.ts(x)`; `tests/<home>/` holds only suite tests; no `*.spec.*` |
| `pnpm test -- {files}` | `./tools/test --only <check id>` (bash, Node 22). API tests have per-file ids such as `unit:inventory:tools/actTools.test.ts`; web tests run per shard, or directly with `pnpm exec vitest run <file>` |
| The manifest gives kind, summary and needs | `apps/api/src/modules/<tag>/manifest.ts` gives `kind`, `requires` (hard) and `uses` (soft) as static literals. No summary field; use the file's top comment. The web side has `contract.ts` |
| Open: where a component declares its public surface | `index.ts` on the API side; `contract.ts`, `surfaces.ts`, `facts.ts` on the web side; plus slots in the manifest |
| 70 worktrees | 94, inside the repo at `.claude/worktrees/` (ignored by git), so the untracked-file overlay must honour gitignore |
| (not covered) | 3,414 working files are CRLF while git stores LF, so modified-file detection must use git's own conversion |

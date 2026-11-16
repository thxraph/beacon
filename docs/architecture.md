# Architecture

Beacon is one Rust package that builds one binary, `beacon`. This page describes what exists in the repo today and, at the end, what the spec adds next. The intended behaviour of the finished tool is in the spec doc (see [README.md](README.md)).

## What exists today

| Module | Does |
| --- | --- |
| `src/cli.rs` | The clap command definitions. Every tool an agent will get also has a command here. |
| `src/main.rs` | Dispatch of every command. |
| `src/filekind.rs` | Classifies a path as code, test, docs, config, migration, generated or other, from the path alone. |
| `src/transcript.rs` | Summarises one Claude Code session transcript (JSONL) into token, tool and read figures. |
| `src/baseline.rs` | Finds transcripts in logs folders, aggregates them and writes the baseline report. |
| `src/misses.rs` | `beacon misses`: from the session logs, the repo list and the index (read-only), what sessions in tracked repos did around Beacon; the report and its JSON (see Misses in [benchmark.md](benchmark.md#misses)). |
| `src/bench.rs` | Runs suite tasks through headless Claude Code and records what each run cost. Holds the shell helper, one of the few OS-specific spots. |
| `src/report.rs` | Markdown table, number formatting and percentile helpers shared by the two reports. |
| `src/home.rs` | Beacon's state folder: `BEACON_HOME` if set, else `~/.beacon`. |
| `src/ipc.rs` | The daemon's local socket: its name for a Beacon home, listen and connect. OS-specific. |
| `src/daemon/` | The daemon (`mod.rs`): accept loop, protocol, `ping` and `shutdown`, log. `spawn.rs` starts it detached; OS-specific. |
| `src/client.rs` | The client a session uses: connects, starts the daemon on demand, and replaces it when the binary changed. |
| `src/git.rs` | Finds the worktree for a folder and reads its index entries, working-tree changes and blobs through gix. Never writes to the repo. |
| `src/store/` | The SQLite index database: schema, open, sync of one worktree's view, and the effective path-to-blob view. |
| `src/index/` | The indexer. Reads each not-yet-indexed blob, parses it with tree-sitter and stores its symbols, import edges, uses (`uses.rs`: import bindings, exports and what each symbol refers to) and full-text row; `md.rs` splits Markdown into sections. |
| `src/budget.rs` | The token estimate (bytes divided by four, rounded up) and the default budget of 800. |
| `src/pointer.rs` | Formats and parses the pointer line. |
| `src/locate.rs` | `locate`: finds and ranks candidates in one worktree's effective view and cuts them to the budget. |
| `src/docs.rs` | The docs layer: `locate --kind docs` over Markdown sections, and the section lookups `read` uses. |
| `src/read.rs` | `read`: the source lines for one or several targets (a pointer, or a path and a symbol name), following a stale pointer to the moved symbol. |
| `src/ops.rs` | The daemon's handler: `index`, `status`, `locate`, `read`, `pack`, `note`, `schema` and `impact` for the caller's worktree, the refresh window, each worktree's profile, modules, parsed schema and import graph in memory, the symbol graphs of the last four worktrees asked about, and a ledger row per `locate`, `read`, `note`, `schema`, `impact` and `pack`. |
| `src/schema.rs` | `schema`: the tables of the profile's schema dump, parsed by a statement scanner and kept in the daemon's memory (see Schema). |
| `src/impact.rs` | `impact`: the import graph built from stored import edges, the importers and tests of a file, and the users and tests of a symbol from the symbol graph; `impact/changed.rs` the symbols the uncommitted change touched against `HEAD`. |
| `src/tsconfig.rs` | The `paths` and `baseUrl` of the view's `tsconfig.json` and `jsconfig.json` files, and the specifiers they resolve for the import graph (see Impact). |
| `src/symgraph.rs` | The symbol graph of one worktree's view: which symbol or file uses which, resolved from the stored uses (see Impact), and the cache of four. |
| `src/graph.rs` | The `graph.*` daemon methods behind `beacon graph` and the page's graph, and the text the command prints (see The graph methods). |
| `src/profile.rs` | The per-repo profile: which file applies, its keys, the exclusions and the default budget ([profile.md](profile.md)). |
| `src/modules.rs` | Modules worked out from a worktree's view by the `directory`, `manifest` or `workspaces` adapter. |
| `src/mcp.rs` | `beacon serve --mcp`: the stdio MCP server an agent session starts. Forwards `locate`, `read`, `note`, `schema` and `impact` to the daemon. |
| `src/state.rs` | `<home>/state.db`: the versioned file of original data (the ledger, notes, the touch log and task packs), and the `beacon ledger` report. |
| `src/note.rs` | Notes: decisions, dead ends and handoffs per repo and branch, `--list`, `--delete`, and the resume block. |
| `src/pack.rs` | `beacon pack`: the module list, module packs, interface cards and contract cards (see Packs and cards). |
| `src/taskpack.rs` | Task packs: stored in `state.db`, resolved in the caller's worktree, saved and removed, and proposed from the hooks' touch log (see Packs and cards). |
| `src/hook.rs` | `beacon hook session-start`, `post-tool` and `pre-tool`, the commands Claude Code hooks run, and the hook part of `beacon ledger`. |
| `src/hint.rs` | The daemon's `hint` and `brief`: the pre-tool hook's notes beside searches and whole reads with their per-session caps, and the subagent brief behind the hook and `beacon brief` (see Hooks). |
| `src/init.rs` | `beacon init`: the proposed profile, the index step and the install step (see Init and doctor). |
| `src/settings.rs` | Beacon's entries in Claude Code's user settings: where the files are, install, uninstall, and recognising Beacon's entries. |
| `src/doctor.rs` | `beacon doctor`: the checks (see Init and doctor). |
| `src/registry.rs` | `<home>/repos.toml`: the list of tracked repos, their states and the policy for unlisted repos (see The repo list). |
| `src/repo.rs` | The daemon methods behind `beacon repo` and the page, and the text the commands print. |
| `src/ui.rs` | `beacon ui`: the daemon's HTTP listener, its access rules, the page's API (see The page). |
| `src/stats.rs` | The `stats.*` daemon methods behind `beacon stats` and the page's statistics tabs, and the text the command prints (see Statistics). |
| `src/desktop.rs` | Opening the default browser and listing Windows drives for the page. OS-specific. |
| `examples/fake_agent.rs` | A stand-in for `claude` used by the bench tests. |

Built commands: `beacon baseline`, `beacon misses` and `beacon bench` (described in [benchmark.md](benchmark.md)), and four that go through the daemon and print its text unchanged (the same text an MCP tool will return): `beacon index` (syncs the current worktree's view, then indexes the blobs not indexed yet), `beacon status` (what the store knows about the current worktree, without syncing, then a `daemon:` line), `beacon locate <query> [--kind code|tests|docs] [--module M] [--budget N]`, `beacon read <target> [<symbol>] [--and <target>]... [--budget N]` and `beacon pack [<name>] [--card] [--budget N]` with its task pack flags (see Packs and cards). `beacon note`, `beacon schema <name> [--budget N]`, `beacon impact <path | symbol | --changed> [--budget N]` and `beacon graph <modules | module | file | symbol | find | map | changed> … [--json]` (below) also go through the daemon. Outside a git worktree these fail before starting the daemon. An error from the daemon exits with status 1 and the message on stderr. `beacon serve --mcp` runs the MCP server (below; `serve` without `--mcp` is a usage error), `beacon ledger [--days N]` prints the usage ledger, `beacon brief <text...>` prints the block the pre-tool hook appends to a subagent's prompt for that text (through the daemon), and `beacon hook <session-start|post-tool|pre-tool>` is what Claude Code hooks run (see Hooks).

## Reading Claude Code transcripts

`transcript::summarize(path, filter)` streams one JSONL file line by line (the largest real file is 380 MB) and returns a `RunStats`. The format is internal to Claude Code and can change, so unknown record types and fields are ignored, and a line that fails to parse is skipped and counted.

Rules that matter:

- **One API response is several lines.** Each content block is its own `assistant` line with the same `message.id` and the same usage. Usage is counted once per `message.id`.
- **A run is one file.** A main session is `<project>/<sessionId>.jsonl`; a subagent run is `<project>/<sessionId>/subagents/agent-<id>.jsonl`, with its agent type in the sibling `.meta.json`. Subagent usage is only in the subagent files.
- **Tool output size** is the byte length of the `tool_result` content (a string, or the text blocks of a list). Image blocks are counted separately and add no bytes.
- **Filters** apply per record: a cutoff timestamp, and a list of folders the record's `cwd` must be inside (matched on a path-segment boundary, case-insensitively).
- **Categories:** `Read`; `Grep` and `Glob` as search; `Agent` and `Task` as subagent; `mcp__*`; everything else other. A `Bash` or `PowerShell` call is classified by its leading command: the first pipeline stage of the first segment that is not `cd`-like. `sed -n`, `cat`, `head`, `tail` are reads; `grep`, `rg`, `find`, `ls`, `git grep` are searches; test runners anywhere in the command make it a test run.
- **Repeat reads:** a Read of a file already read in the same run, with no Edit or Write to it in between.

## State on disk

Beacon's own state lives in `~/.beacon/`, or in the folder named by `BEACON_HOME`, which must be an absolute path: any other value (`state`, or `D:state` on Windows) makes every command that needs the home fail with `BEACON_HOME must be an absolute path: <value>` and create nothing (the hook commands still exit 0 and print nothing), since a relative home would land inside the folder Beacon runs in, a repo included, and the daemon, which runs in its home, would resolve it again elsewhere. Tests set `BEACON_HOME` per spawned process.

| Path | Holds |
| --- | --- |
| `~/.beacon/index.db` | The index store (below). Rebuildable from git |
| `~/.beacon/state.db` | The ledger, notes, the hooks' touch log and task packs (below). Original data: never dropped |
| `~/.beacon/repos.toml` | The repo list (below). Original data, edited by `beacon repo`, the page or by hand |
| `~/.beacon/reports/` | Baseline and misses reports with their JSON, one per day run |
| `~/.beacon/logs/` | The full output of the last runs of `beacon run`, 50 kept plus the newest |
| `~/.beacon/bench/<suite>/` | A benchmark suite: settings, tasks, results, throwaway worktrees, and the private repo copy |

## The index store

Everything derived from file content is stored once per git blob hash, so identical content in many worktrees, branches or repos is indexed once. The design and its trade-offs are in [decision 0005](decisions/0005-index-store.md).

| Table | Key | Holds |
| --- | --- | --- |
| `repo` | Common git dir | One row per repository |
| `worktree` | Root folder | Its repo, and the size and time of its git index file at the last sync |
| `blob` | Content hash | Kind (from `filekind`: of the path it was first seen at, then of the path the indexer last skipped it through), state (0 = not yet indexed, 1 = indexed, 2 = skipped, 3 = excluded by the profile's `never_index`), and the language, line count and byte size of an indexed blob |
| `view` | Worktree, path, source | The hash at that path. Source 0 = git index entry, 1 = overlay (modified, untracked, or deleted with a NULL hash); an overlay row whose hash Beacon computed also keeps the file's size and modification time |
| `left_out` | Worktree, path | The untracked folders the last sync left out (below) |
| `symbol` | Id | A blob's top-level declarations and class members: name, kind, parent, signature, line range, exported flag and doc line |
| `import_edge` | Blob | Each module specifier the blob imports, as written |
| `uses` | Blob (the row id) | For a TypeScript, TSX or JavaScript blob with any: its import bindings, its exports that are not a declaration, and what each symbol refers to, as written, in one compact row (see Impact) |
| `doc_section` | Id | A Markdown blob's sections: level, trail, start line, end line and own end line (see Docs layer) |
| `text_fts` | Rowid = blob id | FTS5 trigram index of the blob's text: which trigrams it holds, without positions (below). Contentless: the text itself stays in git |

`store::sync` brings one worktree up to date in a single transaction: it re-reads the git index only if that file changed, replaces the overlay from a fresh status, and adds unseen hashes to `blob`. `store::effective` returns the view with the overlay applied.

**What the overlay holds.** The overlay is every modified, deleted and untracked file, with three limits (decision [0023](decisions/0023-large-untracked-folders.md)):

- **Large untracked folders are left out.** Untracked files are found the way `git status` shows them: a folder that holds no tracked file is one entry (the topmost such folder) and is not walked by the status. For each such folder the sync counts its untracked files that git does not ignore, stopping at 501. A folder with more than 500 (`git::UNTRACKED_FOLDER_LIMIT`) is left out whole: none of its files is read or enters the view, and it is listed in `SyncStats::left_out`, stored in `left_out`, and named by `beacon index` and `beacon status` as `left out <folder>/: more than 500 untracked files` (`beacon doctor` repeats it as a note). A folder of 500 or fewer is expanded file by file. Untracked files directly inside a folder that holds a tracked file are always kept; so once a file of a left-out folder is added to git's index, its untracked files directly beside it enter the view and each of its sub-folders without a tracked file is counted on its own.
- **`never_index` applies before reading.** A modified or untracked file matching the profile's `never_index` is not read or hashed by the sync and gets no overlay row (a tracked one keeps its index row). The profile's `[schema] source` is exempt, since `schema` reads it through the view.
- **Unchanged files are not read again.** A file Beacon hashes itself (untracked, or a conflict, intent-to-add or type change) keeps its size and modification time in its overlay row; the next sync reuses the hash when both are unchanged and reads only new or changed files. Modified tracked files keep the hash git's status computes. The blind spot: a file rewritten with the same size and its modification time restored keeps its old hash until either changes, and so does an unchanged file whose clean conversion changed (a new `.gitattributes` rule). When `read` or the indexer finds such a file's content does not match the kept hash, the row's size and time are dropped, so the next sync hashes the file again.
- **The count never enters an ignored folder.** It is a walk restricted by the pathspec `:(literal)<folder>`, and gix walks into an ignored folder that a pathspec matches (git does the same for an ignored path named on its command line); the main walk, which has no pathspec, does not. The count's delegate refuses to enter an ignored folder, so an ignored `node_modules` inside an untracked folder is not read. Nothing in it could count: git cannot re-include a file below an excluded folder.
- **A left-out folder is not counted again while nothing it depended on changed.** The count stops at the 501st untracked, not ignored file, but it classifies every ignored file and every folder it meets on the way, so a folder whose first parts hold mostly ignored content is walked far before it stops (on a real repository, 11,000 directories and 70,000 entries, about a second). After a count that leaves a folder out, the store keeps in memory a proof (`git::Proof`): the size and modification time of every folder from the left-out folder down to each of the 501 files it counted, of every `.gitignore` in those folders and in the folders above the left-out folder, and of `info/exclude` and the user's excludes file (`core.excludesFile` or its default), with those files' paths. The next sync stats those paths, in parallel; if every stamp is the same, the folder is left out again without a walk. Adding, removing or renaming anything in a folder changes the folder's time, so a counted file that was deleted, a new `.gitignore`, or a `.git` that makes a folder a nested repository all show; an edited `.gitignore` or exclude file shows by its own stamp. Any difference counts the folder in full as before. The blind spots are those of modification times: a change that restores a folder's or file's time, or a file system that does not update a folder's time when its entries change. A daemon start has no proofs, so its first sync counts every folder.
- **A file that cannot be read is left out.** An untracked or other file the sync must hash itself but cannot open or read (held open without sharing on Windows, no permission) gets no overlay row, so it is not in the view; the next sync tries again. The indexer leaves a content it cannot read (that file, or a blob missing from a partial clone) pending, and the text stage of `locate` skips a file it cannot read instead of failing the answer.
- **A file is hashed as a stream.** A file that no clean filter changes is hashed as it is read, so a large untracked file does not cost its size in memory (1 GiB: 1.2 s and 13 MB of daemon memory, against 3.6 s and 2 GB when it was read whole). A file a filter converts (`core.autocrlf`, `eol`, `ident`, a filter driver) is still held whole by gix's filters while it is hashed, as `git hash-object` holds it: with `core.autocrlf=true` the same file took 2.7 s and 1 GB (6 s and 3 GB before). The indexer checks a blob's size from its object header and a working file's size while hashing it, before reading either whole.
- **An unchanged overlay is not rewritten.** The sync compares the new overlay rows and left-out folders with the stored ones and writes only when they differ; when neither the index rows nor the overlay changed, it skips the search for hashes without a blob row and reports `SyncStats::changed = false`.

**What the store keeps in memory.** Besides the proofs above, `Store` counts a generation, bumped by a sync that changed a view, by every batch of indexing, and by a prune that removed anything. `store::files_shared` keeps each worktree's effective files and returns them again while the generation is the one they were read at. `store::symbols_named_like_in` keeps each indexed blob's symbols (with the row id and the name in ASCII lower case) and matches names in memory, in row order, as `name LIKE '%text%'` would; an indexed blob's symbols never change, and a prune that removes blobs drops them all, since a removed blob's id can be given to the next new blob. Only the daemon writes `index.db`, so these never miss a write from elsewhere.

**The full-text table.** `text_fts` is `fts5(body, content = '', contentless_delete = 1, detail = none, tokenize = 'trigram')`. Every indexed blob gets one row: code, tests and Markdown docs up to 1 MiB that are not binary. `detail = none` stores, per trigram, only the ids of the blobs holding it, with no positions, counts or columns; that makes the table about a tenth of its size with positions (decision [0025](decisions/0025-index-size.md)). The price: FTS5 refuses phrase queries on such a table, and a trigram tokenizer query of more than three characters is a phrase. So `store::blobs_containing` asks for every trigram of every term (`"ses" AND "ess" AND "ssi" AND …`) and gets every blob that holds them all, a few of which do not hold the term itself, in id order; `rank` is always 0. Terms under three characters match nothing, as before. The text stage checks and orders what comes back by reading it (Locate and read, below).

**Size.** On the generated corpus of `tests/index_size.rs` (3,020 files, 48 MB: Beacon's own Rust and docs with identifiers varied, the TypeScript and SQL fixtures, 20 markup files of 0.4 to 1 MB) the file is 12 MB, of which the trigram table is 7 MB, symbols 2.4 MB with their indexes, doc sections 0.3 MB, the view 0.3 MB and free pages about 1.7 MB. With positions it was 100 MB, 94 MB of it the trigram table. `beacon status` shows the file's size as `index file:`; `beacon status --sizes` (hidden) opens `<home>/index.db` read-only, without the daemon, and prints the bytes of each table and index, the free pages and the total.

**Cleanup.** `store::prune` removes, in one transaction, the worktrees whose root folder no longer exists (their view rows, then repos left with no worktree) and every blob that no view row references, index or overlay, with its symbols, import edges, uses, doc sections and full-text row. `beacon index` prunes after indexing and prints `pruned <N> worktrees, <M> blobs`; the automatic refresh before `locate` and `read` prunes on the daemon's first refresh and then at most once an hour. There is no grace period and no `VACUUM`: freed pages are reused by later indexing, and `beacon status` shows the size of `index.db`. See [decision 0014](decisions/0014-index-cleanup.md).

## The daemon

There is one daemon per Beacon home. `beacon daemon` runs it in the foreground; normally a client starts it on demand as a detached process, and `beacon daemon --stop` stops it: it sends `shutdown` and returns once the daemon's process has exited (`stopped ...`), or after 15 seconds saying the daemon is still finishing requests. `beacon status` ends with a line saying whether it is running. The design is in [decision 0006](decisions/0006-daemon-transport.md).

- **Socket.** The name is `beacon-<16 hex>`, an FNV-1a hash of the home folder's identity. It is a named pipe on Windows and an abstract Unix socket on Linux, so there is no socket file. Only one process can bind the name, which keeps the daemon single: a second one exits with "a Beacon daemon is already running".
- **Protocol.** Newline-delimited JSON, many requests per connection, answered in order. A request is `{"id", "method", "params"}`; the response is `{"id", "result"}` or `{"id", "error"}`. A line that does not parse gets an error with a null id, and the connection stays open. So does a line that is not UTF-8 (it is not decoded lossily: a replaced character in a path would answer about another file) and a line longer than 4 MiB, whose rest is read and dropped up to its newline.
- **Methods.** `ping` returns the pid, the uptime in seconds, the executable's stamp and the version. `shutdown` replies, stops accepting, lets requests in progress finish, and exits. A request that arrives on an open connection while the daemon stops gets no answer: the connection is closed, so the client treats it as a lost connection and reconnects. Every other method goes to the handler passed to `daemon::run`; `beacon daemon` passes `ops::Ops`, which answers `index`, `status`, `forget` and the six tools `locate`, `read`, `pack`, `note`, `schema` and `impact` (below), the `repo.*` methods (The repo list), the `stats.*` methods (Statistics) and the `graph.*` methods (The graph methods), and `ui`, which starts the HTTP listener (The page). A handler error or panic becomes an error response.
- **The handler.** Every request carries the caller's `cwd`; the handler finds the worktree from it, so pointers always describe the caller's own files. The daemon owns one `Store` behind a mutex, so requests are answered one at a time. The tools', `index`'s and `status`'s result is one string of text; the `repo.*`, `stats.*` and `graph.*` methods answer JSON, which their commands turn into text.
- **Connecting.** `ipc::connect` fails at once when nothing listens. While the name exists but has no free instance (a busy daemon, or on Windows one that is stopping and finishing a request) it retries for up to 5 seconds, then gives up. Each try waits for nothing; on Windows the pipe is opened directly, because `interprocess`'s local-socket connect ignores its wait mode there and waited for a free instance until the stopping daemon exited (41 seconds measured).
- **Start-up wait.** A client waits up to 15 seconds for a daemon it spawned to listen; a freshly built binary's first start has taken over 5 seconds on Windows. A daemon that fails before it listens (a `BEACON_REFRESH_MS` that is not a number, a name it cannot bind) writes the error to `daemon.log`, and the client's `did not start` error points there. The client does not stop waiting early when its daemon exits: one that loses the race for the name exits at once too, while the winner, or a stopping daemon's successor, is about to listen.
- **Restart.** The stamp is the size and modification time of the daemon's executable, taken at start. A client whose own executable has a different stamp shuts the daemon down, waits up to 15 seconds for the old process (its pid from `ping`) to exit, and starts a new one, so a rebuilt binary takes over. It waits for the process, not for the name: on Linux the name is free as soon as the old daemon stops listening, while it may still finish a request and write `index.db`.
- **Log.** One line per start, stop and error, appended to `<home>/daemon.log`. When the file has grown past 5 MB, the next line first renames it to `daemon.log.1` (replacing an older one), so at most one old log is kept.
- **Trace.** When the daemon's environment has `BEACON_TRACE=1` (read once at start, like `BEACON_REFRESH_MS`, so it comes from the client that started the daemon; stop the daemon to change it), every request appends one more line to `daemon.log`: `trace <method> total=<ms>` followed by ` name=value` pairs in the order they finished (`src/trace.rs`). A value with a decimal point is milliseconds spent in that phase; a whole number is a count. Off, each phase costs one thread-local check.

  | Name | Phase |
  | --- | --- |
  | `discover`, `lock` | Finding the worktree from `cwd`; waiting for the store mutex (and opening `index.db` on the first request) |
  | `profile` | Checking the profile files' stamps, loading the profile when they changed |
  | `sync.begin`, `sync.tracked`, `index_reread` | The repo and worktree rows; the git index stamp, and re-reading the index entries when it changed (`index_reread=1`) |
  | `sync.known` | Loading the overlay rows whose hash can be reused |
  | `git.open` | Opening the repository and its index for the status |
  | `git.status`, `status_read`, `status_bytes`, `racy_clean`, `to_update` | Comparing tracked files with the working tree, and the files and bytes it read to do so |
  | `git.walk`, `walk_dirs`, `walk_seen` | The main untracked walk, with its directory reads and entries seen |
  | `git.count`, `folders`, `count_dirs`, `count_seen`, `count_returned`, `rechecked` | The per-folder counting walks: the folders counted, the directories read, the entries classified and those handed back (not ignored), and the left-out folders whose proof still held, so they were not counted |
  | `git.hash`, `untracked`, `hashed` | Stat of the untracked files and reading and hashing the new or changed ones |
  | `sync.write`, `sync.commit` | Replacing the overlay and adding new blobs; the commit |
  | `index`, `indexed` | Indexing the new blobs, and how many were looked at |
  | `refresh` | The whole refresh, the phases above included |
  | `modules` | Listing the view and recomputing the modules when the view or profile changed |
  | `prune` | The store cleanup, when it ran |
  | `files`, `view_files`, `scope` | `locate`: loading the worktree's file list, with its count; filtering it and picking modules |
  | `symbols`, `symbol_rows` | `locate`: the symbol-name lookups, with the rows they returned |
  | `fulltext`, `fts_rows`, `fulltext_read`, `text_files` | `locate`: the full-text query and `fulltext::best` reading candidates to keep the best 30: the candidates in the view, the files read, the files kept |
  | `text` | `locate`: matching the kept files' lines (their text is the one `fulltext::best` read) |
  | `score`, `hits` | `locate`: the path stage, scoring and sorting, with the hits kept |
  | `format` | `locate`: the pointer lines and the budget cut |
  | `headings`, `section_rows`, `fulltext`, `text_files`, `text`, `paths`, `path_files`, `score`, `hits`, `format` | `locate --kind docs`: the trail lookups with the rows they returned; `fulltext::best` and the files kept; matching their lines; the path stage with the files it took a first section from; ranking with the sections kept; the pointer lines |
  | `symbol_graph` | `impact` of a symbol and the `graph.*` methods: building the worktree's symbol graph, when it was not kept for the current view |
  | `ledger` | Writing the ledger row |

## The repo list

`<home>/repos.toml` lists the repos Beacon tracks; `src/registry.rs` reads and writes it. Decision [0027](decisions/0027-repo-list-and-states.md) records why, and [ui.md](ui.md) describes every command.

- **States.** A listed repo is `active` or `paused`; any other is `unlisted`, served while `unlisted = "track"` (the default, also with no file) and not while `unlisted = "ignore"`. Paths are compared as profile paths are (`profile::same_dir`).
- **In the daemon.** `Ops` keeps the parsed list with the file's size and modification time and reads it again when they change, or right after the daemon wrote it. Before `locate`, `read`, `pack`, `schema`, `impact`, `note` and `index`, after finding the worktree, a repo that is not served gets one line of text and nothing else happens: no sync, no store access, no ledger row. `status` adds a `state:` line after `worktree:`.
- **Outside the daemon.** Both hooks read the list themselves and do nothing for a repo that is not served (or when the file does not parse). `beacon serve --mcp` reads it once at start: for a repo that is not served it sends no `instructions` and an empty `tools/list`, and refuses `tools/call`; a folder outside git, or a list that does not parse, counts as served. `beacon doctor` prints the state.
- **Writes.** `toml_edit` keeps comments and order; the result must parse; it is written to `repos.toml.<pid>.tmp` and renamed over the file.
- **Methods.** `repo.list`, `repo.add`, `repo.remove`, `repo.pause`, `repo.resume`, `repo.worktrees`, `repo.forget`, `repo.sync`, `repo.exclude`, `repo.folders` and `repo.unlisted` (`src/repo.rs`) take JSON parameters and answer JSON; `beacon repo <sub>` sends them with its working folder as `cwd` (relative paths are joined to it) and prints `repo::render`'s text. `<repo>` is resolved as the name or common dir of a known repo first (listed, in the index, or the caller's own), and only when none matches as a path inside a repo. A repo's name is its profile's `[repo] name`, else `profile::repo_name`. `beacon init` calls `repo.add` instead of writing the profile and indexing itself, and prints the same lines.
- **Forgetting.** `store::drop_worktree` deletes one worktree's view, left-out rows and row (and its repo row when it was the last), drops its file list and proofs and bumps the generation. `Inner::forget_root` drops its refresh time, profile and modules, schema, import graph, symbol graph and skipped-indexing note; `repo.forget` and `repo.remove` also forget the sessions that last read there (`Served::forget_worktree`), then prune. `repo.pause`, `resume`, `add` and `exclude` call `forget_root` for the repo's worktrees, so the next call reloads and refreshes.
- **Profile edits.** `repo.exclude` edits the home profile with `toml_edit`. An in-repo profile is copied first with `[repo] path` set; with none, `init::propose` gives the base. The new text is written to a temporary file beside it (not ending in `.toml`, so a lookup never reads it), parsed with `profile::parse`, and renamed into place only if it parses.

## The page

`beacon ui` and its access rules are described in [ui.md](ui.md); decision [0028](decisions/0028-browser-ui.md) records why. In short: the daemon method `ui` (handled in `main.rs`, which holds `Ops` in an `Arc`) starts a `tiny_http` listener on `127.0.0.1:0` once, with a 32-byte token, and returns `http://127.0.0.1:<port>/?t=<token>`. One thread takes requests and starts a thread per request. `/`, `/app.css`, `/app.js`, `/graph.js` and `/graph3d.js` are the embedded files in `assets/ui/`; `/api/<method>` runs a `repo.*`, `stats.*` or `graph.*` method through `Ops::handle`, or the page-only `daemon` and `fs.list`; no other daemon method is reachable from the page. Page requests pass the same gate as socket requests (`daemon::Gate`, held by `Ops`): counted as in progress, so a `shutdown` waits for them, refused with `the daemon is stopping` once it was sent, and a panic is answered as an error. The listener lives until the daemon exits.

## Statistics

`src/stats.rs` answers five daemon methods with JSON; `beacon stats <overview|activity|baseline|bench|misses> [--days N] [--repo R] [--json]` sends one (working outside a repo) and prints `stats::render`'s text, or the JSON with `--json`. The page's Overview, Activity, Token use (`stats.baseline` and `stats.misses`) and Benchmark tabs call the same methods. They only read what Beacon already records; [ui.md](ui.md#statistics) says what each figure means.

- **`stats.overview`.** The daemon (version, pid, uptime, home); `index.db`'s pages by table from `store::table_sizes` grouped into search text (`text_fts*`), symbols, symbol uses (`uses`), doc sections, views, the rest and free space, their sum, and the file's own size (smaller while pages sit in the write-ahead log); totals from `repo.list` (repos by state) and the store (worktrees, effective view rows, blobs by state, symbols, doc sections); and a list of sentences that need attention: a repo folder or worktree that is gone, a folder left out for size, a profile that does not parse, blobs of a repo still to index.
- **`stats.activity {days, repo}`.** `days` (default 7) whole days ending today, cut at midnight in the machine's local offset when `time` can read it (on Linux it cannot in the multi-threaded daemon, so there it is UTC; the answer's `zone` says which, and the offset is today's, so a daylight-saving change shifts older days by an hour); 0 for everything. `repo` is a stored common dir or anything `beacon repo` resolves. The ledger part uses the same queries as `beacon ledger` (`State::calls`, `state::by_tool`, `State::read_whole`, `State::sessions`), with percentiles from `report::percentile`; the hook part uses `hook::figures`, the query behind the hook part of `beacon ledger`. Sessions counted exclude `cli`. With no hook rows in the period the answer says why instead of giving zeros.
- **`stats.baseline`.** The newest `<home>/reports/baseline-<date>.json` (see Baseline JSON in [benchmark.md](benchmark.md)); with only a Markdown report, its path and date and a message to run `beacon baseline` again. The Markdown is never parsed.
- **`stats.misses`.** Every `<home>/reports/misses-<date>.json` that `beacon misses` wrote, newest first (`reports`: file and date), and the newest one's figures (`report`, see Misses JSON in [benchmark.md](benchmark.md#misses-json)); with none, an empty list and a message to run `beacon misses`. The text of `beacon stats misses` is the newest report's Markdown, rendered again from its JSON.
- **`stats.bench`.** Per suite folder under `<home>/bench/`, the newest `results/<stamp>/` holding a `runs.jsonl`: each run (task, arm, status, passed, turns, input tokens as uncached + cache write + cache read, cost), and for each task with runs in both arms the median turns and input tokens per arm, over the runs `bench::counts_toward_medians` keeps, as in the bench report. Read-only.
- **Reading `state.db`.** `stats.activity` opens the file read-only per request (WAL lets it read beside the daemon's writer) instead of taking the daemon's own connection, which records every tool call; [decision 0030](decisions/0030-stats-read-state-on-the-side.md). `stats.overview` takes the store mutex for a few counting queries.
- **Empty data.** A missing file, an empty table or an empty home gives a well-formed answer with zeros, empty lists or a message, never an error.

## Locate and read

Decision [0008](decisions/0008-locate-ranking-and-pointers.md) records why these work as they do.

**The pointer line.** One line per result, parts separated by two spaces:

```
src/cart.ts:8-10  Cart.total(): number  # Sum of the items.  [2c86f1a]
```

The path is repo-relative with `/`, lines are 1-based and inclusive, and the bracket holds the first 7 hex characters of the blob hash the pointer was built from. The signature is the stored one without a leading `export` or `export default`; a method gets its class before its name. `  # <doc>` is there only when the symbol has a doc line; the doc line has its whitespace collapsed and is cut to 200 characters, like a signature. A text hit outside any symbol shows the matching line instead (trimmed, at most 160 characters), and a file hit shows `file` over the whole file. `pointer::parse` accepts a whole line or just `path:start-end`, with or without `[hash]`.

**Finding candidates.** Only the caller's effective view counts (the overlay wins), and only indexed blobs of the asked kind: `code` by default, `tests` for test files. A file's kind is the one `filekind` gives its path in the caller's view, so one content at a test path and at a code path is a test at the one and code at the other. The indexer reads a content through a path whose kind is indexed; a content skipped for the kind of every path it had (generated, config, …) is looked at again when it appears at a path of an indexed kind, while one skipped for its size or for being binary stays skipped. `docs` is answered by the docs layer (below). Files the profile excludes from search or from indexing are never candidates, and `--module` keeps only that module's files (see Profile and modules). The query is split on whitespace. Each word's ends are cleaned: characters other than letters, digits, `_` and `$` are stripped from its start and end, then a possessive `'s` or `’s` (`invitation's?` becomes `invitation`; `Cart.total` and `user_id` keep their inner characters). Words are lower-cased and those shorter than 2 characters are dropped. Then these English question and function words are dropped, unless nothing else is left: where, what, which, who, how, why, when, are, was, does, do, the, an, of, on, to, for, and, or, with, that, this, it, be; when the first word is where, what, which, who, how, why or when, `is` and `in` are dropped too. A query of one term keeps it, and stage 1 compares the whole query as typed, and a one-word query also with its ends cleaned (`budgetStop?` finds `budgetStop`) (decision [0029](decisions/0029-multi-word-ranking.md)).

| Stage | Finds | Score |
| --- | --- | --- |
| 1 | Symbol name equal to the whole query | 100 (same case), 90 (ignoring case) |
| 2 | Symbol name equal to, starting with or containing a term, ignoring case | 80, 60, 45; +10 per further term in the name, signature or doc |
| 3 | Blobs containing every term of 3+ characters (the 30 best, below); each matching line points at the smallest symbol around it | 35, +3 per extra matching line in that symbol (at most +15); 25 for a line outside any symbol; at most 3 per file |
| 4 | Files whose path contains a term | 20; 70 when the file name up to its first `.` equals the whole query or a term, ignoring case |

**The 30 best blobs for stage 3** (`fulltext::best`, also used by `locate --kind docs`). The trigram table's candidates are cut to the files in scope; if more than 500 remain, the 500 with the fewest lines are kept. They are read in parallel, and a blob whose text, lower case, does not contain every term is dropped. The rest are ordered by the number of lines holding every term, then the number of lines holding some term (both most first), then fewest lines, then blob id, and the first 30 are kept. This replaces FTS5's bm25 `rank`, which needs positions.

Every candidate whose path contains a term gets +8. Stage 1 hits always rank first. With two or more terms the others are then ordered by coverage before score: the number of distinct terms found, ignoring case, in the hit's own text or its path (a symbol's name, parent, signature and doc; a text hit's line, or its enclosing symbol's name, parent, signature and doc; nothing but the path for a file hit). A symbol in one of the 30 files stage 3 read also covers the terms (3+ characters) on its own lines, the lines whose smallest enclosing symbol it is, when it is at most 40 lines, is not a `const` holding a value, and already covers a term by its own text or path (decision [0029](decisions/0029-multi-word-ranking.md)). With two or more terms, the 3 text hits a file gives are the ones covering most, then the best scored. Ties go to exported symbols, then code before tests, then the shorter path, the path, the start line. One pointer is kept per path and start line, the best scored.

**The budget cut.** Lines are added in rank order while the estimated tokens of the answer stay within the budget (800 by default, or the profile's `[budgets] answer`), always at least one. A `modules:` line, when there is one, comes first and counts in the budget. If any were cut, a last line says `… N more left out (budget B)`. Nothing found gives `nothing found for "<query>"`.

**Read.** `read` takes a pointer (a whole line or `path:start-end`, with or without the hash) or a path and a symbol name (`name` or `Class.name`; when several symbols share the name it returns the first and a last line counting the rest). It answers a header `<path>:<start>-<end>  [<hash7>]` and then the source lines, unnumbered and unmodified, cut at the budget (800 by default) with `… N more lines (read <path>:<next>-<end> for the rest)`. A first line that alone is over the budget is cut there and ends with ` … (line cut to the budget)`. A file over 16 MiB is refused with `<path> is larger than read serves (16 MiB)`, checked before the file is read. Text is read from git, or from the working tree after git's clean conversion for overlay files, never from the database. A target can also be `path#symbol`, the form task packs use; it is read as the path and the symbol name.

**Several targets.** One `read` call can take several targets: `target` (with `symbol`) first, then each of `targets` (on the command line, each `--and`). The answer is each target's answer as above, in the order given, separated by one empty line. A target that fails gives its error as one line in its place; the others are still served. One target answers exactly as before, and its error fails the call. With several, an explicit `budget` is for the whole answer. Without one, the budget is the answer budget (the profile's or 800) times the number of targets, at most four times the answer budget. Targets are served in order, each cut to what is left. When what is left cannot hold a target's header and its first three lines, that target and the ones after it are named on one last line, `… N more left out (budget B): <path>:<start>-<end>, <path>#<symbol>, …`. As with every cut, the `…` lines are not counted against the budget. See [decision 0026](decisions/0026-read-several-targets.md).

**Stale pointers.** When the pointer's hash is not the file's current hash in the caller's worktree, its line numbers are never served. The old blob is found by the hash prefix, then the symbol in it whose range is exactly the pointer's range (a `file` pointer, which starts on line 1 like a symbol may, matches none), then the symbol with the same name and parent in the current blob (the nearest to the old start if there are several). The header carries the new range followed by `  (moved)`. If the old blob is unknown, no symbol spanned that range, or the symbol is gone, the answer is the error `stale pointer: <path> changed and <what is missing>; run locate again`.

**The refresh window.** Before `locate` and `read` the daemon syncs the calling worktree and indexes its new blobs, unless it did so less than `BEACON_REFRESH_MS` milliseconds ago (default 2000; `0` refreshes every time). The value is read from the daemon's environment when it starts, which is the environment of the client that started it. `index` always refreshes; `status` never does, and reports how many refreshes this daemon made for the worktree. Inside the window an edit is not seen yet: `locate` answers from the last refresh, and `read` of a file edited since then, tracked or not, fails with `changed since the last refresh; try again` rather than mixing old line numbers with new text: `read` always hashes the working file and compares it with the view's hash. A tracked file missing from the working tree (a sparse checkout, or deleted since the refresh) is served from its blob.

## Profile and modules

The profile file, where it is looked up, and the three module adapters are described in [profile.md](profile.md); decision [0013](decisions/0013-profile-and-modules.md) records why.

- **In the daemon.** Each worktree's profile and modules are kept in memory, not in the database. On every request the daemon compares the size and modification time of the profile files with those it loaded; a difference reloads the profile. When the store's generation changed since the modules were last checked, it hashes the effective view (path and blob of every file) and recomputes the modules when that hash or the profile changed. A profile that fails to parse fails the request.
- **Skipped indexing.** After an indexing run that left nothing pending, the daemon notes the store generation for the worktree. A later refresh whose sync changed nothing (so the generation is the same) and whose profile was not reloaded skips indexing, which would find nothing to do; the report then shows `indexed 0 blobs, … 0 ms`. A reloaded profile drops the note, since its `never_index` decides what indexing reads.
- **Indexing.** The refresh skips files matching `exclude.never_index`: their content is not read. A content whose every path in the worktree's view matches is marked excluded (blob state 3) and has no symbols, imports, sections or search rows; one indexed before the pattern applied loses them at the worktree's next indexing, unless another worktree holds it at a path that may be indexed (one of another repo, whose profile is not known here, or one this profile allows). An excluded content that appears at an allowed path, or whose pattern is taken out, is indexed again. `beacon status` counts excluded contents as `N never indexed by the profile` (shown when there are some) and `stats.overview` as `excluded`; they are not `not yet indexed`, not `pending`, and not listed under "needs attention".
- **`locate`.** Files matching `exclude.search` or `exclude.never_index` are dropped from the candidates of every kind. With `--module` only files inside that module are kept, and no modules are picked. Without it, when the repo has modules, the query first picks modules: a module is picked when its name, lower case with `_`, `-` and spaces removed, equals one term or several consecutive terms joined (`command center` picks `command_center`), or when every term occurs in its name or summary. Hits inside a picked module get +30 before the ordering described above, and the answer starts with `modules: a, b` (at most five names). Nothing else changes, so a repo without modules answers exactly as before.
- **`read`** refuses a `never_index` file with `<path> is excluded by the profile` and takes its default budget from the profile.
- **`pack`** is the daemon method behind `beacon pack`: the module list, a module pack, a card or a task pack, and saving, removing and proposing task packs (see Packs and cards).
- **`status`** shows the profile file (or `none`) and the module count with its adapter (or `none`).

## Packs and cards

Decisions [0018](decisions/0018-packs-and-cards.md) and [0022](decisions/0022-task-packs.md) record why these work as they do. It is `src/pack.rs` and `src/taskpack.rs`, served by the daemon's `pack` method (`name`, `card`, `budget`, and for managing task packs `save`, `note`, `items`, `remove`, `proposals`, `approve`) and printed unchanged by `beacon pack [<name>] [--card] [--budget N]` and the MCP tool `pack` (which sends only `name`, `card` and `budget`). `--budget` replaces whichever budget applies. Every part is built from the caller's effective view on each call; only task packs are stored.

**Name lookup.** `beacon pack <name>` (with or without `--card`) is, in this order: a module (its pack, or with `--card` its interface card), a task pack of the repo, a contract card. Otherwise it is an error.

**The module list** (`beacon pack`): one line per module, `<name>  <kind>  requires: a, b  uses: c  <N> files  # <summary>`, then a line `task packs: a, b` and a line `contract cards: a, b` when there are any (a contract card named like a module or a task pack is not listed, since the lookup never reaches it). Every module is always shown: when the text is over the pack budget (1500, or `[budgets] pack`) summaries are cut to 60 characters, then left out, then `requires` and `uses` are left out. A repo without modules but with task packs lists only the last lines; without either it is the no-modules error.

**The interface card** (`beacon pack <module> --card`), at most the card budget (400, or `[budgets] card`). When every exported symbol fits as a full pointer line:

```
card <module> (<kind>)  # <summary>
<one pointer line per exported symbol>
slots: <name>, <name>
```

Otherwise the compact form, one line per file that defines surface symbols:

```
card <module> (<kind>)  # <summary>
<path>  [<hash7>]: nameA, nameB, nameC
<path>  [<hash7>]: nameD
slots: <name>, <name>
open one with: read <path> <name>
```

- **Surface files** are the names in `[modules] surface` (default `index.ts`) directly inside each member folder, in member then name order. A module with none answers `card <module>: no public surface file (<names>)`.
- **Symbols** are each surface file's exported top-level symbols (methods are left out), plus its re-exports with a source, found by parsing the surface file's text with the TypeScript grammar when the card is built (the index does not store re-export names): `export { a, b as c } from './x.js'` points at `a` and `b` in the target file, `export { default as X } from './x'` at the target's symbol whose signature starts with `export default`, `export * from './x.js'` (and `export * as ns`) at every exported top-level symbol of it. Re-exports are followed one level. The specifier must be relative; it is resolved by `impact`'s rules for relative specifiers (Impact, below): as written, `.js`/`.jsx` replaced by `.ts`/`.tsx`, `.ts`, `.tsx`, `.js`, `.jsx`, `.mjs` appended, a folder's `index.ts`, `index.tsx`, `index.js`; a specifier that resolves to no file of the view, or a name the target does not export, is skipped. Lines are in surface-file order (a re-export's symbols at its statement), one per symbol, and are the pointer lines `locate` prints, so `read` takes them. On a card line a signature is cut to 100 characters and a doc line to 60, so a card holds more symbols; `read` gives the whole symbol.
- **Slots** come from the manifest (manifest adapter only): its `slots` property, an array of calls whose first argument is an object literal with a string `name`.
- **Compact form.** Used when the full lines do not all fit. The path on a line is the file the symbols are defined in (after following a re-export), so `read <path> <name>` works as printed; the files are in the order their first symbol has in the full form. A name is shown once per file, so `export const User` beside `export type User` gives one `User`. Within a file the names are functions and classes, then types, interfaces and enums, then the rest, each group in file order. On the target repo a component exports 50 to 150 symbols and a full line costs about 60 tokens, so the full form showed only 5 to 7 of them.
- **Cut.** When even the compact form does not fit, names are cut from the end of the last files (a file whose names are all cut loses its line), then `… N more left out (budget B; all fit in A)` counts the missing symbols, followed by the slots line and the `open one with:` line. `A` is the budget at which the whole compact card fits (its estimated tokens, rounded up to the next 50). The line's room is reserved, so the card stays within `B`. Packs and other answers keep the plain `… N more left out (budget B)`.

**Contract cards** are hand-written files `<home>/cards/<profile file stem>/<name>.md` ([profile.md](profile.md#contract-cards)), served cut to the card budget by line, ending `… cut at the budget`, when no module has the name. A module's card wins.

**The module pack** (`beacon pack <module>`), at most the pack budget:

| Part | Holds | From |
| --- | --- | --- |
| Title, `requires:`, `uses:` | `module <name> (<kind>)  # <summary>` and the two lists | The module |
| `files:` | Totals, then each member folder's files and lines and its direct sub-folders with at least 3 files, largest first, at most 8 | Code, test and docs files of the view that belong to the module; lines from the index |
| `surface:` | Within its share: the card's full lines when they all fit, else its compact lines (without the `open one with:` line), cut from the end and ending `… N more (pack <name> --card)` | The card |
| `needs:` | Per name in `requires` then `uses`: kind, summary and `(pack <x> --card)` when that module has a surface file; other names bare | The modules |
| `tests:` | Test files per member folder, single-file members per folder, and `run: <[tests] command with {files} replaced by those folders>` | Test-kind files of the module, the profile |
| `decisions:` | `- <text> (#<id>)`, newest first, each cut to 200 characters; when not all fit, the newest that do and `… N more` | `note::module_decisions` |

Sections are separated by a blank line and left out when they have nothing to say. Cards are always referenced by name from a pack, never inlined. **The cut:** the surface gets up to half of what the other sections leave of the budget (at least room for its heading and its cut line). When the sections do not fit, the decisions first give up their oldest entries (keeping at least one), then sections are left out from the bottom (decisions, tests, needs, surface, files) until the rest fits, and a last line says `… cut at the budget`; the title, `requires:` and `uses:` lines are never cut.

**Task packs** are named lists of items for recurring work that crosses modules, one set per repo (the checkout's common dir, so every worktree sees the same packs). An item is a repo-relative path, or a path and a symbol name; never line numbers. They are original data, in `state.db` (step 4): `task_pack(id, repo, name, note, created)`, unique on `(repo, name)`, and `task_pack_item(pack_id, position, path, symbol)`.

`beacon pack <name>` for a task pack, at most the task budget (1000, or `[budgets] task`):

```
task pack <name>  # <note>
<pointer line per item, in the stored order>
missing: <path> <symbol>
```

- Each item is resolved in the calling worktree when it is served. An item with a symbol is that symbol's pointer line as `locate` prints it, found as `read <path> <symbol>` finds it (`Class.method` for a method, a heading for a Markdown file); an item without one is the file's pointer line, `<path>:1-<lines>  file  [<hash7>]`. So two worktrees of the repo get their own line numbers and hashes.
- An item that does not resolve (its file is not in the view or is `never_index`, or the symbol is not in it) is not served as a pointer: it gets a `missing:` line after the pointers (`missing: <path>` for a file item). A pack whose items are all missing answers with only `missing:` lines.
- Cut to the budget by line, ending `… N more left out (budget B)`; the title line is always kept.

Managing them is command line only; the MCP tool cannot reach these fields:

- `beacon pack --save <name> [--note <text>] <item>...` creates or replaces a task pack. An item is `path` or `path#symbol`. Every item is checked against the current worktree first; any that does not resolve is an error naming it (with the reason) and nothing is saved. The name must be letters, digits, `-`, `_`, `.` and `@`, not starting with `.`, and must not be a module's name. Prints `saved task pack <name> (<N> items)`.
- `beacon pack --remove <name>` prints `removed task pack <name>`; an unknown name is an error.
- `beacon pack --proposals` prints the proposals below, numbered from 1, each with its file count, the modules (or folders) it spans and its session count, then one file per line with its module, and `approve: beacon pack --approve <n> --name <name>`.
- `beacon pack --approve <n> --name <name> [--note <text>]` works the proposals out again and saves the `n`th as a task pack of file items, with the same checks as `--save`.
- These flags exclude each other and `--card`; `--budget` and a positional name go only with serving, items only with `--save`, `--note` only with `--save` or `--approve`. Wrong combinations are usage errors (status 2).

**Proposals** come from the hooks' `touch` table (see Hooks) and are worked out on each call, never stored:

1. The repo's rows from the last 30 days with action `read` or `edit` and a path that is a file of the calling worktree's view, grouped by session into sets of distinct files. Sessions with fewer than 2 or more than 40 files are dropped.
2. Two files are linked when at least three of those sessions touched both and they are of the same class: touched by more than half of those sessions, or by at most half. So a file nearly every session reads (a handoff) does not join groups that share nothing else, and a task repeated in most sessions still links its files to each other.
3. A proposal is a connected group of linked files with 3 to 25 files that spans at least two modules (when the repo has no modules: at least two top-level folders; files outside any module or at the root do not count towards this).
4. A group whose files all appear in one saved task pack is left out.
5. Proposals are ordered by the number of sessions that touched at least half of the group's files (the session count shown), then by size, larger first, then by their sorted file lists, and at most 10 are shown. Everything is sorted where order could vary, so the same rows give the same output.

With no hook row for the repo at all the answer is `no proposals: the hooks have not recorded any sessions for this repo`; with rows but no group, `no proposals yet`. Nothing is saved without `--approve`.

**Cost.** On a generated repo of 5,000 TypeScript files in 40 modules (release build, Windows), building a pack takes a median of 20 ms and a card 19 ms (20 calls each, `pack_and_card_timing`), so neither is cached.

## Impact

Decision [0019](decisions/0019-impact-from-import-edges.md) records why it works this way.

**The import graph.** Built per worktree from the `import_edge` rows of the blobs in its effective view and kept in the daemon's memory with the symbol graph (below), rebuilt on the first `impact` or `graph.*` call after the view, the indexed state of a content in it, or the profile changed. A specifier is resolved to a file of the view, or ignored:

- **Relative** (`./x`, `../y/z.js`, `.`, `..`): joined to the importing file's folder (a `..` above the repo root resolves to nothing), then the first of these that is a file of the view: the path as written; with a `.js` or `.jsx` ending replaced by `.ts`, then `.tsx`; with `.ts`, `.tsx`, `.js`, `.jsx`, `.mjs` appended; the folder's `index.ts`, `index.tsx`, `index.js`.
- **Workspace package names**, when the root has `pnpm-workspace.yaml` or a `package.json` with `workspaces` (read as the `workspaces` module adapter reads them, whatever the profile's adapter): a specifier equal to a package's name, or starting with it and `/`, resolves to the package's entry, the first of `src/index.ts`, `src/index.tsx`, `index.ts`, `index.js` in its folder. A sub-path (`@acme/kit/src/deep`) resolves to the file it names inside the package's folder, tried like a relative specifier; else to the file it names under the package's `src/` folder, tried the same way (`@acme/kit/sql` is `src/sql.ts` when the package's `exports` map points `./sql` at a built file); else it counts as importing the entry, and the symbol graph looks the name up in the entry, through its re-exports, as for the bare package name.
- **Path aliases** (`src/tsconfig.rs`), tried before the workspace packages for a specifier that is not relative. The config that applies to an importing file is the one in its folder or the nearest folder above it holding a `tsconfig.json`, or else a `jsconfig.json`, among the view's files; a nested app's config hides the root's. The files are read when the import graph is built (with the workspace packages), as JSON with comments and trailing commas; one that does not parse is treated as absent, so the next one up applies. `extends` is followed when it is a relative path (`./`, `../`) to a file of the view, tried as written and with `.json` added, at most 5 levels; a package name in `extends` is ignored. A child's `compilerOptions.paths` replaces its parent's whole, and so does its `baseUrl`, which is relative to the file that sets it. Of the `paths` patterns (keys with at most one `*`) an exact key wins, else the longest prefix before the `*` (the first of equal ones), as in TypeScript; its targets are tried in order, the `*` replaced by what it matched, relative to `baseUrl` if set, else to the folder of the config that set `paths`, each tried like a relative specifier (extensions, a folder's index). When none gives a file and `baseUrl` is set, the specifier itself is tried under `baseUrl`. A target above the repo root resolves to nothing. Then the workspace packages, below. When no config sets `paths` or `baseUrl`, nothing is looked up per import.
- **Not resolved:** external packages, aliases a bundler declares without a `tsconfig.json` or `jsconfig.json` (Vite's `resolve.alias`, webpack's `resolve.alias`), and anything else. Imports through them are invisible to `impact`.

**A file.** `<target>` is a repo-relative path of a file in the view (with `\`, a leading `./`, or a whole pointer line accepted). The answer names the file and its module, its direct importers (non-test files first, each group by path, `imported by N files, K of them tests:`), and the tests to run, in this order without repeats: test files in the same folder whose name starts with the file's name minus its last extension, followed by `.` (`a.ts` has `a.test.ts`, `a.spec.tsx`; `user.service.ts` has `user.service.spec.ts` but not `user.controller.spec.ts`), `same name`; test files importing it, `imports it`; test files importing one of its direct importers, `imports an importer` (one level, no further). A test file is a file of kind `test` (see `filekind`). At most 20 tests are listed, then `… N more`. With no test, the line `no test imports it`, or `no test imports it; module <m> has <N> test files (pack <m>)` inside a module. With no importer and no test, `nothing imports <path> and no test covers it`. When the profile has `[tests] command`, a last line `run: <command>` has `{files}` replaced by the listed tests (at most 20) joined by spaces.

**What each symbol uses.** For every TypeScript, TSX or JavaScript blob the indexer also stores, in one `uses` row, what it reads from the blob alone (decision [0031](decisions/0031-function-index-and-symbol-graph.md)): its import bindings (local name, imported name or `default` or `*`, specifier), from static imports and from a declarator whose value is `await import('s')` or `require('s')` (a name is a `*` binding; an object pattern gives one per property, renamed or with a default, none for a nested pattern or a rest element, whose names are locals; such names are bindings, not locals that hide one). A binding from a declarator inside a stored symbol applies to that symbol's uses alone and is stored with the symbol's position; one outside every symbol (at the top level or in a test callback) applies to the whole file; a static import, then the first dynamic one, wins for a name bound twice in the same place, and a binding inside a symbol wins over the file's there, its exports that are not a declaration (exported name, the name it stands for, specifier or none; a local name that is an import binding stands for what it imports), and per symbol (or for the file, outside every symbol) the names it refers to that are an import binding or another top-level symbol of the file, with the member when a namespace binding is read as `ns.member`. A reference belongs to the innermost symbol holding it; a name declared anywhere inside the symbol is dropped for it (a class's type parameters count for its methods too); a name that stands for the symbol itself is dropped, while one naming another top-level symbol of the same name (`type User` using `const User`) is kept; the decorators of `@D export class C` are the class's; declaration names (overload and `declare function` signatures, namespaces, an index signature's or mapped type's key, `infer U`), `export = name` and lowercase JSX tags (HTML elements) are not references. The row is a string table and LEB128 indexes (`index::uses::Uses::encode`).

**The symbol graph** (`src/symgraph.rs`). Built per worktree from the stored symbols and uses of its indexed code and test files: one node per symbol and one per file (its file-level uses), an edge for each use. A name that is an import binding goes through its binding, one declared inside the using symbol before one of the file (a static import cannot share a top-level symbol's name, and `const m = await import('s')` binds the very name its declarator declares); any other name that is a top-level symbol of the file is that symbol. An import binding goes through the import graph's answer for its specifier (`resolve` above, run once per import edge when the import graph is built, which keeps each file's resolved specifiers by a 64-bit hash of the text) to a file G (no file, or one that is not indexed code: the file's own top-level symbol of that name if it has one, else dropped), then to G's export of that name: an exported top-level symbol (for `default`, the anonymous default export), else an export row of that name (no specifier: G's symbol it names; a specifier: the same lookup in that file, or the file itself for `*`), else each `export *` (never for `default`); a namespace binding with a member looks the member up, without one it is G. At most 8 re-exports, no file twice for one name (a renaming re-export looks again for the name it stands for); found a file but no symbol: the edge goes to G. Both graphs are kept together (`ops::Graphs`) for at most four worktrees, the least recently used dropped first (`symgraph::Cache`), under the key of the worktree's entry of profile and modules (`ops::Cached`): a new entry, made whenever the profile is reloaded, the view or whether a content in it is indexed changes, or the root is forgotten, gets a key never used before, so nothing built for an older one is served. A prune that removes a worktree forgets what was kept for it. The symbol graph is built on first need; its symbols are shared with the store's in-memory ones. Run `cargo test --release --test graph -- --ignored --nocapture` for its build time and size.

**A symbol.** Any other target is a symbol name (`name` or `Class.method`), found exactly (case included) among the symbols of the symbol graph (the indexed code and test files); a plain name answers for top-level symbols when there are any. `graph.symbol` finds names with the same function (`impact::named`), so the two name the same symbols in the same order. Up to five defining files, exported ones first, then by path, each get their pointer line, a count line (`N uses in M files, K of them tests:`, or `nothing uses it`) and the users from the symbol graph: each using symbol as `path:start-end  name` (a method as `Class.name`), a file-level use as the path alone, non-test users first, then tests, each by path then line. Tests to run: test files beside the defining file by the same-name rule, `same name`; test files that use it, `uses it`; test files importing a file that uses it, `imports a user`. The first line says what this is based on and what it cannot see: `from resolved imports and re-exports; not seen: uses through an instance or object, aliases not in a tsconfig or jsconfig, external packages`. For `Class.method`, or a plain name only methods have, the users are those of the class, other than the method itself, whose own lines hold the method's name with no identifier character touching it (`prune` does not mention `run`), and the first line starts `approximate: users of its class that mention <name>; `. More than five defining files adds `… N more files define <name>`. One `run:` line covers the tests of every defining file. No symbol of that name: `no file or symbol matches <target>`.

**The uncommitted change** (`src/impact/changed.rs`, [decision 0032](decisions/0032-impact-of-the-uncommitted-change.md)). The target `--changed` (`beacon impact --changed`; the MCP tool takes it as its `target`, and the routing rule says to use it after changing code) asks what the working tree changed against `HEAD`. The changed files are every path whose hash in the worktree's effective view differs from `HEAD`'s tree (read through gix, regular files only; staged, unstaged and untracked alike), every path only the view has, and every path only `HEAD` has (deleted). A changed TypeScript or JavaScript file of kind code or test has its symbols at `HEAD` extracted on the fly from the `HEAD` blob (nothing is written to the index) and compared with the symbols stored for its content now, by name and parent, several of one name pairing up in order: **changed** when the text of its lines differs (for a symbol holding stored members, a class, only its lines outside its members' line ranges, blank lines left out: a new field, `extends` or a decorator changes it, while a change inside a method, or a method added or removed, reports the method alone), **added** when `HEAD` has none of that name and parent, **removed** the other way round (all of a deleted file's symbols are removed). The answer: a first line `N files changed against HEAD: C symbols changed, A added, R removed`; per changed or added symbol, most used first, its pointer line, a count line starting `changed, ` or `added, ` (`changed, 2 uses in 2 files:`) and its users as `impact <symbol>` lists them (a method: the users of its class that mention it); then each changed file none of whose symbols changed, was added or removed (a change outside every stored symbol, or a file that is not indexed), most imported first, with its importers as `impact <file>` lists them, test files left out (they are among the tests); `removed: name (path), …`; `not TS/JS code: path, …` for the other changed files (docs, config, SQL, other); then the tests to run once, without repeats: the changed test files still in the view (`changed`), then each section's tests by the rules above (`same name`, `uses it`/`imports it`, `imports a user`/`imports an importer`), at most 20 and `… N more`, or `no test covers the change`; then the `run:` line when the profile has `[tests] command`. Nothing changed: `nothing changed against HEAD`. The first line and the tests are always kept; the sections (a pointer and count line with its list), then the `removed:` and `not TS/JS code:` lines share what the budget leaves, in that order: a list cut ends with `  … N more`, the sections cut end with `… N more changed symbols and files`, and a cut line ends with `… N more`, the room for each of those set aside first. A ledger row is written as for any `impact` call.

**The budget** is the call's, or the profile's `[budgets] answer`, or 800. Every line but the importer and user lists is kept; those lists share what is left, in order, and a cut list ends with `… N more`. So with several defining files the first file's users can take all the room, and a later file shows only `… N more`.

## The graph methods

`src/graph.rs` answers seven daemon methods with JSON from a worktree's import graph and symbol graph (`graph.changed` from its view and `HEAD`); `beacon graph <modules | module <name> | file <path> | symbol <target> | find <query> [--limit N] | map | changed> [--json]` sends one with its working folder (outside a git worktree it fails before starting the daemon) and prints `graph::render`'s text, or the JSON with `--json`. The page's Graph tab calls them ([ui.md](ui.md#graph)). They write no ledger rows.

- **Which worktree.** `worktree` (a root), else `repo` resolved as `repo.folders` resolves it (the repo's main checkout), else the worktree holding `cwd`. It is refreshed as the tools refresh it, and the cleanup runs when due. A paused or ignored repo gets the refusal line as an error.
- **`graph.modules`** → `{worktree, adapter, modules: [{name, kind, files, symbols}], edges: [{from, to, imports, uses, declared}], unassigned}`. `adapter` is the profile's module adapter, or null. The answer is kept with the graphs (`ops::Graphs`) and dies with them, so it is worked out again after the profile, the view or the indexed state changed. `files` counts code and test files, and the text of `beacon graph modules` and `beacon graph module` calls them `code files` (tests included; `pack` counts every file of a module); `imports` the file import edges from files of `from` to files of `to`, `uses` the symbol graph's edges likewise; `declared` says `to` is among `from`'s `requires` or `uses` (false when the adapter gives none); a declared need with no import is an edge with `imports: 0`. `unassigned`: code and test files in no module. No modules: empty lists, and the text says why: `no modules (no profile with a module adapter)` or `no modules (the <adapter> adapter found none)`. The text form writes `a -> b  (N imports, M uses)`, with `undeclared` when some edge is declared and this one is not.
- **`graph.module {module}`** → `{module: {name, kind, files, symbols}, files: [{path, kind, symbols, in, out}], edges: [[i, j]], outside: [{module, in, out}], more}`: the module's files with at least one import edge, most connected first, at most 200 (`more` left off), the import edges among them as indexes (i imports j), and the edges across its border summed per other module (`null`: files in no module).
- **Nodes.** Every symbol graph node in an answer is `{name, parent, kind, path, start, end, signature, module, exported, hash, target, pointer}` (a file's own node: `name`, `parent`, `start`, `end` and `signature` null, `kind` `file`, `exported` false). `pointer` is its pointer line, the one `beacon graph` prints for it (a file's own node: its path). `target` is a string that, passed back as `graph.symbol {target}`, gives exactly that node as `symbol`: a file's own node is its path; a symbol is `path:start-end#label`, `label` being its name or `Class.name`, followed by `#n` when it is the n-th symbol of its file with the same lines and label (n from 2), so symbols sharing a line range (`export const aa = 1, bb = 2;`, a one-line class and its method) each have their own. The page passes targets back as they are and builds none. A file whose exact path is also another symbol's target is read as the file.
- **`graph.file {path}`** → `{path, module, kind, lines, hash, symbols: [{name, parent, kind, start, end, exported, uses, used_by, target, pointer}], symbols_total, imports: [{path, module}], importers, imports_total, importers_total}`, lists cut at 100.
- **`graph.symbol {target}`** → `{matches, matches_total, symbol, stale, uses, used_by, uses_total, used_by_total}`, every node as above. The target is, in this order: a path (the file's own node), a node's `target`, a pointer or `path:start-end` (the innermost symbol holding the range; a range no symbol holds gives the file's own node), `path:line`, a path written with `\` or `./`, `Class.method` or a name (top-level symbols, else methods; looked up by `impact::named`, as `impact` does). `matches` are the nodes it names, exported first, then by path and line, at most 20; `matches_total` counts them all. All in one file: `symbol` is the first of them, the one `impact` answers for, and the text lists the others under `other matches in this file (N):`. Several files: `symbol` null, the text lists the matches. `stale` is true when the target is a pointer whose hash is not the file's current one; the answer is for what its lines hold now, and the text's first line says so. Lists cut at 100, by path then line.
- **`graph.find {query, limit}`** → `{symbols, symbols_total, files, files_total}`: symbols of the symbol graph, in contents indexed in the current view, whose name contains the query, ignoring ASCII case (as the store's name lookup matches), exact first, then prefix, then the rest, exported first; code and test files whose path contains it, each `{path, module, target}`. `limit` defaults to 20 each and is at most 100; the totals count every match, and the text prints them with `… N more`.
- **`graph.map`** → `{worktree, modules: [{name, kind, files, symbols}], edges: [{from, to, imports, uses, declared}], unassigned, files: [{path, module, kind, symbols, in, out}], links: [i, j, …], more}`: the whole view in one call, for the page's map of the repo. `worktree`, `modules`, `edges` and `unassigned` are `graph.modules`' answer (the kept one, so the two never disagree), without `adapter`. `files`: every code and test file of the view (the files `graph.modules` counts, those with no import edge included), most connected first (`in + out`), then by path, at most 20,000 (`graph::MAX_MAP_FILES`; a request's `limit` lowers it, which the tests use); `more` counts the files left out. `module` is the index of its module in `modules`, or null for a file in no module; `symbols` its symbols in the symbol graph; `in` and `out` its importers and the files it imports among all files of the view, not only the listed ones (an import of a JSON or CSS file counts in `out`). `links` holds each import edge whose two ends are both listed, once, as a flat pair of indexes into `files` (`i` imports `j`), ordered by `i` then `j`. Nothing more is kept for it: it is worked out from the kept graphs on each call (on the 10,000-file corpus, see decision [0031](decisions/0031-function-index-and-symbol-graph.md)). The text of `beacon graph map`: one line of totals (`N modules, N code or test files, N links, N left out`), then the 20 most connected files as `path  (module m, kind, in N, out N)`.
- **`graph.changed`** → `{worktree, files: [{path, change, kind}]}`: the files the working tree changed against `HEAD`, found exactly as `impact --changed` finds them (`impact::against_head`, above): `modified` for a path whose content in the effective view differs from `HEAD`'s, `added` for one only the view has (a new file, staged or not, and an untracked file git does not ignore; not one inside an untracked folder left out of the view, nor one an exclusion keeps out of it), `deleted` for one only `HEAD` has; every kind of file, with its kind (`filekind`), by path. It needs no graph, so it builds none. The text of `beacon graph changed`: `change  path` per file, or `nothing changed against HEAD`.

## The MCP process

`beacon serve --mcp` is what an agent session starts. It speaks the Model Context Protocol over stdin and stdout: JSON-RPC 2.0, one message per line, written by hand without an SDK or async runtime ([decision 0010](decisions/0010-mcp-by-hand-and-state-file.md)). It implements the `initialize` handshake of protocol revisions 2024-11-05 to 2025-11-25, answering with the client's version when it is one of those and 2025-11-25 otherwise.

- **Messages.** `initialize` (answered at once, without the daemon; only the `tools` capability), `notifications/initialized`, `ping`, `tools/list` and `tools/call`. Any other request gets -32601, so a client probing with the newer revision's `server/discover` falls back to `initialize`; other notifications are ignored. A line that is not JSON gets -32700 and the process carries on. End of stdin ends it with status 0. Nothing but replies is written to stdout.
- **Tools.** `locate` (`query`, `kind`, `module`, `budget`) goes to the daemon's `locate` with the query as `text`; `read` (`target`, `targets`, `symbol`, `budget`, `again`; `target` or `targets` must be given, else the error `read needs a target or targets`) goes to `read`; `note` (`kind`, `text`, `pointers`, `module`) goes to `note`; `schema` (`name`, `budget`) goes to `schema`; `impact` (`target`, `budget`; `target` may be `--changed`) goes to `impact`; `pack` (`name`, `card`, `budget`) goes to `pack`. The daemon's text comes back as one text content item. A daemon error, or no daemon, comes back as the error text with `isError: true`; an unknown tool is JSON-RPC error -32602.
- **Daemon connection.** Opened on the first tool call through `Client::connect` (which starts or replaces the daemon) and kept. The executable's path is read once, when the process starts (`client::own_exe`): after an upgrade unlinks the old file on Linux, `current_exe` names a deleted file and every reconnect failed. The stamp is read from that path on each connect, so an MCP process that outlived an upgrade starts and keeps the new build's daemon rather than replacing it with its own. A call on the kept connection that fails for any reason other than an error answered by the daemon drops the connection, waits up to 15 seconds for that daemon's process to exit (so the reconnect does not start a second daemon beside one still finishing requests), and is retried once on a new one, which covers a daemon that replaced itself or is stopping (it closes the connection instead of answering).
- **Context.** Each call carries `cwd` and `session`. `cwd` is `CLAUDE_PROJECT_DIR` when it is set and not empty (Claude Code sets it for stdio MCP servers to the project root and says not to rely on the working folder), else the process's working folder at start. The session is `CLAUDE_CODE_SESSION_ID`, which Claude Code sets for the stdio MCP servers it starts, or else 16 hex characters from a randomly keyed hash of the pid and the time.
- **Routing rule.** `assets/routing-rule.md`, embedded in the binary, is sent as the `initialize` result's `instructions`, so the agent gets it without anything being written into its own instruction files. It says when to use `locate` and `read` instead of shell searches and whole-file reads (several pointers per `read` through `targets`, instead of `cat`, `sed -n` or the built-in Read with offsets), and when to save a `note`.
- **Size cap.** The `tools/list` result as JSON plus the routing rule must stay within 700 tokens by `budget::tokens` (a test checks it); this is what every session pays up front. It is 694 now.

## The state file and the ledger

`<home>/state.db` holds data that cannot be rebuilt, so unlike `index.db` it is never dropped. `PRAGMA user_version` counts the steps applied; opening the file applies the missing steps in order, each in its own transaction, and refuses a file newer than the build. Step 1 creates the ledger, step 2 the `note` table (see Notes), step 3 the `touch` table (see Hooks), step 4 the `task_pack` and `task_pack_item` tables (see Packs and cards), step 5 adds the nullable column `full_bytes` to the ledger. Each step runs in an immediate transaction that first rereads the version, so processes opening the file at once (hooks run in parallel) never apply a step twice. WAL mode, 5-second busy timeout.

| Column | Holds |
| --- | --- |
| `id` | Autoincrement key; gives the order of calls within a session |
| `time` | Unix seconds when the call finished |
| `session` | The MCP process's session id, or `cli` for a command-line call |
| `repo`, `worktree` | The caller's common git dir and worktree root; NULL when the folder is not in one |
| `tool` | `locate`, `read`, `note`, `schema`, `impact` or `pack` |
| `request_bytes` | Bytes of the call's parameters as JSON, without `cwd` and `session` |
| `served_bytes`, `tokens` | Bytes and `budget::tokens` of the text served: the answer, or the error message for a failed call |
| `millis`, `ok` | Time spent in the handler, including the refresh; 1 if it succeeded |
| `full_bytes` | For `read`: the total bytes of the whole files its targets resolved to, each distinct file once, also when the answer was the dedup marker; a target that failed counts nothing. NULL for other tools and for rows written before step 5 |

The query text, note text and any served content are never stored. The daemon writes one row per `locate`, `read`, `note`, `schema`, `impact` and `pack` after computing the answer, opening the file on its first call (only the daemon that owns the socket gets calls). A failed write is dropped and never fails the call.

`beacon ledger [--days N]` (default 14) opens the file read-only, without the daemon, and works outside a repo. It prints the totals, a table by tool (calls, failed, bytes served, tokens, median ms), the 20 most recent sessions (first and last time in UTC, calls, tokens), and the fixed overhead per session from the size cap above. When some row in the window has `full_bytes`, a line after the tool table compares `read` with reading whole files: `read served T tokens; reading the same files whole would be W tokens (P of that)`, where `T` is the tokens of those rows and `W` their `full_bytes` divided by four. It is a comparison, not a measured saving: an agent might not have read the whole files otherwise. With no file or no rows in the window it prints `no calls recorded`. When the hooks recorded rows in the window, a hook part follows (see Hooks).

## Docs layer

Decision [0011](decisions/0011-docs-layer.md) records why it works this way.

**Sections.** Files of kind `docs` ending in `.md`, `.mdx` or `.markdown` are indexed: their text goes into `text_fts` like code, and `index::md` splits them by line into sections. A heading is an ATX heading (`#` to `######` followed by a space or end of line, at most three leading spaces, a closing run of `#` dropped); lines inside ``` or ~~~ fences are never headings. Each heading is one section, and non-blank text before the first heading is a level-0 section `(top)` starting at line 1. A section's trail is the headings from the top down to it joined with ` > ` (`Guide > Install > On Linux`). It has two end lines: `end_line`, the line before the next heading of the same or a higher level, so its range includes its sub-sections; and `own_end`, the line before the next heading of any level. `beacon status` shows `doc sections: N` and `beacon index` reports the sections written.

**`locate --kind docs`.** Docs never appear for the default kind. Terms are those of `locate`, matched ignoring case. Candidates and scores:

| Finds | Score |
| --- | --- |
| Last heading of the trail equal to the whole query, or to a one-word query with its ends cleaned (`Installation?`) | 100 |
| Trail containing every term | 80 |
| Trail containing some term | 50, +10 per further term |
| A line containing a term of 3+ characters, in a blob holding all of them (the 30 best, as for code); the line counts for the section whose own range holds it | 35, +3 per extra matching line (at most +15); at most 3 sections per file |
| A file whose path contains a term: its first section | 20 |

The trail lookup reads only the sections of blobs in the caller's view. A section found several ways keeps its best score. Results sort by the number of distinct terms found in the trail, the path and the section's matching lines, then the number found in the trail alone (decision [0029](decisions/0029-multi-word-ranking.md)), then score, then lower level, shorter path, path, start line. One pointer per path and start line. A pointer is `path:start-end_line  <trail>  [hash7]`, cut to the budget as for code.

**`read` on Markdown.** A pointer whose hash matches is served as for code. A stale one is followed by trail: the section whose range in the old blob is exactly the pointer's range, then the section with the same trail in the current file (the nearest to the old line), marked `(moved)`; otherwise the usual `stale pointer` error, which a renamed heading gives. `read <path> <name>` returns the section whose trail equals the name, or else whose last heading does, ignoring case, with a note line when several match, or `no section named <name> in <path>`.

## beacon run

`beacon run [--budget N] -- <program> [args...]` runs a test or build command and prints only what an agent needs. Decision [0012](decisions/0012-run-output-trimming.md) records why.

- **Running.** The program is started directly, without a shell and without the daemon, in the current folder with stdin closed. Stdout and stderr are read line by line by two threads into one buffer, so they interleave as closely as two pipes allow. Once the program has exited, the two readers get 3 more seconds and the answer is made from what they have read by then: a background process the command left running can hold the pipes open for as long as it runs. On Windows a bare name (no separator, no extension) is looked up on `PATH` with each `PATHEXT` extension, so `pnpm` finds `pnpm.cmd`. A program that cannot start gives `beacon run: cannot start <program>: <reason>` and exit 127; otherwise Beacon exits with the command's status (128 plus the signal number when a signal ended it on Unix).
- **The log.** Everything the command printed goes unchanged to `<home>/logs/run-<UTC yyyymmddThhmmssZ>-<pid>.log`. The file is created before the command starts and each line is appended as it is read, so a `beacon run` killed by the caller's timeout leaves the output so far (it is removed again only when the program cannot start). Before each run all but the 50 newest `run-*.log` files (by name, which sorts by time) are deleted; a file that cannot be deleted is left, and never fails the run.
- **The answer.** A header `exit <status> after <seconds> s; <N> lines; full log: <path>`, then the output with ANSI escapes removed and invalid UTF-8 replaced. If header and output fit in the budget (800 tokens by default, bytes / 4) the whole output follows. Otherwise the last 15 lines are kept, and on a non-zero exit failure blocks are added from the top (a failure line with 2 lines before and 6 after) until the next block would not fit; every run of skipped lines becomes `… <n> lines left out`.
- **A failure line** contains `FAIL`, `failed`, `✗`, `×`, `✖`, `not ok`, `panicked at`, `AssertionError`, `Traceback`, or `error` in any case directly followed by `:` or `[` (so `TypeError:` counts too). The list is `FAILURE_MARKS` in `src/run.rs`.

## Notes

Decision [0015](decisions/0015-notes.md) records why notes work this way. Notes are original data: they live in `<home>/state.db` (step 2), never in `index.db`, so dropping or rebuilding the index keeps them. All note calls go through the daemon's `note` method, and the caller's worktree decides the repo and the branch.

| Column | Holds |
| --- | --- |
| `id` | Autoincrement key, shown as `#<id>` |
| `time` | Unix seconds when it was saved |
| `repo` | The checkout's common git dir, so every worktree of a repo sees the same notes |
| `branch` | The current branch name, or `detached:<worktree root>` when HEAD is detached |
| `kind` | `decision`, `dead-end` or `handoff` |
| `module`, `text` | An optional tag (not for handoffs) and the text, at most 4,000 characters, trimmed |
| `pointers` | A JSON array of strings, stored as given |
| `expires` | Unix seconds; NULL except for dead ends |

- **Decisions** belong to the repo: listed on every branch, never expire. `beacon note decision <text> [--module M] [--pointer P]...` prints `saved decision #<id>` (` for module M` when tagged). `note::module_decisions` returns a module's decisions, newest first, for the module pack.
- **Dead ends** belong to the branch and expire 14 days after they are saved. `beacon note dead-end <text> ...` prints `saved dead end #<id>, kept until <UTC date>`. Expired notes are never shown and are deleted whenever a note is saved.
- **Handoffs** belong to the branch; every handoff is kept, but only the newest (by time, then id) is the branch's handoff. `beacon note handoff <text> [--pointer P]...` saves one and prints the resume block; with no text it prints the block, or `no handoff saved for branch <b>`.
- **`beacon note --list [--module M]`** prints live notes newest first, one line each, `#<id>  <kind>  <UTC date>  <module>  branch <b>  <text>` (module only when tagged, branch only for dead ends and handoffs, the text on one line and cut to 120 characters), cut to the budget like `locate`. It shows decisions of every branch and the current branch's dead ends and newest handoff; `no notes` when empty. **`--delete <id>`** deletes a note of this repo, and an id of another repo is an error.
- **The resume block**, `note::resume_block`, is what a session starting on the branch will be handed:

```
handoff for branch <b>, saved <YYYY-MM-DD HH:MM:SS> UTC
<text>
pointers:
<one pointer per line>
dead ends on this branch:
- <text> (#<id>)
```

The `pointers:` and dead-end parts are left out when empty; dead ends are newest first. A block over the budget (800 by default) is cut at the byte limit and ends with `… cut at the budget`.

Invalid argument combinations (`--list` or `--delete` with a kind, text or pointer, `--delete` with `--module`, no text for a decision or dead end, `--module` on a handoff, `--pointer` on a handoff without text) are usage errors with status 2; empty or too long text is an error from the daemon with status 1.

## Schema

`schema` answers "what does this table look like" from one SQL file, the profile's `[schema] source` (a repo-relative path), so an agent never reads migrations or the dump itself. Decision [0017](decisions/0017-schema-from-a-dump.md) records why it works this way.

**Reading the file.** A small scanner cuts the file into statements at `;` outside single-quoted strings (in an escape string `E'…'` a backslash escapes the next character), quoted identifiers, dollar-quoted bodies (`$$ … $$`, `$tag$ … $tag$`), `--` comments and `/* */` comments (nested). Each statement keeps its first and last line. Only three kinds are read; every other statement (`SET`, `CREATE SCHEMA`, functions, sequences, views, triggers, comments, `OWNER TO` and anything not understood) is skipped, never an error:

- `CREATE [TEMP|UNLOGGED] TABLE [IF NOT EXISTS] [schema.]name ( … )`: each item between top-level commas is a column or a table constraint. A column is its name, its type as written (lower case, whitespace collapsed), `NOT NULL`, `DEFAULT …` (a trailing cast to the column's own type, as pg_dump writes `'new'::text`, is dropped), `GENERATED … AS IDENTITY`, and inline `PRIMARY KEY`, `UNIQUE`, `CHECK (…)` and `REFERENCES t[(c)]`. Table constraints: `PRIMARY KEY`, `UNIQUE`, `CHECK`, `FOREIGN KEY … REFERENCES`, each with or without `CONSTRAINT name`. `EXCLUDE` followed by `USING` or `(` is a constraint and is skipped; a column named `exclude` is a column. A second `CREATE TABLE` of the same name replaces the first.
- `ALTER TABLE [IF EXISTS] [ONLY] name` with comma-separated actions: `ADD [CONSTRAINT c] <table constraint>`, `ADD [COLUMN] <column>`, and `ALTER [COLUMN] x` with `ADD GENERATED … AS IDENTITY`, `SET DEFAULT …`, `DROP DEFAULT`, `SET NOT NULL` or `DROP NOT NULL`.
- `CREATE [UNIQUE] INDEX [name] ON [ONLY] table [USING method] (…) [WHERE …]`, kept as `[unique ]index name [using method ](…)[ where …]`; `using btree` is left out.

Unquoted identifiers are lower-cased; quoted ones keep their case without the quotes. A single-column foreign key is shown on its column; a multi-column one is a constraint. A reference without a schema is resolved to the table of that name in the referencing table's schema, else the first of that name.

**The answer.** `beacon schema <name>` and the MCP tool `schema` match the name ignoring case, in this order:

1. Tables named `<name>`, with or without the schema (`orders` or `public.orders`): one block per table, blocks separated by a blank line. The first line is a pointer to the `CREATE TABLE` statement in the form `locate` uses, `docs/schema.sql:120-141  public.orders  [hash7]`, so `read` accepts it. Then the columns in file order (`customer_id bigint not null -> public.customers(id)`), the constraints (`primary key (id)`, `unique (a, b)`, `check (…)`, `foreign key (a, b) -> t(x, y)`), the indexes, and `referenced by: t(col), …` listing every foreign key to the table, sorted.
2. Otherwise columns named `<name>`: `public.orders.status  text not null default 'new'`, one per table, sorted.
3. Otherwise tables whose name contains `<name>` (the qualified name when `<name>` has a `.`): `public.orders  12 columns  docs/schema.sql:120-141`, sorted.
4. Otherwise `no table or column matches "<name>"`.

The answer is cut line by line to the budget (the call's, else the profile's `[budgets] answer`, else 800) with the shared cut and its `… N more left out (budget B)` line. A profile without `[schema] source`, or no profile, is the error `this repo's profile names no schema source`; a source that is not in the worktree's view is `schema source <path> is not a file in this worktree`. `never_index` does not apply: the profile names the file on purpose.

**In memory.** The daemon refreshes the worktree as for `locate`, finds the source in its effective view (so an uncommitted edit counts) and keeps the parsed schema per worktree root with the path and blob hash it came from; it parses again only when they change. Nothing is stored in the database. A generated 300-table, 25,000-line dump parses in about 40 ms in a release build.
## Hooks

Decision [0016](decisions/0016-hooks.md) records why hooks work this way, and [0033](decisions/0033-pre-tool-hook-hints-and-briefs.md) the pre-tool hook. `beacon hook <event>` reads one hook input (JSON) from stdin. It never starts the daemon; `session-start` and `post-tool` open `<home>/state.db` directly (WAL, 5-second busy timeout, `synchronous=NORMAL` for its own writes), always exits 0, prints nothing on stderr, and treats any failure (bad JSON, a folder outside git, a locked file) as nothing to do. `beacon init` installs them (see Init and doctor).

Hook events and fields relied on, checked against the Claude Code hooks reference (code.claude.com/docs/en/hooks and /tools-reference) on 2026-11-14:

- **Common:** `session_id`, `cwd`.
- **`SessionStart`:** `source`: `startup`, `resume`, `clear`, `compact` or `fork` (see Session dedup). Output: `{"hookSpecificOutput": {"hookEventName": "SessionStart", "additionalContext": "<text>"}}` on stdout with exit 0 adds the text to the context before the first prompt. Each hook string is capped at 10,000 characters; longer ones are saved to a file and only a 2,000-character preview is shown.
- **`PostToolUse`:** `tool_name`, `tool_input` and `tool_response`. `Read`, `Edit` and `Write` take `file_path`; `Grep` and `Glob` an optional `path`; `Bash` and `PowerShell` a `command`, with `stdout` in the response. Sizes come from `tool_input.content` (`Write`), `tool_input.new_string` (`Edit`), `tool_response.stdout` (shell) and `tool_response.file.content` (`Read`; this one is what Claude Code sends but the reference does not describe it). `Grep` and `Glob` give no size.
- **Exit codes:** 0 is success; 2 blocks on events that can block; anything else is a non-blocking error. A command hook marked `"async": true` runs in the background with the same stdin, cannot block, and has no timeout enforced.

**`beacon hook session-start`.** Finds the worktree of `cwd` and records a `start` row, so a session that never calls a Beacon tool is still counted. If the branch has a handoff it prints the output above with `note::resume_block` as `additionalContext`, cut to the default budget (800 tokens, at most 3,200 bytes, well under the 10,000-character cap). With no handoff, outside a repo, or on bad input it prints nothing. It runs for every `source` it is given; which ones get the hook is the matcher's business (`beacon init`).

**`beacon hook post-tool`.** Records at most one row per tool call and prints nothing. The tool is classified before any git lookup, so ignored tools cost only the process start.

| Tool | Row |
| --- | --- |
| `Read` | `read`, its `file_path` |
| `Grep`, `Glob` | `search`, its `path` if given (the worktree root or no path gives a NULL path) |
| `Edit`, `Write` | `edit`, its `file_path` |
| `Bash`, `PowerShell` | Classified by the leading command as in `src/transcript.rs`: `read` (`cat`, `head`, `tail`, `sed -n`, `Get-Content`, ...) or `search` (`grep`, `rg`, `find`, `ls`, `Select-String`, ...); the path is the first non-option argument of that command that names an existing file or folder inside the worktree, else NULL. Other commands, including tests and builds, are not recorded |
| Anything else, including every `mcp__` tool | Nothing (the ledger has Beacon's own calls) |

A built-in tool's path that does not exist or lies outside the worktree of `cwd` means no row. The `touch` table:

| Column | Holds |
| --- | --- |
| `id`, `time` | Autoincrement key; unix seconds when the hook ran |
| `session` | The hook's `session_id` (the same id the MCP process gets as `CLAUDE_CODE_SESSION_ID`) |
| `repo`, `worktree` | The common git dir and worktree root of `cwd` |
| `tool` | `tool_name`, or `SessionStart` for a start row |
| `action` | `read`, `search`, `edit` or `start` |
| `path` | Repo-relative with `/`, or NULL |
| `bytes` | Size of what the tool returned or wrote, when the input gives it, else NULL |

Never stored: file content, command text, search patterns, `old_string`/`new_string`, the transcript path, or any other input field.

**In `beacon ledger`.** When the window has touch rows, after the ledger part: `sessions seen by the hooks: N, of which M (P%) called a Beacon tool` (hook sessions that also have a ledger row in the window), and a table with one row each for `read`, `search` and `edit`: rows and known bytes through the built-in tools and through the shell (`-` when no size is known). With no touch rows the report is unchanged.

**Speed.** A release build of `beacon hook post-tool` recording a `Read` takes a median 30 ms on Windows (20 runs), an ignored tool 15 ms. Finding the worktree reads only the repository's own git config (`git::discover_fast`): loading the system and installation config costs about 40 ms on Windows.

**`beacon hook pre-tool`.** For `PreToolUse` (checked against the reference on 2026-11-15: the input adds `tool_name`, `tool_input`, `tool_use_id`, and inside a subagent `agent_id` and `agent_type`). It classifies the call first, without git and without a connection; most calls stop there and print nothing:

| Call | Candidate when |
| --- | --- |
| `Grep` | `pattern` is one plain identifier of at least 4 characters (`[A-Za-z_][A-Za-z0-9_]*`), perhaps between `\b`; any other regex character means no |
| `Bash` | the leading command (`transcript::first_stage`: the first segment that is not `cd`-like, its first pipeline stage) is `grep`, `rg`, `ag` or `git grep`, and its pattern (the first non-option word, skipping the values of options such as `-A`, `--include`, `-g`; or the word after `-e`, `--regexp`, `--`) is such an identifier, quoted or not. Or the command is `cat <one file>` with no `\|`, `>` or `<` anywhere: a whole read |
| `Read` | no `offset` and no `limit`, the file's name is a code or test file's (`filekind`) and it is larger than 16 KB on disk: a whole read |
| `Agent`, `Task` | `prompt` does not already hold `[Beacon context]`: a brief |

A candidate asks the home's daemon only if one is running (`Client::connect_existing`), on a thread it waits for at most 150 ms; no daemon, an error, an old daemon without the method, or no answer in time all mean nothing is printed. The daemon answers nothing for a repo it does not serve (paused, ignored, unlisted under `ignore`), and answers from the index as it is, without a refresh.

- **`hint {cwd, session, agent, tool, name | path}`** returns a note or null. For `name`: the symbols named exactly so (case-sensitive) in the code files `locate` may return, when there are at most 5 of them (`hint::MAX_DEFINITIONS`; more means a common word, no note, nothing counted), in `locate`'s order for such hits (score 100, plus 8 when the path holds the name and the picked-module bonus, then exported first, shorter path, path, line); the note is `Beacon knows <name>:`, up to 3 pointer lines (doc left out, body cut to 100 characters), `(N more definitions)` when there are more, and a line saying Beacon's `read` with the first `path:start-end` returns those lines and `locate` finds such a name in one call. For `path`: an indexed `code` or `test` file of the view whose blob is larger than 16 KB, not `never_index`; the note gives its line count and its first 8 top-level symbols (no parent) as `name start-end`, `and N more`, and says `read <path>#<first>` returns one symbol. A file with no top-level symbol gets no note. A note is at most 600 bytes (pointer lines or symbols are dropped from the end until it fits). The daemon keeps per session and `agent_id` the names and paths already noted (`hint::Hints`): one note per name or path and at most 5 notes per session and agent, since a subagent has its own context; sessions idle for 24 hours are dropped; a restart forgets it all.
- **`brief {cwd, text, session?, agent?, tool?}`** returns the brief or null (with no `session`, from `beacon brief`, it always returns a line and refreshes first). Paths: words holding `/` or `\`, without surrounding punctuation, a leading `./`, a trailing `:line` or `:start-end`, or the worktree root, that are files of the view. Names: backticked words first (a trailing `()` dropped), then words with a lower-case letter or a digit followed by an upper-case one (and some lower-case letter), snake_case words, and `Class.method` with a capital first; at least 4 characters; each once; at most 12 looked up; a dotted name is a method with that parent; a name with more than 5 definitions is left out. The block: `[Beacon context]`, `Symbols this task names:` with one pointer line per found name (at most 8; the best by the order above, and `(N more definitions of <name>)`), `Files this task names:` with `path: module M, L lines`, ``Most of it is in module M: its pack is `pack M`; tests run with <[tests] command>.`` for the module most of them belong to (on a tie a named file's module wins over a symbol's, then the first named; no line without modules), and `Beacon's tools locate, read and impact answer where things are, what the lines are and who uses them, in place of grep and cat.` Lines are dropped from the end of the longer list until the block is at most 1,600 bytes.

The hook prints, for a note, `{"hookSpecificOutput": {"hookEventName": "PreToolUse", "additionalContext": "<note>"}}`; for a brief, `{"hookSpecificOutput": {"hookEventName": "PreToolUse", "permissionDecision": "allow", "permissionDecisionReason": "Beacon appended what it knows about the files and symbols the prompt names", "updatedInput": <the whole tool_input with prompt + "\n\n" + block>}}`. Per the reference, `"allow"` skips the permission prompt but deny and ask rules are still evaluated, and without a decision auto mode can deny a changed call (decision 0033).

The daemon logs each note or brief it sends in `touch`: action `hint` or `brief`, the tool name, the path for a read note (NULL for a search note and a brief), and the text's bytes. A note computed after the hook gave up is still counted and logged. `beacon ledger` and the task pack proposals read only the `read`, `search`, `edit` and `start` rows, so these rows change neither.

**Speed of `pre-tool`.** Release build on Windows, a generated 5,000-file repo with its daemon running, 20 runs each (2026-11-15): a call that is not a candidate takes a median 21 ms for the whole process, a search note 30 ms, a brief 62 ms; in the daemon a note takes about 8 to 25 ms and a brief 20 to 60 ms. With the machine's CPU at 100% from other builds the process medians rose to about 100 ms and 1 candidate in 20 got no answer within 150 ms.

## Session dedup

Decision [0020](decisions/0020-session-dedup.md) records why. The code is `src/served.rs`.

- **What is remembered.** The daemon keeps in memory, per session, for each blob hash, the line ranges `read` actually sent: after the budget cut, only the lines printed. Ranges are kept sorted and merged, adjacent ones too. Nothing is written to disk: a restarted daemon has forgotten everything and serves again. A session not seen (by a `read`) for 24 hours is dropped the next time any session is recorded.
- **Sessions.** Every request carries `session`: the MCP process sends its session id, the command line sends nothing, which counts as `cli`. `cli` is never deduplicated.
- **The marker.** After the pointer or symbol is resolved against the current file (and the file's text is read, so a file edited inside the refresh window still fails as before), a range lying entirely inside what this session was sent for the same blob is answered with one line:
  `<path>:<start>-<end>  [<hash7>]  already served to this session, unchanged; pass again=true to get it anyway`.
  A changed file has another blob hash, so it is served in full, a moved symbol included. A range that only partly overlaps is served in full. The end is first cut to the file's last line, as for any `read`. The ledger row is written as for any `read`, with the marker as the served text.
- **`again`.** `read` with `again: true` always sends the source (and records it). Any value other than `true`, `false` or none is an error, as for other wrongly typed arguments. `beacon read --again` exists for symmetry and does nothing, since the command line is never deduplicated.
- **`forget`.** The daemon method `forget` with a `session` drops what that session was sent and answers `forgot session <id>`; it needs no `cwd` and writes no ledger row.
- **The hook.** `beacon hook session-start` with `source` `clear` or `compact` asks a running daemon (`Client::connect_existing`, never starting one) to `forget` the hook's `session_id`; any failure is ignored and the hook's output is unchanged. The request runs on a thread the hook waits for at most half a second, since a hook is synchronous in Claude Code and must not wait on a busy or stopping daemon; a forget that does not finish in time is lost with the process. Per the Claude Code environment variables reference (checked 2026-11-14), `CLAUDE_CODE_SESSION_ID` in hooks matches their `session_id` and "is updated on `/clear`", while "an MCP server subprocess retains the ID it was spawned with". After `/clear` the hook has a new id that the daemon has never seen, and a compaction after that clear keeps the hook's new id while the MCP process still sends the old one. So on both `clear` and `compact` the hook also sends its worktree and the daemon forgets every session that last read from that worktree; other sessions working there are sent a source once more, which costs a little and loses nothing.

## Init and doctor

Decision [0021](decisions/0021-init-and-doctor.md) records why it works this way. Setting up a repo step by step is in [install.md](install.md).

### `beacon init`

Runs inside a git worktree and prints one or more lines per step.

1. **Profile.** If a profile applies to the checkout (`profile::find`), it prints its path and leaves it alone. Otherwise it writes a proposal to `<home>/profiles/<name>.toml` (`<name>` is the repository's folder name made a file name on every system: characters other than letters, digits, `-`, `_` and `.` become `_`, trailing dots go, an empty name is `repo`, a Windows device name such as `CON` or `NUL` gets a leading `_`; then `-2`, `-3`, ... added when that file exists for another repo), checks that it parses and writes it atomically (`registry::write_atomic`: a temp file `<file>.<pid>.tmp` beside it, which the lookup never reads, then a rename), and prints it. The file starts with a comment saying `beacon init` proposed it on that date and that it should be reviewed, has a comment above each section, and carries `[repo] name` and `path` (the common git dir), so it applies to this repo only. The proposal comes from the worktree's tracked files:
   - `[modules]`: the `manifest` adapter when some folder has at least three sub-folders that each hold `manifest.ts` (or each `manifest.js`); the folder with the most wins. `roots` is that folder plus `/*`, and any other folder whose sub-folder names cover at least half of the module names: a nested folder becomes another root (a web side mirroring an API side), a top-level folder becomes `tests = ["<dir>/{module}/**"]`. `manifest` names the file. Else the `directory` adapter when one of `apps`, `packages`, `services`, `libs`, `modules`, `src/modules` has at least two sub-folders, with each of those folders that has sub-folders as a root (`<dir>/*`). Else `workspaces` when `pnpm-workspace.yaml` exists or the root `package.json` has `workspaces`. Else no section.
   - `[modules] surface`, when the adapter found modules: the base names of the code files sitting directly in a module's folder (not in sub-folders, not test files, not the manifest file), counted per module. The names in at least a quarter of the modules and in at least three are proposed, most common first, at most six. When none qualifies, or only `index.ts` does, there is no `surface` line and the default applies.
   - `[schema] source`: the tracked `.sql` file with `schema` in its name holding the most `CREATE TABLE` statements (counted by the `schema` parser), if at least five.
   - `[tests]`: `pattern` gets `**/*.test.*` and `**/*.spec.*` for those that match a tracked file. `command` comes from the root `package.json`'s `dependencies` and `devDependencies`: `vitest` gives `<pm> exec vitest run {files}`, else `jest` gives `<pm> exec jest {files}`; `<pm>` is `pnpm` with `pnpm-lock.yaml`, `yarn` with `yarn.lock`, else the command is `npx vitest run {files}` or `npx jest {files}`.
   - `[exclude]`: always `never_index = [".env*", "**/.env*", "**/*.pem", "**/secrets/**"]` and `search = ["**/*.min.*"]`.
2. **Index.** The daemon's `index` method for the worktree; its summary lines are printed.
3. **Agent integration**, skipped with one line under `--no-install`. A line says the routing rule needs nothing installed: it is the MCP server's `instructions` (decision 0010).
4. `done. Check with: beacon doctor`.

`beacon init --uninstall` runs only the install step in reverse, and works outside a repo.

### The Claude Code files

Checked against the Claude Code documentation on 2026-11-14 (code.claude.com/docs/en/settings, /hooks, /mcp, /env-vars and /claude-directory):

- User-scope MCP servers are in `~/.claude.json` under `mcpServers`; an entry without `type` is read as stdio. User hooks are in `~/.claude/settings.json` under `hooks`: each event holds a list of matcher groups `{"matcher": ..., "hooks": [handler, ...]}`. A matcher of letters, digits, `_`, `-`, spaces, `,` and `|` is an exact list; anything else is an unanchored regular expression.
- A command handler is `{"type": "command", "command": ...}`. With `args`, `command` is spawned directly as an executable with each `args` element as one argument, no shell on any platform; without `args` the string goes to `sh -c`, Git Bash on Windows, or PowerShell when Git Bash is missing. `"async": true` runs it in the background.
- `CLAUDE_CONFIG_DIR` replaces `~/.claude`, and then `.claude.json` is inside it too.

Where Beacon writes: with `--claude-dir <dir>`, `<dir>/.claude.json` and `<dir>/settings.json`; else the same inside `CLAUDE_CONFIG_DIR` when it is set; else `~/.claude.json` and `~/.claude/settings.json`. `<exe>` is `std::env::current_exe()`, written as the OS gives it.

| File | Key | Value |
| --- | --- | --- |
| `.claude.json` | `mcpServers.beacon` | `{"type": "stdio", "command": "<exe>", "args": ["serve", "--mcp"]}` |
| `settings.json` | `hooks.SessionStart[]` | `{"matcher": "startup\|clear\|compact", "hooks": [{"type": "command", "command": "<exe>", "args": ["hook", "session-start"]}]}` |
| `settings.json` | `hooks.PostToolUse[]` | `{"matcher": "Read\|Grep\|Glob\|Edit\|Write\|Bash\|PowerShell", "hooks": [{"type": "command", "command": "<exe>", "args": ["hook", "post-tool"], "async": true}]}` |
| `settings.json` | `hooks.PreToolUse[]` | `{"matcher": "Bash\|Grep\|Read\|Agent\|Task", "hooks": [{"type": "command", "command": "<exe>", "args": ["hook", "pre-tool"], "timeout": 5}]}` |

The hooks use the exec form (`command` plus `args`) so that a Windows path with backslashes or spaces needs no quoting for either Git Bash or PowerShell. The `SessionStart` matcher leaves out `resume` and `fork` (decision 0016); the `PostToolUse` matcher lists the tools `beacon hook post-tool` records; the `PreToolUse` matcher the tools `beacon hook pre-tool` may add to, with a 5-second `timeout` as a backstop (the hook gives up after 150 ms itself). An install holding only the two older hooks gets the third on the next `init`.

**A Beacon entry** is a handler or MCP entry whose executable's file name is `beacon` (or `beacon.exe`, any case) and whose arguments are exactly `hook session-start`, `hook post-tool`, `hook pre-tool` or `serve --mcp`, in exec form or as a shell-form string. A command that only mentions the word is not one.

### How it stays safe

- **Asks first.** It prints every addition or update and the file it goes to, then asks `Install into <dir>? [y/N]`. `--yes` skips the question. When stdin is not a terminal, or ends, it changes nothing and prints the command to run with `--yes`.
- **Edits in place.** The JSON is parsed with key order kept (`serde_json`'s `preserve_order`) and written back with the file's own indentation and final newline, so other servers, hooks and unknown keys keep their place and form. A missing file is created. A file that is not a JSON object, or whose `mcpServers`, `hooks` or event entry has the wrong type, is reported as `PROBLEM` and not touched; the other file is still handled and `init` exits 1.
- **Backup.** Before the first write to an existing file it is copied to `<file>.beacon-backup` (`std::fs::copy`, which keeps its permissions), unless that backup exists.
- **Writing.** After the question each file is read again and planned again if its bytes changed. `Doc::save` refuses a file whose bytes are not the ones it loaded, then writes `<file>.beacon-<pid>.tmp` beside the real file (following a symlink) with the file's permissions and renames it over.
- **Idempotent.** A file already holding exactly Beacon's entries is not written (`already up to date`); when neither changes it prints `nothing to change` and asks nothing. A Beacon entry that differs (another executable, matcher or `async`) is replaced in place and printed as `update ...: <old> -> <new>`. An `mcpServers.beacon` that is not a Beacon entry (another server under that name) is left alone and reported as `PROBLEM`, saying Beacon's MCP server was not installed and why; the hooks are still handled and `init` exits 1.
- **Uninstall.** `--uninstall` removes the `beacon` MCP entry (only when it is a Beacon entry) and every Beacon handler of the three hooks, with the matcher groups that held only those. It removes `mcpServers`, `hooks` or an event list it emptied only when the backup shows it did not exist before; without a backup it leaves them. It asks the same question, and keeps the profile, the index and the notes.

Claude Code itself rewrites `.claude.json` while it runs; install with no session open.

### `beacon doctor`

Prints `ok  <what>` or `PROBLEM  <what>: <how to fix>` per check (plus `note:` lines that are not problems), and exits 1 if any check failed, else 0. It changes nothing apart from starting the daemon, and takes `--claude-dir` like `init`.

- The Beacon home exists and a file can be created in it (a probe file, removed at once); `state.db` opens read-only, or does not exist yet.
- The daemon answers, started if needed (an older build is replaced on connect), and its executable stamp is this build's.
- The TypeScript, TSX and SQL grammars each find a symbol in a tiny sample, through the indexer's `Extractor`.
- Inside a git worktree, from the daemon's `status` and `profile::find`: whether it was ever indexed and how many contents are not yet indexed (with a note per untracked folder the last sync left out); the profile that applies (`no profile` is a problem), that it parses, its adapter and module count (zero modules with an adapter is a problem), and that `[schema] source`, when named, is a file of the worktree. Outside one these are skipped with one line.
- `mcpServers.beacon` exists, is a Beacon entry (runs `beacon` with exactly `serve --mcp`), and its command is an existing file; a note when it is not this executable.
- A Beacon `SessionStart` handler exists and its matcher does not let `resume` through; a Beacon `PostToolUse` handler exists with `"async": true`; a Beacon `PreToolUse` handler exists with a `timeout` of at most 5 seconds; every Beacon handler's executable is an existing file.

## What comes next (from the spec)

One long-running daemon per machine owns the index and serves every agent session through a thin MCP process.

- **Tools.** `pack`, answering under a token budget, added to the MCP server next to the others.

The order these are built in is in [build-plan.md](build-plan.md).

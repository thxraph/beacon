# Architecture

Beacon is one Rust package that builds one binary, `beacon`. This page describes what exists in the repo today and, at the end, what the spec adds next. The intended behaviour of the finished tool is in the spec doc (see [README.md](README.md)).

## What exists today

| Module | Does |
| --- | --- |
| `src/cli.rs` | The clap command definitions. Every tool an agent will get also has a command here. |
| `src/main.rs` | Dispatch. Commands not built yet print `not implemented yet` and exit with status 2. |
| `src/filekind.rs` | Classifies a path as code, test, docs, config, migration, generated or other, from the path alone. |
| `src/transcript.rs` | Summarises one Claude Code session transcript (JSONL) into token, tool and read figures. |
| `src/baseline.rs` | Finds transcripts in logs folders, aggregates them and writes the baseline report. |
| `src/bench.rs` | Runs suite tasks through headless Claude Code and records what each run cost. Holds the shell helper, one of the few OS-specific spots. |
| `src/report.rs` | Markdown table, number formatting and percentile helpers shared by the two reports. |
| `src/home.rs` | Beacon's state folder: `BEACON_HOME` if set, else `~/.beacon`. |
| `src/ipc.rs` | The daemon's local socket: its name for a Beacon home, listen and connect. OS-specific. |
| `src/daemon/` | The daemon (`mod.rs`): accept loop, protocol, `ping` and `shutdown`, log. `spawn.rs` starts it detached; OS-specific. |
| `src/client.rs` | The client a session uses: connects, starts the daemon on demand, and replaces it when the binary changed. |
| `src/git.rs` | Finds the worktree for a folder and reads its index entries, working-tree changes and blobs through gix. Never writes to the repo. |
| `src/store/` | The SQLite index database: schema, open, sync of one worktree's view, and the effective path-to-blob view. |
| `src/index/` | The indexer. Reads each not-yet-indexed blob, parses it with tree-sitter and stores its symbols, import edges and full-text row. |
| `examples/fake_agent.rs` | A stand-in for `claude` used by the bench tests. |

Built commands: `beacon baseline` and `beacon bench` (described in [benchmark.md](benchmark.md)), `beacon index` (syncs the current worktree's view, then indexes the blobs not indexed yet) and `beacon status` (prints what the store knows about the current worktree, without syncing).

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

Beacon's own state lives in `~/.beacon/`, or in the folder named by `BEACON_HOME`. Tests set `BEACON_HOME` per spawned process.

| Path | Holds |
| --- | --- |
| `~/.beacon/index.db` | The index store (below). Rebuildable from git |
| `~/.beacon/reports/` | Baseline reports, one per day run |
| `~/.beacon/bench/<suite>/` | A benchmark suite: settings, tasks, results, throwaway worktrees, and the private repo copy |

## The index store

Everything derived from file content is stored once per git blob hash, so identical content in many worktrees, branches or repos is indexed once. The design and its trade-offs are in [decision 0005](decisions/0005-index-store.md).

| Table | Key | Holds |
| --- | --- | --- |
| `repo` | Common git dir | One row per repository |
| `worktree` | Root folder | Its repo, and the size and time of its git index file at the last sync |
| `blob` | Content hash | Kind (from `filekind`), state (0 = not yet indexed, 1 = indexed, 2 = skipped), and the language, line count and byte size of an indexed blob |
| `view` | Worktree, path, source | The hash at that path. Source 0 = git index entry, 1 = overlay (modified, untracked, or deleted with a NULL hash) |
| `symbol` | Id | A blob's top-level declarations and class members: name, kind, parent, signature, line range, exported flag and doc line |
| `import_edge` | Blob | Each module specifier the blob imports, as written |
| `text_fts` | Rowid = blob id | FTS5 trigram index of the blob's text. Contentless: the text itself stays in git |

`store::sync` brings one worktree up to date in a single transaction: it re-reads the git index only if that file changed, replaces the overlay from a fresh status, and adds unseen hashes to `blob`. `store::effective` returns the view with the overlay applied.

## The daemon

There is one daemon per Beacon home. `beacon daemon` runs it in the foreground; normally a client starts it on demand as a detached process, and `beacon daemon --stop` stops it. `beacon status` ends with a line saying whether it is running. The design is in [decision 0006](decisions/0006-daemon-transport.md).

- **Socket.** The name is `beacon-<16 hex>`, an FNV-1a hash of the home folder's identity. It is a named pipe on Windows and an abstract Unix socket on Linux, so there is no socket file. Only one process can bind the name, which keeps the daemon single: a second one exits with "a Beacon daemon is already running".
- **Protocol.** Newline-delimited JSON, many requests per connection, answered in order. A request is `{"id", "method", "params"}`; the response is `{"id", "result"}` or `{"id", "error"}`. A line that does not parse gets an error with a null id, and the connection stays open.
- **Methods.** `ping` returns the pid, the uptime in seconds, the executable's stamp and the version. `shutdown` replies, stops accepting, lets requests in progress finish, and exits. Every other method goes to a handler the caller passes in; this wave's handler rejects them all. A handler error or panic becomes an error response.
- **Restart.** The stamp is the size and modification time of the daemon's executable, taken at start. A client whose own executable has a different stamp shuts the daemon down and starts a new one, so a rebuilt binary takes over.
- **Log.** One line per start, stop and error, appended to `<home>/daemon.log`.

## What comes next (from the spec)

One long-running daemon per machine owns the index and serves every agent session through a thin MCP process.

- **Refresh.** Before answering, the daemon checks the calling worktree for changes and indexes only blobs it has not seen.
- **Tools.** `locate`, `pack`, `read`, `schema`, `impact`, `note`, each answering with pointers under a token budget.

The order these are built in is in [build-plan.md](build-plan.md).

# Beacon

Beacon is a local context server that tells a coding agent where to look in a large repository. Instead of searching and reading whole files, the agent asks Beacon and gets back a few one-line pointers, a table's shape, or a module's ready-made context, each cut to a token budget.

It is one Rust binary: the command line tool, a background daemon that owns the index, and the MCP server that Claude Code talks to. It runs on Windows and Linux, and keeps everything it knows under `~/.beacon/`; it never writes into the repositories it indexes.

## Status

Every command and tool in the spec is built and tested on both systems. It has been tried, reading only, on two real TypeScript repositories (about 10,000 and 4,000 tracked files), and in two short real Claude Code sessions.

What is not known yet: whether whole tasks get cheaper. No on/off comparison has been run, and Beacon has not been used in day-to-day sessions. Current state, open questions and next steps are in [docs/handoff.md](docs/handoff.md).

Languages indexed today: TypeScript, TSX, JavaScript, Rust (symbols only), shell (functions), SQL, and Markdown for docs.

## What the agent gets

Six MCP tools. Each has the same command on the command line, so you can see exactly what the agent is told.

| Tool | Answers |
| --- | --- |
| `locate` | "Where is X" and "how does X work": ranked pointers to symbols, tests or doc sections |
| `read` | The source of symbols, from several pointers in one call, or a path and a name |
| `pack` | A module's context: its files, public surface, what it needs, its tests, recorded decisions. `--card` gives just the public surface |
| `schema` | A table's columns, keys, indexes and references, from the repo's schema dump |
| `impact` | The files that import a file, or the symbols and files that use a symbol, and the tests to run for it; with `--changed`, the same for every symbol the uncommitted change touched |
| `note` | Records a decision, a dead end, or a handoff for the next session on the branch |

A pointer is one line, built for the calling worktree:

```
src/cart/total.ts:12-48  function cartTotal(items: Item[]): Money  # Sums a cart, tax included.  [3f9a1c2]
```

The last part is the hash of the file content the pointer was built from, so a stale line number is noticed and followed or refused, never served against changed code.

## Quick start

```
cargo build --release
cd path/to/your/repo
beacon init          # proposes a profile, indexes, and asks before touching Claude Code's settings
beacon doctor        # checks everything is in place
```

`beacon init` asks before it writes anything into Claude Code's settings, backs the files up first, and `beacon init --uninstall` takes its entries out again. To see what it would do without touching your real settings, read [docs/install.md](docs/install.md) first: it shows how to run it against a throwaway folder.

Then try it by hand:

```
beacon locate "invitation expiry"
beacon read src/cart/total.ts cartTotal
beacon read src/cart/total.ts cartTotal --and src/cart/tax.ts#taxOf
beacon pack                    # lists the repo's modules
beacon pack invitations
beacon schema orders
beacon impact src/cart/total.ts
beacon impact --changed        # what your uncommitted change touched, and the tests to run
```

## Commands

| Command | What it does |
| --- | --- |
| `beacon init`, `beacon doctor` | Set a repo up; check the setup |
| `beacon repo list`, `add`, `remove`, `pause`, `resume`, ... | The repos Beacon tracks: add, remove, pause and resume them, see their worktrees, edit what is left out |
| `beacon ui` | Opens a page in the browser that does what `beacon repo` does |
| `beacon index`, `beacon status` | Refresh the index for the current worktree; show what it holds |
| `beacon locate`, `read`, `pack`, `schema`, `impact`, `note` | What the agent's tools return for the same input |
| `beacon brief <text>` | What the pre-tool hook appends to a subagent's prompt that says this: the files and symbols it names that Beacon knows |
| `beacon run -- <command>` | Runs a test or build command, keeps the full log on disk, prints the failures and the tail |
| `beacon ledger` | Calls and tokens served, by tool and by session |
| `beacon graph modules\|module\|file\|symbol\|find\|map\|changed ... [--json]` | The current worktree's module, file and symbol graphs: which module imports and uses which, a file's symbols and importers, what a symbol uses and what uses it, every file with its imports, and the files changed against `HEAD` |
| `beacon stats overview\|activity\|baseline\|bench\|misses [--days N] [--repo R] [--json]` | The figures behind the page's statistics tabs: what Beacon holds, how it was used, the newest baseline, benchmark and misses reports |
| `beacon misses [--days N] [--repo R] [--logs <dir>]` | From the session logs: searches for names Beacon knows, whole reads of large indexed files, repeat reads, `locate` answers not followed, and how much sessions in tracked repos used Beacon |
| `beacon baseline`, `beacon bench` | Measure where tokens go in existing session logs; run a task set with the tool off and on |
| `beacon serve --mcp`, `beacon hook ...` | What Claude Code starts; not for use by hand |

## How it works

- **Index by content.** Symbols, search text and doc sections are stored once per git blob hash, so any number of worktrees and branches share one index and a new worktree costs only what differs.
- **A view per worktree.** Git's index plus the worktree's uncommitted files. The daemon refreshes it before answering, so pointers match the files the agent will open.
- **A profile per repo** (`~/.beacon/profiles/<repo>.toml`) says how the repo divides into modules, where its schema dump is, how tests are run and what to leave out. `beacon init` proposes one. See [docs/profile.md](docs/profile.md).
- **A list of repos** (`~/.beacon/repos.toml`). A repo can be paused, and unlisted repos can be ignored; Beacon then does nothing there. `beacon repo` and the page from `beacon ui` manage it. See [docs/ui.md](docs/ui.md).
- **Hard budgets.** Every answer is cut to a token budget (800 by default) and says how much was left out.
- **Session features.** A handoff note is handed to the next session on the same branch; a repeated `read` of unchanged code is answered with one line.

## Documentation

| Doc | For |
| --- | --- |
| [docs/install.md](docs/install.md) | Setting Beacon up for a repo, and removing it |
| [docs/profile.md](docs/profile.md) | The profile file, key by key |
| [docs/ui.md](docs/ui.md) | The repo list, `beacon repo` and the page from `beacon ui` |
| [docs/architecture.md](docs/architecture.md) | How each part works and what is stored where |
| [docs/benchmark.md](docs/benchmark.md) | The baseline report and the benchmark harness |
| [docs/handoff.md](docs/handoff.md) | Current state, next steps, open questions |
| [docs/build-plan.md](docs/build-plan.md) | What was built, in what order, and how each piece was checked |
| [docs/decisions/](docs/decisions/) | Why things are the way they are, one record per decision |
| [docs/development.md](docs/development.md) | How work is done in this repo |

The behaviour is specified in the doc "Beacon spec v1".

## Developing

```
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```

A change is done when all three pass on Windows and on Linux. Work happens on the `dev` branch; see [CLAUDE.md](CLAUDE.md) and [docs/development.md](docs/development.md).

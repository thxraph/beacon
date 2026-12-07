# Beacon

Beacon is a local context server that tells a coding agent where to look in a large repository. Instead of searching and reading whole files, the agent asks Beacon and gets back a few one-line pointers, the exact lines it needs, a table's shape, a module's ready-made context, or who uses a symbol and which tests to run, each cut to a token budget.

It is one Rust binary: the command line tool, a background daemon that owns the index, and the MCP server that Claude Code talks to. It runs on Windows and Linux, and keeps everything it knows under `~/.beacon/`; it never writes into the repositories it indexes.

## Status

Every command and tool in the spec is built and tested on both systems, and Beacon is in daily use with Claude Code on nine repositories (TypeScript, Rust, Python and PHP; the largest about 10,000 tracked files). Each wave of work goes through independent review before it is installed; the reviews and what they changed are recorded in [docs/decisions/](docs/decisions/).

What its use shows so far (from the session logs and `beacon stats`): sessions call it (about 2,600 calls in the first two days), `read` sends about a quarter of what reading the whole files would, and sessions that use it run about 30% fewer searches per turn. What is not known: whether whole tasks get cheaper or faster; no on/off comparison has been run ([decision 0009](docs/decisions/0009-no-comparisons-build-to-the-end.md); `beacon bench` can run one). Current state, open questions and next steps are in [docs/handoff.md](docs/handoff.md).

| Language | What Beacon reads |
| --- | --- |
| TypeScript, TSX, JavaScript | symbols, imports, uses |
| Rust | symbols, imports, uses (crate layout, Cargo workspaces) |
| Python | symbols, imports, uses (package roots, `pyproject.toml`, workspaces) |
| PHP | symbols, imports, uses (Composer autoload maps) |
| Shell | functions |
| SQL | `CREATE` statements, and the schema dump `schema` reads |
| Markdown | sections by heading, for `locate --kind docs` |

Other text files are found by `locate`'s text search. Adding a language: [docs/adding-a-language.md](docs/adding-a-language.md).

## What the agent gets

Seven MCP tools. Each has the same command on the command line, so you can see exactly what the agent is told.

| Tool | Answers |
| --- | --- |
| `locate` | "Where is X" and "how does X work": ranked pointers to symbols, tests or doc sections |
| `read` | The lines of pointers, several in one call; a whole file by path; a symbol by `path#name`, or by its name alone when defined in one place |
| `pack` | A module's context: its files, public surface, what it needs, its tests, recorded decisions. `--card` gives just the public surface |
| `schema` | A table's columns, keys, indexes and references, from the repo's schema dump |
| `impact` | The files that import a file, or the symbols and files that use a symbol, and the tests to run for it; with `--changed`, the same for every symbol the uncommitted change touched |
| `note` | Records a decision, a dead end, or a handoff for the next session on the branch |
| `occurrences` | Every line holding a text or a regex, each file's path once, lines trimmed to 160 characters around the match; the files the index skips included ([decision 0079](docs/decisions/0079-occurrences-tool.md)) |

A pointer is one line, built for the calling worktree:

```
src/cart/total.ts:12-48  function cartTotal(items: Item[]): Money  # Sums a cart, tax included.  [3f9a1c2]
```

The last part is the hash of the file content the pointer was built from, so a stale line number is noticed and followed or refused, never served against changed code.

Beside the tools, three Claude Code hooks: one hands a session the branch's handoff note at start; one adds a short note when a session greps for a name Beacon knows or reads a whole large file, and gives a subagent's prompt the pointers for the names it mentions; one logs the path and size of what a session reads, searches and edits.

## Install

Open Claude Code in a clone of this repository and ask:

```
Install Beacon from this checkout and set it up for my repo at <path to your repo>. Follow docs/install.md.
```

It checks the prerequisites, builds and installs the program, indexes your repo, shows you what it would add to Claude Code's settings and asks before installing it. [docs/install.md](docs/install.md) lists the steps it follows; each can be done by hand. Already running Beacon? [docs/upgrading.md](docs/upgrading.md) says what to check when you install a newer build (`beacon --version` tells which one you have).

## Quick start

By hand, with Rust 1.90 or newer and a C compiler ([what you need](docs/install.md#1-what-you-need)):

```
cargo install --locked --path .    # in this checkout: builds and copies beacon to ~/.cargo/bin
cd path/to/your/repo
beacon init          # proposes a profile, indexes, and asks before touching Claude Code's settings
beacon doctor        # checks everything is in place
beacon ui            # the page: activity, repos, the graph, savings, settings
```

`beacon init` asks before it writes anything into Claude Code's settings, backs the files up first, and `beacon init --uninstall` takes its entries out again; a separate question offers a short section for your own `~/.claude/CLAUDE.md` ([details](docs/install.md#3-set-up-a-repo-with-beacon-init)). Then start a new Claude Code session in the repo: `/mcp` lists `beacon`.

Try the tools by hand:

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
| `beacon repo list`, `add`, `remove`, `pause`, `resume`, ... | The repos Beacon tracks: add, remove, pause and resume them, see their worktrees, edit what is left out, switch the read gate (`read-gate on\|off`) |
| `beacon ui` | Opens the page: Activity (calls, sessions, response times, failures), Repos (cards, the index, languages), Graph (2D and 3D), Savings (what `read` kept out of context, the read gate, the baseline, misses and benchmark reports) and Settings. Other computers on the local network can open it read-only, with the second link it prints (the LAN address, same token) ([docs/ui.md](docs/ui.md#on-the-lan)) |
| `beacon index`, `beacon status [--json]` | Refresh the index for the current worktree; show what it holds (`--json`: version, build, daemon and repo state) |
| `beacon --version` | The version and the commit the program was built from |
| `beacon upgrade [--dry-run] [--to <path>]` | Run from a new build (`target/release/beacon upgrade`): installs it over the installed program, backing up `state.db` when it moves to a new version, keeping the old program aside (for a rollback), restarting the daemon and its page, running `doctor`, re-indexing in the background when the index format changed ([docs/install.md](docs/install.md)). A build under `target/` refuses your own Beacon home for every other command ([decision 0053](docs/decisions/0053-upgrade-command.md)) |
| `beacon locate`, `read`, `pack`, `schema`, `impact`, `note`, `occurrences` | What the agent's tools return for the same input (`occurrences --json`: every file and line as JSON) |
| `beacon brief <text>` | What the pre-tool hook appends to a subagent's prompt that says this: the files and symbols it names that Beacon knows |
| `beacon run [--timeout <s>] [--json] -- <command>` | Runs a test or build command, keeps the full log on disk, prints the failures and the tail; `--timeout` ends it and everything it started |
| `beacon ledger [--session <id>] [--since <time>] [--json]` | Calls and tokens served, by tool and by session |
| `beacon impact --changed [--base <rev>] [--json]`, `beacon note --list [--branch] [--since] [--json]` | The change against `HEAD` or any revision, symbol by symbol with users and tests; the repo's notes. With `--json`, the machine-readable answers Dashboard reads ([decision 0050](docs/decisions/0050-json-for-dashboard.md)) |
| `beacon graph modules\|module\|file\|symbol\|find\|map\|changed ... [--json]` | The current worktree's module, file and symbol graphs: which module imports and uses which, a file's symbols and importers, what a symbol uses and what uses it, every file with its imports, and the files changed against `HEAD` |
| `beacon stats overview\|activity\|savings\|baseline\|bench\|misses [--days N] [--repo R] [--json]` | The figures behind the page's views: what Beacon holds, how it was used, what `read` sent against the whole files it named (`savings`), the newest baseline, benchmark and misses reports |
| `beacon misses [--days N] [--repo R] [--logs <dir>]` | From the session logs: searches for names Beacon knows, whole reads of large indexed files, repeat reads, `locate` answers not followed, and how much sessions in tracked repos used Beacon |
| `beacon baseline`, `beacon bench` | Measure where tokens go in existing session logs; run a task set with the tool off and on |
| `beacon daemon --stop` | Stops the daemon (the next call starts it again) |
| `beacon serve --mcp`, `beacon hook ...` | What Claude Code starts; not for use by hand |

## How it works

- **Index by content.** Symbols, imports, uses, search text and doc sections are stored once per git blob hash, so any number of worktrees and branches share one index and a new worktree costs only what differs.
- **A view per worktree.** Git's index plus the worktree's uncommitted files. The daemon refreshes it before answering, so pointers match the files the agent will open.
- **Graphs per worktree.** From the stored imports and uses, the daemon resolves an import graph and a symbol graph per language (TypeScript paths and workspaces, Rust crates, Python packages, Composer maps); `impact`, `pack` and the Graph tab answer from them.
- **A profile per repo** (`~/.beacon/profiles/<repo>.toml`) says how the repo divides into modules, where its schema dump is, how tests are run and what to leave out. `beacon init` proposes one. See [docs/profile.md](docs/profile.md).
- **A list of repos** (`~/.beacon/repos.toml`). A repo can be paused, and unlisted repos can be ignored; Beacon then does nothing there. `beacon repo` and the page from `beacon ui` manage it. See [docs/ui.md](docs/ui.md).
- **Hard budgets.** Every answer is cut to a token budget (800 by default) and says how much was left out.
- **Session features.** A handoff note is handed to the next session on the same branch; a repeated `read` of unchanged code is answered with one line; a session started in a folder above its repo is followed into the repo it works in.
- **One daemon per user**, started on demand, outliving the sessions that started it; one thread per connection, the heavy work (indexing, text search, git status) spread over every core, index access one request at a time.

## Documentation

| Doc | For |
| --- | --- |
| [docs/install.md](docs/install.md) | Installing with Claude Code or by hand on Windows and Linux, setting Beacon up for a repo, updating and removing it |
| [docs/upgrading.md](docs/upgrading.md) | Upgrading an existing install: the steps around each update and what changes, version by version |
| [docs/profile.md](docs/profile.md) | The profile file, key by key |
| [docs/ui.md](docs/ui.md) | The repo list, `beacon repo`, the page from `beacon ui` and who may use it (this machine; the LAN read-only) |
| [docs/architecture.md](docs/architecture.md) | How each part works and what is stored where |
| [docs/benchmark.md](docs/benchmark.md) | The baseline report and the benchmark harness |
| [docs/handoff.md](docs/handoff.md) | Current state, next steps, open questions |
| [docs/build-plan.md](docs/build-plan.md) | What was built, in what order, and how each piece was checked |
| [docs/decisions/](docs/decisions/) | Why things are the way they are, one record per decision |
| [docs/development.md](docs/development.md) | How to work on Beacon: branches, checks on both systems, tests, the page checks, docs and decisions, cleaning up |
| [docs/adding-a-language.md](docs/adding-a-language.md) | Adding a language, step by step: text only, symbols, imports and uses |

The behaviour is specified in the doc "Beacon spec v1".

## Developing

```
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```

A change is done when all three pass on Windows and on Linux. Start with [CONTRIBUTING.md](CONTRIBUTING.md) and [docs/development.md](docs/development.md); [CLAUDE.md](CLAUDE.md) holds the rules every Claude Code session working on Beacon follows.

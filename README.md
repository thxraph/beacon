# Beacon

Beacon is a local context server that tells a coding agent where to look in a large repository. Instead of searching and reading whole files, the agent asks Beacon and gets back a few one-line pointers, the exact lines it needs, a database table's columns and keys, a module's public surface and tests, or who uses a symbol and which tests to run, each cut to a token budget.

It is built for [Claude Code](https://code.claude.com): its tools are plain MCP, but its hooks and its installer are Claude Code's, and no other agent has been tried. It is one Rust binary: the command line tool, a background daemon that owns the index, and the MCP server Claude Code talks to. It runs on Windows and Linux, works offline, keeps everything it knows under `~/.beacon/`, and never writes into the repositories it indexes.

## What the agent gets

Seven MCP tools. Each has the same command on the command line, so you can see exactly what the agent is told. `pack` and `schema` are offered only in a repo that has modules or a schema file.

| Tool | Answers |
| --- | --- |
| `locate` | "Where is X" and "how does X work": ranked pointers to symbols, tests or doc sections |
| `read` | The lines of pointers, several in one call; a whole file by path; a symbol by `path#name`, or by its name alone when defined in one place |
| `pack` | A module's context: its files, public surface, what it needs, its tests, recorded decisions. `--card` gives just the public surface |
| `schema` | A table's columns, keys, indexes and references, from the repo's schema dump |
| `impact` | The files that import a file, or the symbols and files that use a symbol, and the tests to run for it; with `--changed`, the same for every symbol the uncommitted change touched |
| `note` | Records a decision, a dead end, or a handoff (a note the last session leaves for the next one on the branch) |
| `occurrences` | Every line holding a text or a regex, grouped by file, including files the index skips ([decision 0079](docs/decisions/0079-occurrences-tool.md)) |

A pointer is one line, built from the files of the worktree the agent is working in:

```
src/cart/total.ts:12-48  function cartTotal(items: Item[]): Money  # Sums a cart, tax included.  [3f9a1c2]
```

The last part is the hash of the file content the pointer was built from, so a stale line number is noticed and followed or refused, never served against changed code.

When Beacon cannot answer from its index, it says so: `impact` on a name it cannot resolve lists the files that mention it, by text, and `locate` lists the files (up to five) when one name is defined in several ([decision 0083](docs/decisions/0083-safer-answers.md)).

Beacon also installs Claude Code hooks, which act at four moments:

- **At session start:** the branch's handoff note from the last session.
- **Before a tool runs:**
  - a short note when the agent greps for a name Beacon knows;
  - the read gate: the first whole read of an indexed file over 16 KB is held back and answered with the file's outline, so the agent reads only the parts it needs (the same read tried again goes ahead; `beacon repo read-gate off` turns it off);
  - in a subagent's prompt, the pointers for the names it mentions.
- **After a tool runs:** the path and size of what the agent read, searched and edited, which keeps the index fresh and feeds the statistics. A shell command that ends with an error is recorded too ([decision 0085](docs/decisions/0085-failed-commands.md)).
- **Before the agent stops** or a subagent hands back its report: if it changed code whose users or tests it has not dealt with, it is sent back once with their names ([decision 0084](docs/decisions/0084-a-note-before-the-agent-stops.md)).

## What has been measured

- **Per call** (the author's sessions, `beacon stats savings`): `read` sent about a quarter of the bytes of the whole files it was asked about.
- **Per session, nothing is shown yet.** Sessions that called Beacon ran about 30% fewer searches per turn than sessions before it was installed, but used as many tokens per turn, and the two groups did different work, so they do not compare.
- **One task, three setups** (2026-12): the same coding task of about ten minutes on a copy of a large TypeScript monorepo, one run per setup, each checked by the same hidden tests:

  | Setup | Tests | Time | Input tokens | Cost |
  | --- | --- | --- | --- | --- |
  | Claude Code alone | 16/16 | 455 s | 942k | $0.89 |
  | With the TypeScript 7 language server | 16/16 | 396 s | 1,214k | $0.97 |
  | With Beacon | 16/16 | 245 s | 932k | $1.02 |

  Beacon's run was the fastest. Most of the gap is time inside shell commands (the type check and the tests: 143 s against 314 s), which one run cannot credit to Beacon; outside them the three runs took 141 s, 114 s and 102 s. Its input tokens matched the bare run and it cost 15% more: Beacon's tool definitions and rules add to every session's prompt. The agent with the language server never called it, so that row is in effect a second run without tools, and the distance between the first two rows (59 s, 272k tokens) shows how far two runs of the same setup can differ. The task came from a repository Beacon is used on daily; the model was Claude Opus and Beacon was 0.3.2 with its optional `CLAUDE.md` section. One run per setup shows a direction, not a result; `beacon bench` runs such comparisons ([docs/benchmark.md](docs/benchmark.md)).

## What it does on your machine

- **Its own folder.** The index, logs and settings live under `~/.beacon/`. Beacon never writes, generates or moves a file in a repository.
- **Claude Code's user settings, after your yes.** `beacon init` shows the MCP server it would add to `~/.claude.json` and the seven hook entries it would add to `~/.claude/settings.json`, asks, and backs both files up first. They are user-wide: from then on every Claude Code session on the machine has Beacon, and a repository is indexed the first time a session works in it (`beacon repo unlisted ignore` keeps Beacon to the repos you list; `beacon repo pause <repo>` stops it in one). A second question offers a short section for your `~/.claude/CLAUDE.md`; without it, sessions use Beacon less. `beacon init --uninstall` takes all of it out again.
- **A background daemon,** started on demand, which stays up after the session ends (`beacon daemon --stop`).
- **What it records.** Per tool call, the path and size of what the agent read, searched or edited, kept 90 days; never file content, command text or search patterns. Once a day the daemon reads Claude Code's session logs to write a usage report into `~/.beacon/`.
- **The network.** Beacon sends nothing about you or your code anywhere; its answers go into the agent's context like any other tool's output. Its one request of its own is an anonymous check for a newer release on GitHub, about once a day (`BEACON_UPDATE_URL=off` turns it off).
- **The page.** `beacon ui` opens a local web page: activity, repos, the graph, savings and settings. Nothing listens on the network until you first run it; from then on the daemon serves the page on one port at every start. This machine, with the token in the address, can change things; another computer on the local network that has the same address gets a read-only view (repo names, paths, symbol names and statistics, no source text). The token travels over plain HTTP. Deleting `~/.beacon/ui.json` and stopping the daemon ends it ([docs/ui.md](docs/ui.md#on-the-lan)).

## Install

You need Windows or Linux, git, Rust 1.90 or newer, a C compiler and Claude Code ([what you need](docs/install.md#1-what-you-need)). On Windows the C compiler is the Visual Studio Build Tools' C++ workload, which needs administrator rights to install. There are no prebuilt binaries: the build takes a few minutes and several GB of disk, which `cargo clean` frees afterwards.

```
git clone https://github.com/thxraph/beacon.git
cd beacon
```

Then open Claude Code in that folder and ask:

```
Install Beacon from this checkout and set it up for my repo at <path to your repo>. Follow docs/install.md.
```

It checks the prerequisites (installing Rust with rustup if it is missing), builds and installs the program, indexes your repo, and asks before it changes Claude Code's settings. [docs/install.md](docs/install.md) lists the steps it follows; each can be done by hand. Already running Beacon? [docs/upgrading.md](docs/upgrading.md) says what to check when you install a newer build (`beacon --version` tells which one you have).

### Install by hand

In the clone:

```
cargo install --locked --path .    # builds and copies beacon to ~/.cargo/bin
cd path/to/your/repo
beacon init          # proposes a profile, indexes, and asks before it changes Claude Code's settings
beacon doctor        # checks everything is in place
```

Then start a new Claude Code session in the repo: `/mcp` lists `beacon`.

### Try it

```
beacon locate "invitation expiry"
beacon read src/cart/total.ts cartTotal
beacon read src/cart/total.ts cartTotal --and src/cart/tax.ts#taxOf
beacon pack                    # lists the repo's modules
beacon pack invitations
beacon schema orders
beacon impact src/cart/total.ts
beacon impact --changed        # what your uncommitted change touched, and the tests to run
beacon ui                      # the local web page
```

### Remove

`beacon init --uninstall` removes Beacon's entries from Claude Code's settings and offers to remove its section from your `CLAUDE.md`. To remove the program and its data as well: close Claude Code, run `beacon daemon --stop` and `cargo uninstall beacon`, and delete `~/.beacon` ([docs/install.md](docs/install.md#10-removing-it)).

## Languages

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

## Known limits

- **Claude Code only.** The MCP tools could serve another agent, but the hooks, the installer and the read gate are Claude Code's.
- **Windows and Linux only.** macOS is not supported: the daemon's socket is Linux's.
- **Uses are found by name and import, not by types.** Calls through dynamic dispatch, computed names or a value whose type is only known to the compiler can be missed or over-counted; `impact` says when it answers by text instead.
- **Ranking works best on names and keywords.** Questions in ordinary words rank worse.
- **Built from source.** No prebuilt binaries yet.

## Status

Version 0.3.3, tested on Windows and Linux. One developer, the author, uses it daily with Claude Code on TypeScript, Rust, Python and PHP repositories, the largest about 14,000 files. Beacon is written with Claude Code: each change is built by an agent session from a written brief and checked by separate reviewer sessions before release; what they found and what changed is recorded in [docs/decisions/](docs/decisions/).

## Commands

Everyday:

| Command | What it does |
| --- | --- |
| `beacon init`, `beacon doctor` | Set a repo up; check the setup |
| `beacon repo list`, `add`, `remove`, `pause`, `resume`, ... | The repos Beacon tracks: add, remove, pause and resume them, see their worktrees, edit what is left out, set what happens in unlisted repos, switch the read gate |
| `beacon ui` | Opens the local web page: Activity, Repos, Graph, Savings, Settings ([docs/ui.md](docs/ui.md)) |
| `beacon index`, `beacon status [--json]` | Refresh the index for the current worktree; show what it holds |
| `beacon locate`, `read`, `pack`, `schema`, `impact`, `note`, `occurrences` | What the agent's tools return for the same input |
| `beacon impact --changed [--base <rev>] [--json]`, `beacon note --list [--json]` | The change against `HEAD` or any revision, symbol by symbol with users and tests; the repo's notes. `--json` gives machine-readable answers for other tools ([decision 0050](docs/decisions/0050-json-for-dashboard.md)) |
| `beacon run [--timeout <s>] [--json] -- <command>` | Runs a test or build command, keeps the full log on disk, prints the failures and the tail |
| `beacon run --from-log <file> --exit <code> [--json]` | The same answer for a log already saved; starts nothing |
| `beacon upgrade [--dry-run]` | Run from a new build (`target/release/beacon upgrade`): installs it over the installed program and restarts the daemon, keeping the old program for a rollback ([docs/upgrading.md](docs/upgrading.md)) |
| `beacon --version` | The version and the commit the program was built from |

Measuring and diagnosing:

| Command | What it does |
| --- | --- |
| `beacon ledger [--days N]`, `--json [--session <id>] [--since <time>]` | Calls and tokens served, by tool and by session |
| `beacon stats overview\|activity\|savings\|baseline\|bench\|misses` | The figures behind the page's views |
| `beacon misses [--days N] [--repo R]` | From the session logs: what went around Beacon (searches for names it knows, whole reads, repeat reads) |
| `beacon graph modules\|module\|file\|symbol\|find\|map\|changed\|board` | The worktree's module, file and symbol graphs |
| `beacon brief <text>` | What the pre-tool hook would add to a subagent's prompt that says this |
| `beacon baseline`, `beacon bench` | Measure where tokens go in existing session logs; run a task set with the tool off and on |
| `beacon daemon --stop` | Stops the daemon (the next call starts it again) |
| `beacon serve --mcp`, `beacon hook ...` | What Claude Code starts; not for use by hand |

## How it works

- **Index by content.** Symbols, imports, uses, search text and doc sections are stored once per git blob hash, so any number of worktrees and branches share one index and a new worktree costs only what differs.
- **A view per worktree.** Git's index plus the worktree's uncommitted files. The daemon refreshes it before answering, so pointers match the files the agent will open.
- **Graphs per worktree.** From the stored imports and uses, the daemon resolves an import graph and a symbol graph per language (TypeScript paths and workspaces, Rust crates, Python packages, Composer maps); `impact`, `pack` and the Graph tab answer from them.
- **A profile per repo** (`~/.beacon/profiles/<repo>.toml`) says how the repo divides into modules, where its schema dump is, how tests are run and what to leave out. `beacon init` proposes one. See [docs/profile.md](docs/profile.md).
- **A list of repos** (`~/.beacon/repos.toml`). A repo can be paused, and unlisted repos can be ignored; Beacon then does nothing there. See [docs/ui.md](docs/ui.md).
- **Hard budgets.** Every answer is cut to a token budget (800 by default, 2,000 for `occurrences`) and says how much was left out.
- **Session features.** A handoff note is handed to the next session on the same branch; a repeated `read` of unchanged code is answered with one line; a session started in a folder above its repo is followed into the repo it works in.
- **One daemon per user**, started on demand, outliving the sessions that started it; the heavy work (indexing, text search, git status) is spread over every core, answers are read beside each other, and only writes to the index wait their turn.

## Documentation

| Doc | For |
| --- | --- |
| [docs/install.md](docs/install.md) | Installing with Claude Code or by hand on Windows and Linux, setting Beacon up for a repo, updating and removing it |
| [docs/upgrading.md](docs/upgrading.md) | Upgrading an existing install: the steps around each update and what changes, version by version |
| [docs/profile.md](docs/profile.md) | The profile file, key by key |
| [docs/ui.md](docs/ui.md) | The repo list, `beacon repo`, the page from `beacon ui` and who may use it (this machine; the LAN read-only) |
| [docs/architecture.md](docs/architecture.md) | How each part works and what is stored where |
| [docs/benchmark.md](docs/benchmark.md) | The baseline report and the benchmark harness |
| [docs/build-plan.md](docs/build-plan.md) | What was built, in what order, and how each piece was checked |
| [docs/decisions/](docs/decisions/) | Why things are the way they are, one record per decision |
| [docs/development.md](docs/development.md) | How to work on Beacon: branches, checks on both systems, tests, the page checks, docs and decisions, cleaning up |
| [docs/adding-a-language.md](docs/adding-a-language.md) | Adding a language, step by step: text only, symbols, imports and uses |

## Developing

```
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```

A change is done when all three pass on Windows and on Linux. Start with [CONTRIBUTING.md](CONTRIBUTING.md) and [docs/development.md](docs/development.md); [CLAUDE.md](CLAUDE.md) holds the rules every Claude Code session working on Beacon follows. Questions and bugs: open an issue on GitHub.

## License

GPL-3.0: see [LICENSE](LICENSE).

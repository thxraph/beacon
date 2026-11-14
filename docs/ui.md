# The repo list and the page

Beacon keeps a list of the repos it tracks. `beacon repo` manages it from the command line, and `beacon ui` opens a page in the browser that does the same through the same daemon methods. Decisions [0027](decisions/0027-repo-list-and-states.md) and [0028](decisions/0028-browser-ui.md) record why.

## The list and the three states

The list is `~/.beacon/repos.toml` (or `<BEACON_HOME>/repos.toml`):

```toml
unlisted = "track"            # or "ignore"; a missing file or key means "track"

[[repo]]
path = "D:/work/shop/.git"    # the repository's common dir, as `beacon status` prints it
paused = false
```

- **active**: listed and not paused. Beacon serves it.
- **paused**: listed with `paused = true`. Beacon does not sync, index or answer for it.
- **unlisted**: no entry. With `unlisted = "track"` (the default) it is served and tracked on first use, as before the list existed. With `unlisted = "ignore"` it is treated like a paused repo.

For a paused or ignored repo:

- `locate`, `read`, `pack`, `schema`, `impact`, `note` and `index` answer one line, not an error, and write no ledger row. Paused: ``Beacon is paused for this repository; run `beacon repo resume <name>` to use it again``. Ignored: ``Beacon does not track this repository; run `beacon repo add` in it to track it``.
- `beacon status` still works; its `state:` line says `active`, `paused`, `unlisted (tracked on use)` or `unlisted (ignored)`.
- The two hooks do nothing.
- `beacon serve --mcp` sends no routing rule and an empty tool list, so the session does not carry Beacon at all. The MCP process reads the list when it starts: a pause or resume takes effect for sessions started afterwards.
- `beacon doctor` prints one line with the state.

Paths in the list are compared like a profile's `[repo] path`: `/` or `\`, a trailing `/` and case do not matter. Beacon edits the file keeping its comments and order, and replaces it atomically. The daemon reads it again when its size or modification time changes, so a hand edit counts on the next call.

## `beacon repo`

`<repo>` is a repo's name (its profile's `[repo] name`, else the repository's folder name), its common dir, or a path inside it. A name or common dir of a known repo always means that repo; the argument is taken as a path (relative to the current folder) only when no known repo has that name, so `beacon repo pause docs` pauses the repo named `docs` even inside a repo with a `docs/` folder, while `.`, `./docs` and `src` are paths. Every subcommand works outside a git worktree.

| Command | What it does |
| --- | --- |
| `beacon repo list` | Every repo Beacon knows (listed, or in the index): name, common dir, state, whether its folder exists, its profile, synced worktrees, files and symbols in the main worktree's view, last call |
| `beacon repo add [<path>] [--dry-run]` | Writes a proposed profile if none applies (never overwrites one), lists the repo as active, then syncs and indexes that worktree. `--dry-run` only prints what it would do, with the proposed profile |
| `beacon repo remove <repo> [--profile]` | Removes the entry and the index data of the repo's worktrees, then prunes. `--profile` also deletes its profile in the Beacon home, but only one whose `[repo] path` is this repo's common dir; a home profile without that path applies to every repo of the same folder name, so it is kept and the answer says why. Notes, ledger rows, task packs and an in-repo `.beacon.toml` are never touched. With `unlisted = "track"` the repo is tracked again on its next call |
| `beacon repo pause <repo>`, `resume <repo>` | Sets `paused`; lists the repo first if it was unlisted |
| `beacon repo worktrees <repo>` | Its synced worktrees: root, whether the folder exists, tracked files, uncommitted entries, folders left out for size, last call; and how many of git's worktrees are not synced yet |
| `beacon repo forget <worktree root>` | Drops that worktree's index data and prunes. It is synced again on its next call |
| `beacon repo sync <worktree root>` | Syncs and indexes that worktree now, as `beacon index` in it does |
| `beacon repo exclude <repo> [--search G]... [--never G]... [--remove G]...` | Prints the profile's `[exclude] search` and `never_index` and the folders left out for size; the flags add patterns, `--remove` takes one out of both lists |
| `beacon repo folders <repo> [<path>]` | The folders under `<path>` in the main worktree's view, each with its file count and state: `indexed`, `search-excluded`, `never-indexed`, `left-out` (more than 500 untracked files, decision 0023) or `mixed` |
| `beacon repo unlisted [track\|ignore]` | Prints or sets the policy for unlisted repos |

**Profile edits** (`exclude`, and the page's folder buttons) go to the home profile, `~/.beacon/profiles/<name>.toml`, keeping its comments. If only an in-repo `.beacon.toml` applies, it is copied to the home profile with `[repo] path` set, and the copy is edited; the answer says so. If no profile applies, a proposed one is created as `repo add` would. An edit whose result does not parse is not written, and the error says why.

`beacon init` lists the repo too: it is `beacon repo add` plus the install question.

## `beacon ui`

```
beacon ui            # prints the address and opens it in the default browser
beacon ui --no-open  # only prints it
```

The daemon starts its HTTP listener the first time it is asked and keeps it until it stops. Without `beacon ui` it listens on nothing but its socket. If the browser cannot be started, the address is still printed. A daemon restart (`beacon daemon --stop`, or a rebuilt binary) gives a new address; run `beacon ui` again.

### Sections

The tabs, in order: Overview (shown first), Repos, Activity, Token use, Benchmark, Settings. The statistics tabs are described under [Statistics](#statistics).

- **Header:** version, the daemon's pid and uptime, the Beacon home.
- **Repos:** every repo with its state, worktrees, files, symbols and last call, and Pause or Resume and Remove per row. **Add folder** opens a dialog with a path box and a folder browser (git repos are marked); **Check folder** shows what tracking would do, with the proposed profile, and **Track** adds and indexes it. **Remove** asks first, says what is deleted and kept, and offers to delete the profile too.
- **Repo detail** (click a repo's name): state, counts, the profile's path and text; **Worktrees** with Sync now and Forget; **Folders**, browsable, with Leave out of search, Never index and Include again per folder (each adds or removes the pattern `<folder>/**` that `repo.folders` gives as the folder's `pattern`, with `[ ] * ? { }` in the folder's path escaped as `[[]`, `[]]`, `[*]`, `[?]`, `[{]`, `[}]`, so a folder named `[id]` means that folder only); **Patterns**, the two lists with a box for other globs.
- **Settings:** the policy for unlisted repos, and the list file's path.

The page is plain HTML, CSS and JavaScript embedded in the binary (`assets/ui/`). It loads nothing from anywhere else. After every change it reloads what it shows from the daemon.

### Access rules

The page can remove index data and edit profiles, so only this machine, and only the address `beacon ui` printed, can use it:

- The listener binds `127.0.0.1` on a port the system picks.
- A random token (32 bytes from the system's random source, in hex) is made when the listener starts. `GET /` serves the page only with `?t=<token>`; otherwise a short page says to run `beacon ui`.
- Every `/api/<method>` call must be a `POST` with `Content-Type: application/json` and the token in `X-Beacon-Token`. Tokens are compared in constant time. Bodies over 64 KB are refused.
- A request whose `Host` is not `127.0.0.1:<port>` or `localhost:<port>` is refused, which stops DNS rebinding. A request with an `Origin` other than the page's own is refused. No CORS headers are sent, so another web page cannot read an answer or send the custom header.
- Every response carries `Content-Security-Policy: default-src 'self'; frame-ancestors 'none'`, `X-Content-Type-Options: nosniff`, `Referrer-Policy: no-referrer` and `Cache-Control: no-store`. The page puts every value into the document as text, never as markup.
- The page keeps the token in the tab's `sessionStorage` and takes it out of the address bar. On a reload the server sees no token and sends the short page; its script finds the token in `sessionStorage`, removes it and loads `/?t=<token>` once, keeping the address's `#...`, so a reload shows the same tab and repo and a stale token cannot loop. A malformed address (`#repo/%`) shows the default tab.

### API

`POST /api/<method>` with a JSON object, answered `{"ok": true, "result": …}` or `{"ok": false, "error": "…"}`. The methods are the `repo.*` methods above (`repo.list`, `repo.add`, `repo.remove`, `repo.pause`, `repo.resume`, `repo.worktrees`, `repo.forget`, `repo.sync`, `repo.exclude`, `repo.folders`, `repo.unlisted`), the `stats.*` methods below (`stats.overview`, `stats.activity`, `stats.baseline`, `stats.bench`), the `graph.*` methods (`graph.modules`, `graph.module`, `graph.file`, `graph.symbol`, `graph.find`; see [architecture.md](architecture.md#the-graph-methods)), plus:

- `daemon`: version, pid, uptime, home folder, list file, index file size.
- `fs.list {path}`: the folders directly under an absolute `path` (names only, never files or contents), each marked when it holds `.git`, and the parent. Without `path`: the home folder, then the drives on Windows or the root folder elsewhere.

## Statistics

Four tabs show what Beacon already records; nothing new is measured for them. Each is one daemon method, and `beacon stats <overview|activity|baseline|bench>` prints the same figures as text (`--json` for the method's answer; `--days N` and `--repo <repo>` for `activity`). How the methods work is in [architecture.md](architecture.md#statistics).

Charts are inline SVG drawn by the page. Each tool has one colour in every chart and legend; every bar has a tooltip with its exact value, and a table with the same numbers sits under each chart. An empty period or a missing file gives a sentence, not empty axes.

### Overview (`stats.overview`)

| Figure | Meaning and source |
| --- | --- |
| Daemon | Version, pid, uptime, Beacon home |
| Repos | Every repo Beacon knows (`repo.list`), by state |
| Worktrees synced | Rows of the index's `worktree` table |
| Files in views | Paths in all synced worktrees' effective views, summed over worktrees (a file in two worktrees counts twice) |
| Distinct contents | Rows of `blob`: each distinct file content once, however many worktrees hold it; split into indexed, skipped (binary, too large) and still to index |
| Symbols, doc sections | Rows of `symbol` and `doc_section` (per distinct content) |
| Index size, Index file | The pages of `index.db` by table (`dbstat`, write-ahead log included), grouped into search text, symbols, symbol uses, doc sections, views, the rest and free pages; one stacked bar and a table. The file on disk can be smaller while pages sit in the write-ahead log |
| Needs attention | One sentence per problem, with its repo: a repo folder or a worktree that is gone, a folder left out for size (more than 500 untracked files), a profile that does not parse, contents still to index. Or "Nothing needs attention" |

### Activity (`stats.activity`)

A period switch (today, 7 days, 30 days, all) and a repo filter. A period of N days is today and the N - 1 days before it, cut at midnight local time (UTC where the daemon cannot read the local offset; the page says which). All figures come from the ledger in `state.db` (one row per Beacon tool call) and, for the last panel, the hooks' touch log.

| Figure | Meaning and source |
| --- | --- |
| Calls per day | Ledger rows per day, stacked by tool; the switch shows tokens served instead |
| Per tool | Calls, tokens served (`budget::tokens` of the answer), median and 95th-percentile milliseconds in the handler, failed calls |
| read against whole files | The tokens `read` served against the tokens of the whole files it named (their bytes / 4), as `beacon ledger` prints it. A comparison, not a measured saving: an agent might not have read the whole files otherwise. Only rows that recorded the file sizes count |
| Sessions | Sessions with a ledger row in the period (command-line calls, session `cli`, not counted), and the 20 most recent with first and last call, calls and tokens (`cli` included, as in `beacon ledger`) |
| What still goes around Beacon | Only when the hooks recorded rows in the period, else one sentence why (not installed, or nothing in this period). Sessions the hooks saw and how many of them called a Beacon tool (matched on the session id; after a `/clear` the hooks record a new id that the ledger never has, since the MCP process keeps its old one, so this count is low for sessions that were cleared); bytes of files opened through Beacon's `read` (bytes served) against the built-in Read and shell reads (`cat`, `sed`, `head`, ... as the hook classifies them); the hook's rows per action; the ten files read most often through the built-in Read and the shell, with reads and the largest size one read returned (the log does not record whether a read took the whole file) |

### Token use (`stats.baseline`)

The newest `baseline-<date>.json` that `beacon baseline` writes beside its report: where tool output went by category (bytes, est. tokens = bytes / 4, share), input tokens (uncached, written to cache, total), the share re-read from cache (cache read / total input), input tokens per turn, output tokens, subagent runs by agent type with median turns and input tokens, the window the report covers and its date. With no JSON the tab names the command to run; a Markdown report from an older build needs `beacon baseline` again.

### Benchmark (`stats.bench`)

Per suite under `<home>/bench/`, its newest results folder: every run (task, arm, check, turns, input tokens, cost), and for each task with runs with Beacon both off and on, the median turns and input tokens and the passes per arm side by side. Medians count runs where the agent ran and left a transcript, as in the bench report. With no results, one sentence.


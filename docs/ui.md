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

`<repo>` is a repo's name (its profile's `[repo] name`, else the repository's folder name) or a path inside it. Every subcommand works outside a git worktree.

| Command | What it does |
| --- | --- |
| `beacon repo list` | Every repo Beacon knows (listed, or in the index): name, common dir, state, whether its folder exists, its profile, synced worktrees, files and symbols in the main worktree's view, last call |
| `beacon repo add [<path>] [--dry-run]` | Writes a proposed profile if none applies (never overwrites one), lists the repo as active, then syncs and indexes that worktree. `--dry-run` only prints what it would do, with the proposed profile |
| `beacon repo remove <repo> [--profile]` | Removes the entry and the index data of the repo's worktrees, then prunes. `--profile` also deletes its profile in the Beacon home. Notes, ledger rows, task packs and an in-repo `.beacon.toml` are never touched. With `unlisted = "track"` the repo is tracked again on its next call |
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

- **Header:** version, the daemon's pid and uptime, the Beacon home.
- **Repos:** every repo with its state, worktrees, files, symbols and last call, and Pause or Resume and Remove per row. **Add folder** opens a dialog with a path box and a folder browser (git repos are marked); **Check folder** shows what tracking would do, with the proposed profile, and **Track** adds and indexes it. **Remove** asks first, says what is deleted and kept, and offers to delete the profile too.
- **Repo detail** (click a repo's name): state, counts, the profile's path and text; **Worktrees** with Sync now and Forget; **Folders**, browsable, with Leave out of search, Never index and Include again per folder (each adds or removes the pattern `<folder>/**`); **Patterns**, the two lists with a box for other globs.
- **Settings:** the policy for unlisted repos, and the list file's path.

The page is plain HTML, CSS and JavaScript embedded in the binary (`assets/ui/`). It loads nothing from anywhere else. After every change it reloads what it shows from the daemon.

### Access rules

The page can remove index data and edit profiles, so only this machine, and only the address `beacon ui` printed, can use it:

- The listener binds `127.0.0.1` on a port the system picks.
- A random token (32 bytes from the system's random source, in hex) is made when the listener starts. `GET /` serves the page only with `?t=<token>`; otherwise a short page says to run `beacon ui`.
- Every `/api/<method>` call must be a `POST` with `Content-Type: application/json` and the token in `X-Beacon-Token`. Tokens are compared in constant time. Bodies over 64 KB are refused.
- A request whose `Host` is not `127.0.0.1:<port>` or `localhost:<port>` is refused, which stops DNS rebinding. A request with an `Origin` other than the page's own is refused. No CORS headers are sent, so another web page cannot read an answer or send the custom header.
- Every response carries `Content-Security-Policy: default-src 'self'; frame-ancestors 'none'`, `X-Content-Type-Options: nosniff`, `Referrer-Policy: no-referrer` and `Cache-Control: no-store`. The page puts every value into the document as text, never as markup.
- The page keeps the token in the tab's `sessionStorage` and takes it out of the address bar. On a reload the server sees no token and sends the short page; its script finds the token in `sessionStorage`, removes it and loads `/?t=<token>` once, so a reload works and a stale token cannot loop.

### API

`POST /api/<method>` with a JSON object, answered `{"ok": true, "result": …}` or `{"ok": false, "error": "…"}`. The methods are the `repo.*` methods above (`repo.list`, `repo.add`, `repo.remove`, `repo.pause`, `repo.resume`, `repo.worktrees`, `repo.forget`, `repo.sync`, `repo.exclude`, `repo.folders`, `repo.unlisted`), plus:

- `daemon`: version, pid, uptime, home folder, list file, index file size.
- `fs.list {path}`: the folders directly under an absolute `path` (names only, never files or contents), each marked when it holds `.git`, and the parent. Without `path`: the home folder, then the drives on Windows or the root folder elsewhere.

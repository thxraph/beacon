# The repo list

Beacon keeps a list of the repos it tracks. `beacon repo` manages it from the command line through daemon methods. Decision [0027](decisions/0027-repo-list-and-states.md) records why.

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

**Profile edits** (`exclude`) go to the home profile, `~/.beacon/profiles/<name>.toml`, keeping its comments. If only an in-repo `.beacon.toml` applies, it is copied to the home profile with `[repo] path` set, and the copy is edited; the answer says so. If no profile applies, a proposed one is created as `repo add` would. An edit whose result does not parse is not written, and the error says why.

`beacon init` lists the repo too: it is `beacon repo add` plus the install question.

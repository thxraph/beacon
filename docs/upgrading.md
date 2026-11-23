# Upgrading Beacon

What to do when you already run Beacon and install a newer build, and what changes underneath. The steps for building and replacing the program are in [install.md](install.md) ("Updating on Windows", "Updating on Linux"); this page says what to check around them, version by version.

## Which build you have

```
beacon --version        # beacon 0.2.2 (<commit>)
```

Builds before 0.2.0 have no `--version` (they answer `unexpected argument '--version'`); they are all "0.1.0". `beacon status --json` gives the same `version` and `build`.

## The steps, every time

1. Optional, if you might want to go back to the build you have: stop the daemon (`beacon daemon --stop`) and copy `~/.beacon/state.db` (with `state.db-wal` and `state.db-shm` if they exist) somewhere safe. A newer build may move the state file to a version older builds refuse (below); the index needs no copy, it rebuilds itself.
2. Build and replace the program as [install.md](install.md) says for your system. On Windows the steps end with `beacon ui --no-open`; on Linux run any `beacon` command afterwards (`beacon status`). That first start of the new file is the slow one: on Windows the antivirus scans a newly written program before it runs, which took 2 to 6 seconds here ([decision 0049](decisions/0049-hook-start-up.md)), and it is better paid by you than by a session's hook.
3. Run `beacon doctor` in a repo. It names anything left to do; run `beacon init` there only when it says the hooks or the MCP entry are older than the program.
4. On Windows, delete `~/.cargo/bin/beacon.old.exe` once the Claude Code sessions that started before the update have ended (Windows refuses while one still runs it).

Running sessions need no restart: their next call starts the new daemon, and the page keeps its address and token.

## From 0.1.0 (any build before 2026-11-21) to 0.2.0

**The state file moves to version 8, one way.** The first `beacon` process of the new build to open `~/.beacon/state.db` (usually a hook) adds two columns: the session that wrote each note, and whether Claude Code gave a call's session id. It takes a moment, runs once, and keeps every row; older ledger rows get the second column from the id's shape. After that, a 0.1.0 build refuses to open the file ("newer than this build knows"), so its notes, ledger and hook log stop working; its hooks stay silent and never fail a session. To go back, restore the copy from step 1.

**The index is kept.** Its format did not change, so nothing is rebuilt. The way edited files are refreshed did change (they take git's own blob id, and Beacon keeps their size and time only when they are more than 2 seconds old); that takes effect on the next refresh of each worktree, with nothing to do.

**`beacon init` is needed only for hooks older than 2026-11-20.** Builds since 2026-11-20 already wrote the `PreToolUse` matcher that also covers Beacon's own tools ([decision 0044](decisions/0044-answer-for-the-callers-worktree.md)). `beacon doctor` says `PROBLEM` on that line if yours is older; `beacon init` in any repo fixes it for all of them (the settings are user-wide).

**Agents meet the read gate** ([decision 0048](decisions/0048-read-gate.md)). In sessions that have Beacon's tools, the first time an agent reads a whole indexed code or test file over 16 KB, the read is refused and the agent gets the file's outline (its largest symbols with their lines) and the advice to read the ranges it needs. The same read tried again goes through, so no agent is ever stuck. A repeat read of lines the agent already has, from an unchanged file, is refused once the same way. Nothing is refused when the daemon is slow or absent, the repo is paused, the file is small, not indexed or not code, or the agent's definition has none of Beacon's tools. From 0.2.1 it can be turned off on its own (below); in 0.2.0, `beacon repo pause <repo>` stops all of Beacon for a repo, and `beacon init --uninstall` removes the hooks. `beacon misses` counts the refusals and what the agents did next.

**JSON output and new options** ([decision 0050](decisions/0050-json-for-dashboard.md)): `--json` on `status`, `impact --changed`, `run`, `note --list` and `ledger`; `impact --changed --base <rev>`; `run --timeout <seconds>`; `note --list --branch/--since`; `ledger --session/--since`. The text output is unchanged.

**The ledger no longer lists command-line calls as a session.** Calls made from the command line (logged under the session `cli`) are left out of `beacon ledger`'s session table and of `beacon stats activity`'s recent sessions; they still count in the totals.

## From 0.2.0 to 0.2.1

**The read gate has a switch** ([decision 0048](decisions/0048-read-gate.md), "The switch"). To turn it off for every repo: `beacon repo read-gate off` (or the Read gate choice in the page's Settings, or `read_gate = "off"` at the top of `~/.beacon/repos.toml`). For one repo, in its profile ([profile.md](profile.md)):

```toml
[hooks]
read_gate = false     # true turns it on for this repo while the list says off
```

Off, no read is held back: a whole read of a large indexed file gets the outline as a note beside it, as before 0.2.0. The running daemon takes either change on the next call; `beacon doctor` in a repo says which applies there.

**Nothing to migrate.** A `repos.toml` or a profile without the key keeps the gate on, as in 0.2.0. Going back to 0.2.0 after setting either key: remove it first, since 0.2.0 refuses a list or a profile with a key it does not know.

## From 0.2.1 to 0.2.2

**Every index rebuilds once.** In TypeScript and JavaScript, a method called through `this` or `super` (or a class's static method through its name) now counts as used by the method calling it ([decision 0051](decisions/0051-this-and-super-uses.md)), so `impact Class.method`, `impact --changed` and the graph list those users. The index format went from 16 to 17 for it: each repo's index rebuilds itself on its first call with the new build (a large repo takes 15 to 25 seconds once; `beacon repo sync <folder>` does it right away). Nothing else to do.

**`run --json` gives one failure per test** in later 0.2.2 builds (tell them apart by the commit `beacon --version` prints): for vitest and jest, `cargo test` and pytest, each entry of `failures` is one failing test from its header, without the runner's preamble or summary block ([decision 0050](decisions/0050-json-for-dashboard.md), "Failures per test"). Nothing to do on upgrade.

## Between builds before 0.2.0

Every build before 2026-11-21 calls itself 0.1.0, and they differ a lot. Two things an upgrade across them can bring, both automatic:

- **An index rebuild.** When the index format changed, every repo's index rebuilds itself on its first call with the new build (a large repo takes 15 to 25 seconds once; `beacon repo sync <folder>` does it right away).
- **A state file step.** As above: one way, a copy of `state.db` is the way back.

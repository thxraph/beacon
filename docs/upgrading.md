# Upgrading Beacon

What to do when you already run Beacon and install a newer build, and what changes underneath. The steps for building and replacing the program are in [install.md](install.md#9-updating); this page says what to check around them, version by version.

## Which build you have

```
beacon --version        # beacon 0.2.6 (<commit>)
```

Builds before 0.2.0 have no `--version` (they answer `unexpected argument '--version'`); they are all "0.1.0". `beacon status --json` gives the same `version` and `build`.

## The steps, every time

1. Build: `cargo build --release` in the checkout.
2. From a repo, in a shell without `BEACON_HOME` (it refuses any home but `~/.beacon`, the one the installed program serves), run `target/release/beacon upgrade --dry-run` (`target\release\beacon.exe` on Windows) and read the steps it prints: which program it replaces (the one Claude Code's settings run, else `~/.cargo/bin/beacon`), whether it backs up `state.db`, and whether it re-indexes. Then run it without `--dry-run` ([install.md](install.md), [decision 0053](decisions/0053-upgrade-command.md)). It does what used to be done by hand:
   - When the new build moves the state file to a version older builds refuse (below), it first copies `~/.beacon/state.db` to `~/.beacon/state-<old version>-backup-<date>/state.db`, one consistent file. The index needs no copy; it rebuilds itself. How to go back is below.
   - It stops the daemon, keeps the old program aside (`beacon.old.exe` on Windows, or `beacon.old2.exe` and on while an older one still runs; `beacon.old` on Linux) and deletes the earlier ones nothing runs any more, and copies itself in.
   - It runs the installed program once: that first start of a new file is the slow one, since on Windows the antivirus scans it before it runs, which took 2 to 6 seconds here ([decision 0049](decisions/0049-hook-start-up.md)), and it is better paid by you than by a session's hook. If it does not run at all, the upgrade puts the old program back, starts it and fails saying so. Then it starts the daemon with its page (when `beacon ui` was ever run) and prints `beacon doctor`'s lines.
   - When the index format changed, it starts re-indexing every listed repo in the background and returns; until a repo's turn comes, its first call rebuilds it.
3. Read doctor's lines. Run `beacon init` in a repo only when they say the hooks or the MCP entry are older than the program.
4. `cargo clean` in the checkout: the build is no longer needed once `beacon --version` names the new one.

Running sessions need no restart: their next call starts the new daemon, and the page keeps its address and token. On Windows the sessions that started before the upgrade keep running `beacon.old.exe` until they end; the next upgrade deletes it.

Without `beacon upgrade` (a build that has none), the manual steps in [install.md](install.md) do the same; copy `state.db` with `state.db-wal` and `state.db-shm` aside yourself first, after `beacon daemon --stop`.

**Going back to the build you had.** The old program goes back first, so that a session's next call starts the old build's daemon, not the new one, and nothing of the new build opens the restored file and moves it forward again; then the daemon is stopped, then the state file:

1. Put the old program back, under the name `upgrade` printed ("moved the old program aside to ..."). On Windows, rename `~/.cargo/bin/beacon.exe` (the new build) to the next free `beacon.old<n>.exe` name (for example `beacon.old2.exe`; allowed while sessions run it, and the next upgrade deletes it once nothing runs it), then `beacon.old.exe` to `beacon.exe`. On Linux, `mv -f ~/.cargo/bin/beacon.old ~/.cargo/bin/beacon`.
2. `beacon daemon --stop` (this is now the old build stopping whatever daemon runs).
3. Only if the upgrade copied `state.db` (it said "copied state.db to ..."): delete `~/.beacon/state.db`, `state.db-wal` and `state.db-shm`, and copy `state.db` from that `state-<version>-backup-<date>` folder in their place.
4. `beacon doctor` (and `beacon --version` to see which build runs). The index of a format the old build does not read rebuilds itself on the next call.

The stop hook's entries (decision 0084: `Stop`, `SubagentStop`, and the `PreToolUse` entry with the matcher `SubagentHandback`) need nothing when going back: they run `beacon hook post-tool`, which a build from before them accepts and, for those events, answers with nothing and exit 0. The older build's `doctor` does not know them, and its `init --uninstall` leaves them; to remove them, delete those three entries running `beacon hook post-tool` from `~/.claude/settings.json` by hand (keep the `PostToolUse` one), or run `beacon init --uninstall` with the newer build first, which removes all of Beacon's entries. An entry that runs `beacon hook stop` (written only by builds of the stop hook's first version, before audit 53) must go before going back: an older build rejects `stop` with exit 2, which Claude Code takes as a reason to keep the agent working.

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

## From 0.2.2 to 0.2.5

0.2.3 and 0.2.4 were skipped. **Nothing to migrate:** no state file step and no index rebuild (the format stays 17), so going back to 0.2.2 needs only the old program (above). 0.2.2 has no `upgrade`; the new build has, so this upgrade already runs as `target/release/beacon upgrade` ("The steps, every time").

**Installing** ([decision 0053](decisions/0053-upgrade-command.md)): `beacon upgrade` does the update steps, and a build under `target/` refuses to use `~/.beacon` (every command but `upgrade`, `--version` and `help`; its hooks stay silent): give manual runs of a development build an absolute scratch `BEACON_HOME`. A client replaces your daemon only from the program the daemon runs, so a stray build no longer takes it over.

**What agents get.**
- `read` remembers what it sent per agent, not per session: a subagent no longer gets "already served" for lines only its parent read ([decision 0020](decisions/0020-session-dedup.md)).
- In a repo with no modules, Beacon offers no `pack`; with no schema source, no `schema` (`beacon doctor` names what is offered; a profile or schema added mid-session shows in the next session) ([decision 0010](decisions/0010-mcp-by-hand-and-state-file.md)).
- `locate` with no hit in code answers from tests, then docs, under a line saying so; `Type.method`, `Type::method`, `obj->m` and `App\Svc` find the member (also in `impact`); a comment block right above a function counts for it; Rust test code ranks after the code it tests; a docs answer gives one line per part of a document ([decisions 0008](decisions/0008-locate-ranking-and-pointers.md), [0011](decisions/0011-docs-layer.md), [0029](decisions/0029-multi-word-ranking.md)).
- A file whose syntax tree is deeper than 2,000 levels keeps its text search but no symbols, and `impact --changed` answers it as a file ([decision 0041](decisions/0041-imports-and-uses-for-more-languages.md)).

**The daemon.** A request that takes 250 ms or more writes its timing line to `~/.beacon/daemon.log` without `BEACON_TRACE`; the walk for untracked files due after a pause, and the hourly prune, run after the answer; the databases sync less often (a power cut can lose the last rows of `state.db`, a crash cannot) ([decisions 0024](decisions/0024-speed-of-the-hot-paths.md), [0047](decisions/0047-untracked-walk-after-writes.md), [0005](decisions/0005-index-store.md)).

**The page** ([decision 0052](decisions/0052-new-page.md)): Activity, Repos, Graph (unchanged, 2D and 3D), Savings (tokens agents did not have to read; also `beacon stats savings`), Settings. Overview's figures are in Repos, Token use and Benchmark at the bottom of Savings; old bookmarks (`#overview`, `#tokens`, `#benchmark`) open the right view.

**Later 0.2.5 builds** (tell them apart by the commit `beacon --version` prints). Nothing to do on upgrade.

- **The look** ([decision 0054](decisions/0054-taskapp-look.md)): the page looks like Taskapp (its colours, IBM Plex fonts served with the page, a top bar with the five tabs in place of the left rail and the status bar, a row of figures on Activity and Repos, the Repos view as a table). Nothing to migrate: the address, its token and every bookmark keep working, and the views show the same things. The build, pid, uptime and home are in Settings and in the top bar's tooltips; Ctrl K opens the Graph tab's search.
- **Fix now:** each line of the Repos view's Needs attention has the button that fixes it (Index now, Forget it, Keep it out, Remove from Beacon, Open profile) with the command under it, and **Fix all** runs them in turn ([decision 0052](decisions/0052-new-page.md), 2026-11-24). An untracked folder your profile's `never_index` covers with a `<folder>/**` pattern is no longer counted or reported as left out for size ([decision 0023](decisions/0023-large-untracked-folders.md), 2026-11-24): a folder you excluded that way before drops out of Needs attention, `beacon status` and `beacon repo worktrees` at the next walk of its worktree (`beacon repo sync <folder>` does it now). `beacon stats overview` prints a `fix:` line under each item it can fix.

## From 0.2.5 to 0.2.6

**The state file moves to version 9, one way** ([decision 0064](decisions/0064-failure-kinds-and-daily-report.md)). The first `beacon` process of the new build to open `~/.beacon/state.db` (usually a hook, or the daemon) adds one column to the ledger (why a failed call failed) and one index on the hooks' log. It takes well under a second (about 120 ms on 111,000 hook rows), runs once and keeps every row. `beacon upgrade` copies `state.db` aside first. Calls that failed before the step have no kind and show as `unknown` in `beacon ledger`; so do calls written by the old daemon if it runs on after the step, until it is replaced. After the step, a build from before this one refuses the file ("newer than this build knows"), so its notes, ledger and hook log stop working; its hooks stay silent and never fail a session. To go back, follow "Going back to the build you had" above: the old program first, then stop the daemon, then the copy `beacon upgrade` made in place of `state.db`, without `state.db-wal` and `state.db-shm`.

**Every index rebuilds once** (index format 17 to 18, [decision 0067](decisions/0067-index-format-per-language.md)). On a 10,000-file test corpus the rebuild took 2.4 to 2.8 seconds in a release build; a large real repo takes 15 to 25 seconds. `beacon upgrade` starts it in the background for the listed repos (or run `beacon repo sync <folder>`). The index now records a format number per language: from this version on, a fix to one language's extractor raises only that language's number, and after such an upgrade only that language's files are indexed again, by the daemon's first refresh (`daemon.log` says which language and how many files; `beacon upgrade` names it, for example "the index format of Rust moves from 3 to 4"). This version also raises Rust's, Python's and PHP's numbers for the changes below; the one rebuild covers them.

**What `impact` and the graph see** (nothing to do):
- Rust's `Type::item` is a use of the type's item ([decision 0063](decisions/0063-rust-type-method-in-the-graph.md)); in Rust, Python and PHP a method's calls through `self`, `Self::`, `cls`, `super()`, `$this`, `self::`, `static::` and `parent::` are uses of the method called ([decision 0069](decisions/0069-self-uses-in-rust-python-php.md)), and those calls reach a method the class inherits from a base class, a trait or a used trait ([decision 0070](decisions/0070-inherited-methods.md)). So `impact Class.method`, `impact --changed` (text and `--json`, whose shape is unchanged) and the page's Graph list more users of a method.

**What agents get.**
- **The read gate's deny** names the one or two symbols the agent most likely wants with the exact ranged read for each, from its last `locate` ([decision 0068](decisions/0068-read-gate-ranges-and-repeats.md)); a large code file Beacon has not indexed yet is still checked for repeat reads.
- **`locate`** ranks a file holding every word of the query a little higher ([decision 0061](decisions/0061-file-coverage-ranking.md)).
- **Faster under load:** answers run on read-only connections beside each other and beside indexing, so parallel agents and a repo being indexed no longer wait on one another ([decisions 0060](decisions/0060-refresh-off-the-lock.md), [0062](decisions/0062-answers-on-read-connections.md)); `locate` after an edit and a repeated `impact --changed` are faster ([decisions 0024](decisions/0024-speed-of-the-hot-paths.md), [0055](decisions/0055-impact-changed-cache.md), [0058](decisions/0058-change-counters-per-worktree.md)).

**A notice of a newer release** ([decision 0057](decisions/0057-update-notice.md)). The daemon asks GitHub once a day for Beacon's latest release (an anonymous request through `curl`, kept in `~/.beacon/update.json`); when one is newer than the running build, the page's top bar shows a banner and `beacon doctor` a line. `BEACON_UPDATE_URL=off` in the daemon's environment turns it off.

**The daemon's daily work** ([decision 0064](decisions/0064-failure-kinds-and-daily-report.md)). Ten minutes after it starts, then daily: the day's misses report goes to `~/.beacon/reports/` (the newest 30 kept), and hook-log rows older than 90 days are deleted (the ledger is kept). `state.db` stops growing; it does not shrink. `beacon ledger` counts failures by kind (`--json` adds `failures` per session); `beacon misses` counts a repeat whole read only when the earlier one returned the file, and `misses --ranking` says why the file touched next was not first ([decision 0056](decisions/0056-ranking-diagnostics.md)).

**The page** answers its views from what it counted while nothing changed, and reads the ledger on the side ([decision 0065](decisions/0065-page-speed.md)): Repos and Activity open in tens of milliseconds instead of seconds. Address, token and bookmarks are unchanged.

## From 0.2.6 to 0.2.7

Nothing to migrate: the state file and the index format are unchanged, so no index rebuilds and `beacon upgrade` copies nothing aside. The address of the page, its token and bookmarks are unchanged.

**What agents get.**
- **`locate` ranks better**, measured on 14 days of real `locate` calls (MRR 0.552 to 0.571, the file touched next first in 777 calls instead of 734, every repo up): an import or re-export line no longer outranks the definitions it names ([decision 0072](decisions/0072-import-lines-cover-no-names.md)); in docs answers, the sections of a file the query names come first ([decision 0073](decisions/0073-docs-named-file-first.md)); each pointer's body is cut to 160 characters, a docs section keeping its own heading, so more pointers fit the budget ([decision 0074](decisions/0074-pointer-body-cap.md)).
- **The read gate covers Markdown** ([decision 0048](decisions/0048-read-gate.md), 2026-12-04): the first whole read of an indexed Markdown file over 16 KB is held back with the file's section outline (headings and line ranges) and the way to read a section, and a repeat read of lines the agent already has is held back once; the same read tried again goes ahead. An agent told to read a large `CLAUDE.md` or spec whole loses one turn the first time. `beacon repo read-gate off <folder>` or `[hooks] read_gate = false` turns it off, as for code.
- **`read` takes a symbol name** ([decision 0076](decisions/0076-read-by-symbol-name.md)): `read Cart.total`, `read util::parse_it` or `read emptyCart` reads the definition when the name is defined in one place, and lists the places when there are several. A real file or folder of that name still wins; a target holding `\` is always a path. `read <absolute path>/x.md#<heading>` now works when the heading holds `/` or `\`.

**What you see.**
- **`beacon ledger` and the page's Activity tab count agents' calls only** ([decision 0030](decisions/0030-stats-read-state-on-the-side.md), 2026-12-03). Calls of `beacon` commands from a shell or a program (such as Dashboard's `--json` callers) are shown apart, with their failed calls, instead of in the totals; the ledger's first line now reads `N calls, M tokens served to agents in the last D days`, and with only such calls in the window `no agent calls recorded` follows it. A program that reads that line sees the new wording. (The 0.2.0 section's "still count in the totals" no longer holds.)
- No Beacon tool lists every occurrence of a text: measured and not built ([decision 0075](decisions/0075-no-occurrences-tool.md)).
- **Session logs of every Claude Code config folder** ([decision 0077](decisions/0077-logs-folders-from-the-hooks.md); in the 0.2.7 build of 2026-12-04 evening, same version number): `beacon misses`, `misses --ranking` and the daily misses report read `~/.claude/projects` and, now, the logs folder of every other config folder (`CLAUDE_CONFIG_DIR`) a session has started, cleared or compacted in since the upgrade. The session-start hook keeps those folders in `~/.beacon/logs-roots.txt` (one path per line; it may be deleted, and is learned again; a file over 64 KiB or one that cannot be read is left alone); nothing to re-install. Until a session of another config folder has started with this build, `beacon misses --logs <folder>` reads it. The reports' header names each folder with its count (`2 under C:/…/.claude/projects, 1 under C:/…/.claude-two/projects`). The daemon reads a new folder from its next daily pass.

## From 0.2.7 to 0.2.8

The state file is unchanged, so `beacon upgrade` copies nothing aside; only TypeScript, TSX and JavaScript files are indexed again (below). The address of the page, its token and bookmarks are unchanged.

**TypeScript, TSX and JavaScript files are indexed again** (their index format moves from 1 to 2, [decision 0078](decisions/0078-typescript-inherited-methods.md)). `beacon upgrade` says `the index format of TypeScript moves from 1 to 2; the index format of TSX moves from 1 to 2; the index format of JavaScript moves from 1 to 2` and starts re-indexing the listed repos in the background; the daemon's first refresh clears those files' indexed contents in batches and indexes them again (`daemon.log` names the languages and how many files). Other languages' files are not touched; until a repo's turn comes, its first call re-indexes it. Why: the extractor now stores what a class `extends` and the calls through `this` of methods the class inherits.

**What `impact` and the graph see** (nothing to do): in TypeScript and JavaScript, a call through `this` or the class's name of a method a class inherits from a base class in the repo, and `super.m()` past a base that does not declare `m`, are uses of the base's method ([decision 0078](decisions/0078-typescript-inherited-methods.md)), as they are in Rust, Python and PHP since 0.2.6. So `impact Base.method`, `impact --changed` (text and `--json`, whose shape is unchanged) and the page's Graph list the subclasses' methods calling it; the first line of a TypeScript answer for a method now ends `… this, super and the class's name, its subclasses' included`.

**What agents get.**
- **The read gate sees more shell reads** ([decision 0048](decisions/0048-read-gate.md), 2026-12-05). A Bash line that sets variables before reading one file (`W=<worktree>; sed -n 20,40p $W/src/a.ts`, `export R=…; cd $R && cat a.ts`) is read as that file, and a last `| head -N` makes it a read of those lines; such reads get the repeat check and the read note. A whole `cat` of one file after `cd` or such assignments, and PowerShell's `Get-Content` of one file after `Set-Location`, are now held back the first time like a whole Read. Lines whose file Beacon cannot be sure of (a variable never set on the line, `$(…)`, bash's own variables such as `IFS` or `CDPATH`) are left alone.
- **The hold-back says how to get ready for an Edit.** Claude Code's Edit needs the file read with its own Read tool, and a ranged Read is enough; Beacon's `read` does not count. The deny of a whole read now says so in one line, the last one dropped when the deny is cut to its 1,500 bytes.
- **`impact` names the test module to run** ([decision 0071](decisions/0071-one-test-crate.md), 2026-12-05). In a Rust repo whose integration tests are one binary (`tests/<name>/main.rs` with `mod` children), the run line names the modules affected, `cargo test --test it -- locate:: docs::`, instead of the whole binary; when a module's path is not certain (a `#[path]` module, a file nothing declares, a root or parent module with tests of its own), it runs the whole binary as before. `impact --changed --json` keeps its shape.

**What you see.**
- **The Repos view's "last call"** (the page, `beacon repo list` and `beacon repo worktrees`) is the latest agent call; calls of `beacon` commands from a shell or a program no longer move it ([decision 0030](decisions/0030-stats-read-state-on-the-side.md), 2026-12-05).
- **`beacon misses`' table 2** (whole reads of large indexed files) also counts a whole `cat` after `cd` or variable assignments, and table 6 counts the reads through variables and `| head` as reads of one file, so their figures from this version on are higher than earlier ones for the same work.
- The occurrences tool was measured again on every logs folder ([decision 0075](decisions/0075-no-occurrences-tool.md), 2026-12-05); it is to be built in a later version.

## From 0.2.8 to 0.3.0

Released 2026-12-08. Nothing to migrate: the state file and the index format are unchanged, so no index rebuilds and `beacon upgrade` copies nothing aside. The address of the page, its token and bookmarks are unchanged.

**What agents get.**
- **A seventh tool, `occurrences`** ([decision 0079](decisions/0079-occurrences-tool.md)), offered in every repo: every line of the caller's worktree holding a text (`regex: true` for a regex), each file's path once with its count, the line's indentation trimmed and at most 160 characters of it around the match; `mode` `files` or `count` for less, `path` and `glob` to narrow it, `case: "insensitive"`, `context` 1 to 3, `budget` 2,000 tokens by default or `all`. It reads the files the index skips (`.json`, `.txt`, files with no extension…) and counts, without listing, matches in files the profile's `exclude.search` matches; it never reads files `never_index` matches, nor counts them. Binary files and files over 4 MB are skipped, and named on a last line when nothing was found or the call's `path` or `glob` names one. The same answer to the same call again is one line for that agent (`again: true` for the whole answer).
- **The routing rule says to use it** to list every occurrence of a text, where it used to say grep only for that; the rule was reworded and the other tools' descriptions shortened so that all seven fit the 700 tokens every session pays up front. The pre-tool hook's note beside a grep for a name Beacon knows now ends `…, and its occurrences tool lists every line using it.`
- Both come from the program: a session started after the upgrade has the tool and the new rule; a session running across it keeps the six tools it was given until it restarts (its next call still reaches the new daemon).

**What you see.**
- **`beacon occurrences <text>`** with the same options as flags (`--regex`, `--path` relative to the repo's root or absolute, `--glob`, `--case`, `--mode`, `--context`, `--budget N|all`) and `--json` (every file and line, no budget; shape in [architecture.md](architecture.md#json-for-dashboard)).
- **The CLAUDE.md section `init` offers changed one line**: "Grep only to list every occurrence of a literal string (for example before a rename), and only after `locate`" is now "To list every occurrence of a text (for example before a rename), use `occurrences`, not grep." `beacon doctor` says `Beacon's section in <file> is older than this build's text: run beacon init to update it` for a section `init` wrote; `beacon init` shows the change and asks before writing it. A hand-written copy of the old text is still recognised as Beacon's.
- **`beacon ledger`, the Activity tab and `beacon misses`** count `occurrences` like the other tools; `misses` still counts the searches agents make with grep beside it.
- **The daemon may hold up to 256 MB more**, the text `occurrences` read (8.8 MB for 12,000 files), only after it is called.
- **The Graph tab has a board** ([decision 0080](decisions/0080-the-card-map.md)): the `Board · 3D map · Graph` switch in its top row opens the card map, the repo's modules (or folders) as cards in three columns, Used by · Inside · Uses; a double click goes into a module, a folder, a file, then the symbol level. The tab still opens on the 3D map. A card shows a line of description from the index, its counts, its most used symbols and a green tag for what changed against `HEAD`; a choice dims what has no line to it, the search box marks the cards holding its hits, ⧉ copies a target for the agent, and Open in editor opens a file or symbol in VS Code (Settings chooses the link scheme: Cursor's, Zed's, IntelliJ IDEA's or none; on this machine only). From another computer the cards show no text from the source.
- **The board's cards say more:** a file's description is its leading comment (a licence or tool's block passed over) and a module's or folder's its README's first paragraph; `✓ N tests` (or an amber `no tests`) counts the tests `impact` names for a file and `tests M/N` a folder's files with a test; `◆` counts the decisions and dead ends noted about the card (their first lines on hover, on this machine only); the Uses side lists the outside packages the repo's `Cargo.toml` and `package.json` files declare (and Python's third-party imports), and the repo level its 12 most imported. Zoomed out below 60%, the cards show only a larger title, their badges and tags, so the repo level of many modules reads when fitted. A module's or folder's card names its two largest files without repeating its count of files. The first board after a change works out every file's tests once: about 75 ms more on a 20,000-file repo, 10 ms on 3,000.
- **The board shows what sessions did** ([decision 0081](decisions/0081-recent-work.md)), on this machine only: a heat bar on each card's left edge (the reads and edits the hooks logged under it in 14 days), a red `⚑ agents miss this` on files agents kept reaching after a `locate` answer that did not rank them first (from the newest misses report; a report written before this build marks nothing until the next day's), and a `Recent work` button listing the sessions of the last 7 days that edited the repo, with their handoff notes; choosing one tags its files `Edited`. The daily misses report's JSON gains `missed_files` in each repo's entry. Nothing to migrate: the rows were already logged.
- **`beacon graph board [--module M] [--folder P [--direct]] [--file F] [--json]`** prints a level of the board; the `--json` answers of `beacon graph file` and `beacon graph symbol` gain `worktree`.
- Nothing to re-install: the hooks' matcher already covers every `mcp__beacon__` tool, so `occurrences` calls are paired with their caller's worktree and agent like the others, and the MCP server entry is unchanged. Run `beacon init` only for the CLAUDE.md section above.

## From 0.3.0 to 0.3.1

Released 2026-12-08. Nothing to migrate: the state file and the index format are unchanged, so no index rebuilds and `beacon upgrade` copies nothing aside; the hooks, the MCP entry and the CLAUDE.md section are unchanged.

**What you see.**
- **The board's lines can be followed** ([decision 0080](decisions/0080-the-card-map.md#lines-2026-12-08)). Each line ends at its own small hollow dot on the side of its card or pill, the dots of one side spread around its middle in the order their lines head, instead of every line leaving from the middle of the side; and each line turns on its own track in the gap between two columns, instead of all of them turning at the same x halfway. No line runs under a card any more: one that crosses a column of cards passes between two of them, or above or below the column. The gaps between the columns widen to fit the tracks of the lines shown by default, 8 px apart (at least 6 px past 160 px): the lines between a pill and a card, and every line while `Lines` is on, which lays the level out again and moves the cards. A hovered or chosen card's lines fit into the gaps as they are, so nothing moves on a hover or a choice. A busy level is a little wider and fits a little smaller: the repo level of a 40-module repo at about 0.48 instead of 0.50 in a 1600×1000 window. A line going round under the board (a cycle) runs at its own depth.
- **Lines are coloured by kind**, and the bar's legend says what each colour means: grey an import, amber a line from a test file or a group of tests only, teal a line to an outside package, purple a use at the file level; the lines of the card under the pointer or chosen are blue and drawn over the others, with their dots. Line widths still count the imports.
- A chosen card's line counts sit clear of the dots; two counts at one card (a pair of cards of one column importing each other) sit side by side.
- `beacon graph board --json`: each card and pill gains `tests_only`.

## From 0.3.1 to 0.3.2

Released 2026-12-09. Nothing to migrate: the state file is unchanged, so `beacon upgrade` copies nothing aside; the hooks, the MCP entry and the CLAUDE.md section are unchanged.

**TypeScript, TSX and JavaScript files are indexed again**, once, on each repo's first refresh with the new build (`beacon upgrade` starts it in the background): their extractor's format goes from 2 to 3 ([decision 0082](decisions/0082-typescript-uses-by-scope-and-instance.md)), so the uses it stores change. Other languages' files are not read again.

**What agents and you see in `impact <symbol>`.**
- **A method's calls through an instance are found** in the files that use its class: `impact AuthStore.sessionForToken` now names the function calling `store.sessionForToken(…)` in a file holding `store: AuthStore`, an `import type` included, where it said "nothing uses it". The first line of a TypeScript method's answer ends its clause `…, its subclasses' included, and as a member of any other value (x.m) in the files that use its class`, and TypeScript's `not seen:` line now reads `uses through an object other than a namespace import (a method's through an instance are looked for only in the files that use its class), aliases not in a tsconfig or jsconfig, external packages`.
- **A local name hides an import only where it is declared**: a parameter `query` of one arrow function no longer hides the imported `query` in the rest of the function holding it, so that function is a user again.
- **Names destructured from a module count**: `const { a } = ns`, `ns` an `import * as ns` or a whole `await import(…)`, makes the code calling `a()` its user; and a name a destructured dynamic import binds is a use even when nothing calls it, as the language server counts it.
- On a large repo, the files using `query` went from 628 to 633 and `withRollbackTransaction` from 541 to 542; impact, locate and index times are unchanged within the noise (figures in the decision).

## From 0.3.2 to 0.3.3

Released 2026-12-09. The state file and the index format are unchanged, so nothing is re-indexed and `beacon upgrade` copies nothing aside. **New hook entries:** `beacon upgrade` from a build before 0.3.3 adds three entries to Claude Code's settings, when they hold any of Beacon's hooks: `Stop`, `SubagentStop`, and a `PreToolUse` entry with the matcher `SubagentHandback`. Each runs `beacon hook post-tool` with a 5-second timeout. It adds no other hook, so one you removed stays removed, and it changes none that is there; `beacon init` adds them too, and `beacon doctor` checks them.

**A note before the agent stops** ([decision 0084](decisions/0084-a-note-before-the-agent-stops.md)). Before an agent finishes, or before a subagent hands its report back, Beacon may keep it working once per session and agent, with a note of at most 600 bytes. The note names the changed functions whose signature changed and the files using them that nobody in the session edited, plus the tests of what it changed (a change inside a body names only its tests), and asks the agent to check them or run the tests. It says nothing when no such users are left and a test command ran since the last edit, when the agent edited nothing, in a paused or ignored repo, or when no daemon is running. It never repeats, even after a daemon restart. Shell commands Beacon recognises as test runs (by the leading command of each stage, so a commit message naming a test runner does not count) are now logged as `test` rows. `impact --changed --json` gives each symbol its own `tests`.

**Safer answers** ([decision 0083](decisions/0083-safer-answers.md)).
- `impact <symbol>` no longer says a bare "nothing uses it". When the symbol graph resolves no users, it searches the worktree's files for the name as a whole word, outside its definition, and names the files with a count each: "no resolved uses; the name appears outside its definition in N files (by text, not resolved): a.ts (2), …". The list appears once per answer, takes at most a quarter of the budget and never takes room from the resolved users of other definitions. When files the profile excludes, files over 4 MB or unreadable files were not searched, it says how many. Answers that have users are unchanged, and so is `impact --changed`. The first such call after the daemon starts reads the repo's text into the cache `occurrences` uses (kept for the daemon's life, up to 256 MB): about 0.2-0.3 s on a 14,000-file repo, then about 15 ms per call.
- `locate` of a name defined under exactly that name in two or more files starts with one line naming those files, e.g. "`save` is defined in 4 files: … (pick by path)".
- An edit, write or shell call recorded by the post-tool hook in a worktree makes that worktree's next `locate`, `read` or `impact` refresh first, instead of answering from a view up to 2 seconds old. The hook runs asynchronously, so a call made immediately after an edit can still come before its record. `NotebookEdit` and `MultiEdit` are not in the hook matcher, so they don't trigger it.

**Going back to 0.3.2 or older** needs nothing for the new entries: they run `hook post-tool`, which older builds ignore for these events.

## After 0.3.3 (no version yet)

**A command that ends with an error is seen** ([decision 0085](decisions/0085-failed-commands.md)). Claude Code runs `PostToolUse` only after a call that succeeded, so a failing test run was not recorded. **New hook entry, by `beacon init` only:** `PostToolUseFailure` (matcher `Bash|PowerShell`, `beacon hook post-tool`, in the background). It needs Claude Code 2.1.101 or newer: before it, a hook event Claude Code did not know made it ignore the whole `settings.json`, so update such a version first. `beacon upgrade` does not write it: when Beacon's other hooks are there without it, it prints one line saying so, and `beacon doctor` says the same in a `note:`. Going back needs nothing: an older build records such a command as it records one that succeeded, an interrupted one included. Its `init --uninstall` leaves the entry; remove it from `~/.claude/settings.json` by hand, or uninstall with the newer build first.

**A test run behind `beacon run -- …` counts** for the stop note (decision 0084), so it no longer says Beacon saw no test command after one. `dotnet test` is the exception: it is a `shell` row, as before, so the tests of other languages are still named after it.

**`beacon run` finds more failure lines** ([decision 0012](decisions/0012-run-output-trimming.md), 2027-01-02): a line that starts with `Failed ` and one with `error <code>:` (`error CS1061:`, `error TS2322:`) now open a block, and the latter printed again opens no second one, in the text answer and in `--json`'s blocks. Nothing needs doing on upgrade.

**`beacon run --from-log <file> --exit <code>`** (2027-01-02) gives the same answer for an output already saved, such as a job queue's log: nothing is started or written. Nothing needs doing on upgrade.

## Between builds before 0.2.0

Every build before 2026-11-21 calls itself 0.1.0, and they differ a lot. Two things an upgrade across them can bring, both automatic:

- **An index rebuild.** When the index format changed, every repo's index rebuilds itself on its first call with the new build (a large repo takes 15 to 25 seconds once; `beacon repo sync <folder>` does it right away).
- **A state file step.** As above: one way, a copy of `state.db` is the way back.

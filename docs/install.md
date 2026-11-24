# Setting Beacon up for a repository

How to go from nothing to a repo whose Claude Code sessions use Beacon, how to check it, and how to remove it. What `init` writes, exactly, is in [architecture.md](architecture.md#init-and-doctor).

## 1. Build and install

Beacon is one program, `beacon` (`beacon.exe` on Windows), built from this repository with Cargo. It is the command line tool, the daemon and the MCP server at once. Install it into Cargo's bin folder (`~/.cargo/bin`, which `rustup` puts on the `PATH`): `beacon init` writes the absolute path of the program it runs from into Claude Code's settings, so the program must stay where it is, and a copy outside the build folder lets you rebuild while Claude Code sessions are using the installed one.

### What you need

- **Rust 1.90 or newer** (the locked dependencies require it; rustup's current stable is enough), through [rustup](https://rustup.rs). Beacon is checked with Rust 1.99 on Windows and 1.100 on Linux; nothing older is tested.
- **A C compiler.** SQLite (bundled) and the tree-sitter grammars are compiled from C during the build. Nothing else needs to be installed: no SQLite, no git library, no Node.js (Node and Edge are only for the page checks in `tests/page/`, see [development.md](development.md)).
- **git**, to get the source. Beacon reads repositories through a Rust library; only `beacon bench` runs `git`.

### Windows

1. Install the C compiler: the **Visual Studio Build Tools** with the workload **Desktop development with C++** (the MSVC compiler and the Windows SDK). A full Visual Studio with that workload works too.
2. Install Rust: download and run `rustup-init.exe` from https://rustup.rs and accept the default toolchain (`stable-x86_64-pc-windows-msvc`). Open a new terminal so `cargo` is on the `PATH`.
3. Build and install, in PowerShell:

   ```powershell
   git clone <the Beacon repository> beacon
   cd beacon
   cargo install --locked --path .
   beacon --help      # the program is on the PATH; beacon doctor comes after init (section 4)
   ```

   `--locked` builds the dependency versions in `Cargo.lock`, the ones the checks ran with (without it Cargo picks newer ones). The program is now `%USERPROFILE%\.cargo\bin\beacon.exe`.

**Updating on Windows.** Build, then let the new build install itself ([decision 0053](decisions/0053-upgrade-command.md)):

```powershell
cd beacon; git pull
cargo build --release
target\release\beacon.exe upgrade --dry-run    # optional: prints the steps, changes nothing
target\release\beacon.exe upgrade
```

`beacon upgrade` replaces the program Claude Code's settings run (else `~/.cargo/bin/beacon.exe`; `--to <path>` names another, `--claude-dir` as for `init`), one step per line: it copies `state.db` to `~/.beacon/state-<version>-backup-<date>/` first when the new build moves it to a new version (one way: older builds then refuse it), stops the daemon, deletes the `beacon.old*.exe` files no process still runs, renames the installed `beacon.exe` to the first free `beacon.old.exe`, `beacon.old2.exe`, ... (a running program cannot be replaced, and every open Claude Code session runs `beacon serve --mcp` from it, but it can be renamed), copies itself in, runs the installed program once (the antivirus scans a new program at its first start, [decision 0049](decisions/0049-hook-start-up.md)), starts the daemon with its page at its old address when `beacon ui` was ever run, prints `beacon doctor`'s lines, starts re-indexing every listed repo in the background when the index format changed, and prints the versions installed before and now. If the installed program does not run (an antivirus quarantine, for example), it puts the old one back, starts it, and fails saying so. Before any step it refuses: a `BEACON_HOME` that names another folder than `~/.beacon` (run it without one; the installed program serves your own home), a `--to` that is a folder or not a file named `beacon.exe`, settings it cannot read or that run Beacon by a command that is not an absolute path (name the program with `--to`), installing over itself, and a `state.db` newer than the build (go back to the newer build, or restore a backup first).

Before and after an update, [upgrading.md](upgrading.md) says what to check and what changes for your version. Clients compare the program file's stamp, so running sessions switch to the new daemon on their next call. An update may change the hooks Beacon installs; when doctor names them, run `beacon init` in a repo (since decision 0044, the `PreToolUse` matcher also covers Beacon's own tools).

By hand, the fallback (for example to install a build that has no `upgrade` command):

```powershell
beacon daemon --stop
$b = "$env:USERPROFILE\.cargo\bin"
Rename-Item "$b\beacon.exe" "beacon.old.exe"     # allowed while sessions still run it
Copy-Item target\release\beacon.exe "$b\beacon.exe"
beacon ui --no-open                              # starts the new daemon and its page
beacon doctor
```

Copy `state.db` aside first when the new build moves it to a new version ([upgrading.md](upgrading.md)), delete `beacon.old.exe` once the sessions that started before the update have ended (Windows refuses while one still runs it; if one already exists, delete it or pick another name), and run `beacon repo sync <folder>` per repo after an index format change, or let each index rebuild on its first call.

**The firewall.** The page that `beacon ui` serves also answers other computers on the local network, read-only. Windows Defender Firewall drops them until a rule allows the port; [ui.md](ui.md#on-the-lan) has the command to run as administrator. Nothing else needs a rule: the daemon's own connection is a local named pipe.

### Linux

1. Install the C compiler: on Debian or Ubuntu `sudo apt install build-essential`, on Fedora `sudo dnf install gcc`, on Arch `sudo pacman -S base-devel`.
2. Install Rust:

   ```sh
   curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
   . "$HOME/.cargo/env"
   ```

3. Build and install:

   ```sh
   git clone <the Beacon repository> beacon
   cd beacon
   cargo install --locked --path .
   beacon --help      # the program is on the PATH; beacon doctor comes after init (section 4)
   ```

   The program is now `~/.cargo/bin/beacon`.

**Updating on Linux.** `git pull`, `cargo build --release`, then `target/release/beacon upgrade` (`--dry-run` first to see the steps), as on Windows. The old program is kept as `~/.cargo/bin/beacon.old` (one, replaced at the next upgrade) so you can go back; open sessions keep running the old file until they end, and their next call uses the new daemon. By hand: `beacon daemon --stop`, `cargo install --locked --path .`, `beacon doctor`, with the same care for `state.db` and the index. See [upgrading.md](upgrading.md) for what changes with your version. The page: with no firewall in the way it answers other computers on the private network read-only (only private addresses and this machine's own links count as the LAN, so a machine with a public address does not serve it to the internet); with `ufw`, `sudo ufw allow <port>/tcp` opens the port `beacon ui` prints.

### Without installing

`cargo build --release` alone gives `target/release/beacon` (`beacon.exe` on Windows). A program under a `target/debug` or `target/release` folder refuses your own Beacon home ([decision 0053](decisions/0053-upgrade-command.md)): every command but `upgrade`, `--version` and `help` fails with one line saying so, and its hooks do nothing, unless `BEACON_HOME` names another folder (an absolute path). This keeps a development build from replacing your daemon or moving `state.db` to a version the installed build refuses. So run it with a scratch `BEACON_HOME` (section 2), or install it with `beacon upgrade`; registering it with `init` works only with `BEACON_HOME` set in Claude Code's environment too, and a later build in the checkout then replaces the program sessions are running (on Windows the build fails while one runs it).

## 2. Try it against a throwaway folder first

`--claude-dir <dir>` makes `init` and `doctor` treat `<dir>` as Claude Code's configuration folder, with both files inside it (`<dir>/settings.json` and `<dir>/.claude.json`). `BEACON_HOME` moves Beacon's own state. Together they let you see everything `init` does without touching your real settings:

```
cd path/to/your/repo
BEACON_HOME=/tmp/beacon-try beacon init --claude-dir /tmp/claude-try
BEACON_HOME=/tmp/beacon-try beacon doctor --claude-dir /tmp/claude-try
BEACON_HOME=/tmp/beacon-try beacon daemon --stop
```

(PowerShell: `$env:BEACON_HOME = "$env:TEMP\beacon-try"` first.) Look at the proposed profile in `/tmp/beacon-try/profiles/` and the two JSON files in `/tmp/claude-try/`.

## 3. Run `beacon init`

From inside the repo (any of its worktrees):

```
beacon init
```

It prints what it does, step by step:

1. **Profile.** If a profile already applies to the repo it says which and leaves it alone. Otherwise it proposes one from the tracked files (modules and the files that hold their public surface, schema file, test command, exclusions), prints it and writes it to `~/.beacon/profiles/<repo>.toml`. Review that file; [profile.md](profile.md) explains every key. It is never overwritten by a later `init`.
2. **Index.** It starts the daemon if needed and indexes the worktree.
3. **Agent integration.** It lists what it will add and where:
   - the MCP server `beacon` in `~/.claude.json`,
   - a `SessionStart` hook (hands a saved handoff to new, cleared and compacted sessions), a `PostToolUse` hook (logs which files a session read, in the background) and a `PreToolUse` hook (for `Bash`, `PowerShell`, `Grep`, `Read` and subagent launches: adds a short note when the agent greps for a name Beacon knows or reads a whole large file, and appends what Beacon knows about the files and symbols a subagent's prompt names to that prompt; for Beacon's own tools it tells the daemon which folder the call comes from, so a subagent or session working in another worktree is answered for that worktree (decision 0044); it gives up after 150 ms and does nothing when no daemon is running) in `~/.claude/settings.json`.

   Then it asks `Install into ~/.claude? [y/N]`. Answer `y` or `yes` (any case) to write them. Anything else, or running without a terminal, writes nothing; `beacon init --yes` installs without the question, `beacon init --no-install` skips this step and the next. The rule telling the agent when to use Beacon travels with the MCP server; nothing goes into your `CLAUDE.md` unless you agree to the next step.
4. **A section for your `CLAUDE.md`** (optional, decision [0042](decisions/0042-offer-the-claude-md-section.md)). The MCP server's rule alone did not make every session use Beacon; a section in your user-level `~/.claude/CLAUDE.md` (inside `--claude-dir` or `CLAUDE_CONFIG_DIR` when given), which Claude Code reads in every session of every project, did. `init` says it asks to edit your user-level Claude Code instructions and names the file, then says what changes (one section of N lines between the lines `<!-- beacon:start -->` and `<!-- beacon:end -->`, added at the end of the file after one blank line, with a line ending added to the file's last line first when it has none, or making up a new file; nothing else touched), what you gain (sessions and their subagents find and open code with Beacon's `locate` and `read` and read the parts of files they need instead of whole files; your `CLAUDE.md` carries more weight than Beacon's own instructions), prints the section's full text ([assets/claude-md-section.md](../assets/claude-md-section.md)) with its markers, and asks `May Beacon add this section to <file>? [y/N]`. Only `y` or `yes` (any case) writes it: the file is created if missing, otherwise the section is appended after one blank line; nothing else in the file changes, and its line endings and its encoding are kept (UTF-8, UTF-8 with a byte order mark, or UTF-16 with one). Enter, anything else, or running without a terminal writes nothing, and `--yes` does not answer this question: `beacon init --claude-md` writes the section without asking, `beacon init --no-claude-md` skips the question.
   - Once installed, a later `init` says `is current; unchanged`, or, after an update of Beacon changed the text, shows the lines that differ as what changes, says the gain (the section matches what this build's tools do) and asks `May Beacon update its section in <file>? [y/N]` (`--claude-md` updates without asking). Only what lies between the markers is replaced.
   - If the file already has the section's heading (`# Finding and opening code: use Beacon`, a `#` heading outside fenced code and HTML comments) but no markers, a copy you wrote by hand, `init` looks at the lines under it up to the next `#` heading. If they are only lines of Beacon's section, of this build's text or of one earlier text Beacon shipped or started from (spacing aside, blank lines included; lines of two texts mixed do not count), `init` lists each line it will remove (`- ` lines), says the marked section takes their place so later updates and uninstall can find it, prints it, and asks `May Beacon replace lines A-B of <file>, listed above, with this section? [y/N]`; with `--claude-md` it replaces them and says so. If anything else is there (your own rules, a `##` subsection, a line you edited), it removes nothing: it quotes the first such line, offers to add the marked section at the end instead, and asks `May Beacon add this section at the end of <file>, leaving lines A-B as they are? [y/N]`; you can delete the old copy by hand. A `##` heading or a closed `# ... #` heading with the same words is not taken as the copy.
   - A file Beacon cannot edit safely is left alone with a `note:` line, and `init` (or `init --uninstall`) carries on and exits as it would have: one that is not UTF-8 text or UTF-16 with a byte order mark (UTF-16 without one included), one with `<!-- beacon:start -->` but no `<!-- beacon:end -->` after it, and, when the section would be added at its end, one that ends inside a fenced code block or an HTML comment that is never closed. Markers inside fenced code (```` ``` ```` or `~~~`) are an example, not Beacon's block.
   - After a yes, the write is refused with a `PROBLEM` line (and `init` exits 1) when the file is read-only, when it has other hard links on Linux (a write through a new file would cut them off), or when it changed while the question waited; run `init` again. `init` makes no backup of `CLAUDE.md`.

If `CLAUDE_CONFIG_DIR` is set, both files are inside that folder instead.

The rest of this paragraph is about the two settings files (`~/.claude.json` and `~/.claude/settings.json`), not `CLAUDE.md` (see step 4). Before changing an existing settings file, `init` copies it to `<file>.beacon-backup` (once; a later run never overwrites that backup), keeping the file's permissions; for a file it creates, the backup is `{}`. Everything else in the files stays as it was. Each file is written to a temp file beside it and renamed over it, so a kill never leaves half a file; a file that is a symlink is written through to the file it points at, and the link stays. After you answer, `init` reads both files again; one that changed while the question waited is planned again from its new contents (it prints the new plan), and one that changes between that read and the write is not written (run `init` again). Running `init` again changes nothing unless Beacon's entries are missing or point at another binary; an install made before the `PreToolUse` hook existed gets it on the next run, and one whose `PreToolUse` hook differs from what `init` writes (an older matcher, `async`, installed twice) is rewritten; `beacon doctor` reports each of these. If `mcpServers.beacon` already holds another server (one that does not run `beacon serve --mcp`), `init` leaves it alone, prints a `PROBLEM` line saying Beacon's MCP server was not installed and why, still installs the hooks, and exits 1; rename or remove that entry and run `init` again. Quitting Claude Code first is still safest: it rewrites `~/.claude.json` while it runs.

## 4. Check with `beacon doctor`

```
beacon doctor
```

One line per check, `ok ...` or `PROBLEM ...: <how to fix>` (and `note: ...` lines that are not problems); it exits 1 if anything is wrong and never changes anything. For the optional `CLAUDE.md` section it says `ok  Beacon's section in <file> is current`, or a note that it is older than this build's text (run `beacon init` to update it), that only a hand-written copy without markers is there, or that there is none; none of these is a problem. It also names, in a `note:` line, the agent definitions (the repo's `.claude/agents/*.md` and your `~/.claude/agents/*.md`) whose `tools:` list leaves out Beacon's tools or whose `disallowedTools:` removes them: their subagents cannot call Beacon, so the pre-tool hook gives them no brief; to let them, add `mcp__beacon__locate, mcp__beacon__read, mcp__beacon__impact, mcp__beacon__pack` to their `tools:` (doctor does not edit them). Run it inside the repo to include the repo checks (index, profile, modules, schema file). Then start a new Claude Code session in the repo: `/mcp` should list `beacon`.

## 5. Choose which repos Beacon serves

`beacon init` lists the repo in `~/.beacon/repos.toml`. `beacon repo list` shows every repo Beacon knows; `beacon repo pause <repo>` stops Beacon in one repo without uninstalling anything (`beacon repo resume <repo>` brings it back); `beacon repo remove <repo>` drops its index data and keeps its notes. A pause or resume reaches Claude Code sessions started afterwards; a running session gets a one-line answer from every tool. By default a repo that is not listed is still tracked on first use; `beacon repo unlisted ignore` makes Beacon serve listed repos only. `beacon ui` opens a page that does all of this. Details: [ui.md](ui.md).

## 6. Remove it

```
beacon init --uninstall
```

It asks the same question (or use `--yes`) and removes exactly Beacon's MCP server and its three hooks, leaving every other entry. Then, if your `CLAUDE.md` holds Beacon's section, it prints the line numbers and each line it would remove (`- ` lines, from `<!-- beacon:start -->` to `<!-- beacon:end -->`, with the blank line before them when it goes too) and asks `Remove Beacon's section from <file>? [Y/n]` (Enter removes it; `--yes` removes it without asking; `--no-claude-md` leaves it). It removes only those lines (and the blank line `init` put before them when they end the file), never anything outside the markers; a copy without markers is yours and stays. It keeps the profile, the index and the notes; delete `~/.beacon` by hand to remove those. The `.beacon-backup` files hold your settings as they were before the first change (`{}` for a file `init` created); there is no backup of `CLAUDE.md`. Containers Beacon created (`mcpServers`, `hooks` and an event list) are removed when they are left empty; so after an install into a folder with no settings and an uninstall, both files hold `{}`.

To remove the program as well: close every Claude Code session first (on both systems; an open one starts the daemon again on its next call), run `beacon init --uninstall`, then `beacon daemon --stop`, then `cargo uninstall beacon` (on Windows also delete any `beacon.old*.exe` left in `%USERPROFILE%\.cargo\bin`). Then delete `~/.beacon` (the index, the notes, the ledger, the profiles, the logs and reports, any bench suite and the page's `ui.json`) and, if you no longer want them, `~/.claude.json.beacon-backup` and `~/.claude/settings.json.beacon-backup`. On Windows, remove the firewall rule if you added one: `Remove-NetFirewallRule -DisplayName "Beacon page"` (as administrator).

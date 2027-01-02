# Installing Beacon

How to go from a fresh clone of this repository to a repo whose Claude Code sessions use Beacon: what you need, building and installing the program, setting it up for a repo with `beacon init`, checking it, using it, adding more repos, updating and removing it. Each section can be followed by hand; the first one lets Claude Code do all of it for you. What `init` writes, exactly, is in [architecture.md](architecture.md#init-and-doctor).

## Install with Claude Code

Open Claude Code in your clone of this repository and paste:

```
Install Beacon from this checkout and set it up for my repo at <path to your repo>. Follow docs/install.md.
```

Claude follows these steps, in order. (Claude: installing Beacon and indexing the person's repo is the job here; the development rules in `CLAUDE.md` are for changing Beacon itself. Run every step yourself, write nothing into the person's repo, and report what each step printed.)

Two things about Claude Code's shell: a lone `cd` into a folder outside this checkout does not carry over to the next command, so every command that must run in the person's repo is one line starting with `cd "<path>" &&`; and a command stops after 2 minutes unless given a longer timeout, so give the build 10 minutes.

1. **Prerequisites** ([What you need](#1-what-you-need)).
   - Rust: `cargo --version` must say 1.90 or newer; if it is older, `rustup update stable`. If there is none, install it without questions: on Linux `curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y`; on Windows download `https://win.rustup.rs/x86_64` as `rustup-init.exe` into a temp folder and run `rustup-init.exe -y`. The shell's `PATH` predates a fresh install, so from then on call `~/.cargo/bin/cargo` and `~/.cargo/bin/beacon` by their full path.
   - git: `git --version`.
   - The C compiler. Linux: `cc --version`; if missing, ask the person to install it (`sudo`, see [Linux](#linux)). Windows: the Build Tools' C++ workload, which this prints the folder of (nothing when missing): `"/c/Program Files (x86)/Microsoft Visual Studio/Installer/vswhere.exe" -latest -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath`. If missing, the person installs it: the winget command in [Windows](#windows) needs administrator rights and a UAC prompt only they can answer. Without it the build stops on a missing `cl.exe` or `link.exe`.
2. **Build and install** ([Build and install](#2-build-and-install)): `cargo install --locked --path .` in this checkout (timeout 10 minutes), then `beacon --version`. Once that prints the version, `cargo clean` in this checkout: the build left several GB in `target/` that the installed program does not need.
3. **Look at what `init` will change** ([Set up a repo](#3-set-up-a-repo-with-beacon-init)): `cd "<path>" && beacon init`. Its standard input is no terminal in Claude Code's shell, so it asks nothing: it proposes the repo's profile, indexes the repo, prints what it would add to Claude Code's settings and the section it offers for the person's `CLAUDE.md`, and writes nothing into either (it says `nothing changed`). Show the person both plans in short: the MCP server and seven hook entries in their user-level Claude Code settings, and, separately, the optional `CLAUDE.md` section.
4. **Install, with the person's yes.** On a yes to the settings, `cd "<path>" && beacon init --yes`. On a yes to the `CLAUDE.md` section as well, `cd "<path>" && beacon init --claude-md` (or both at once: `cd "<path>" && beacon init --yes --claude-md`); without it, nothing is written there. Never answer for the person.
5. **Check** ([doctor](#5-check-with-beacon-doctor)): `cd "<path>" && beacon doctor`. Every line should be `ok` or `note:`; fix each `PROBLEM` line as it says, or report it.
6. **The page** ([The page](#6-the-page-beacon-ui)): `beacon ui --no-open`, and give the person the first link it prints.
7. **Hand over** ([Check it works](#7-check-it-works-in-claude-code)). Tell the person: Beacon's MCP server reaches Claude Code sessions started from now on, not this one. Quit this session, open Claude Code in their repo, and there run `beacon doctor` (from a terminal, or ask the new session to), type `/mcp` to see `beacon`, and ask something like "use Beacon's locate to find where invoices are created". If `/mcp` does not list `beacon` and doctor says the MCP server is missing, `beacon init --yes` in the repo puts it back (Claude Code rewrites `~/.claude.json` while it runs).

To set up another repo later, ask the same with the other path ([More repos](#8-more-repos)); to update, "Update Beacon from this checkout. Follow docs/upgrading.md" ([Updating](#9-updating)).

## 1. What you need

Beacon is one program, `beacon` (`beacon.exe` on Windows), built from this repository with Cargo. It is the command line tool, the daemon and the MCP server at once.

- **Rust 1.90 or newer** (the locked dependencies require it; rustup's current stable is enough), through [rustup](https://rustup.rs). Beacon is checked with Rust 1.99 on Windows and 1.100 on Linux; nothing older is tested. There is no `rust-toolchain` file: the build uses your default toolchain.
- **A C compiler.** SQLite (bundled) and the tree-sitter grammars are compiled from C during the build. Nothing else needs to be installed: no SQLite, no git library, no Node.js (Node and Edge are only for the page checks in `tests/page/`, see [development.md](development.md)).
- **git**, to get the source. Beacon reads repositories through a Rust library; only `beacon bench` runs `git`. The repos you set Beacon up for must be git repositories (`init` elsewhere stops with `not inside a git worktree`).
- **Claude Code** 2.1.101 or newer, the agent Beacon serves. Older versions ignore the whole `settings.json` when it holds a hook event they do not know (Claude Code's changelog for 2.1.101), so update such a version before `beacon init`.

### Windows

1. The C compiler: the **Visual Studio Build Tools** with the workload **Desktop development with C++** (the MSVC compiler and the Windows SDK). A full Visual Studio with that workload works too. To see whether it is there (it prints the installation's folder, or nothing):

   ```sh
   "/c/Program Files (x86)/Microsoft Visual Studio/Installer/vswhere.exe" -latest -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
   ```

   To install it, from https://visualstudio.microsoft.com/downloads/, or with winget in a terminal run as administrator (it shows a UAC prompt, which only you can answer):

   ```powershell
   winget install --id Microsoft.VisualStudio.2022.BuildTools --exact --override "--wait --passive --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended"
   ```

2. Rust: download and run `rustup-init.exe` from https://rustup.rs and accept the default toolchain (`stable-x86_64-pc-windows-msvc`); `rustup-init.exe -y` accepts it without questions. Or `winget install --id Rustlang.Rustup --exact` then `rustup default stable`. Open a new terminal so `cargo` is on the `PATH` (in a shell that was already open, call `~/.cargo/bin/cargo` by its full path). An older Rust: `rustup update stable`.

### Linux

1. The C compiler: on Debian or Ubuntu `sudo apt install build-essential`, on Fedora `sudo dnf install gcc`, on Arch `sudo pacman -S base-devel`.
2. Rust:

   ```sh
   curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
   . "$HOME/.cargo/env"
   ```

   `sh -s -- -y` in place of the last `sh` installs without questions. An older Rust: `rustup update stable`.

## 2. Build and install

In a clone of this repository:

```
git clone https://github.com/thxraph/beacon.git beacon
cd beacon
cargo install --locked --path .
beacon --version      # beacon 0.3.3 (<commit>)
cargo clean           # once beacon --version works: the build's target/ is no longer needed
```

`--locked` builds the dependency versions in `Cargo.lock`, the ones the checks ran with (without it Cargo picks newer ones). The build takes a few minutes the first time, and leaves several GB in the checkout's `target/`, which `cargo clean` removes. The program lands in Cargo's bin folder, which `rustup` puts on the `PATH`: `%USERPROFILE%\.cargo\bin\beacon.exe` on Windows, `~/.cargo/bin/beacon` on Linux.

Install it there rather than running it from `target/`: `beacon init` writes the absolute path of the program it runs from into Claude Code's settings, so the program must stay where it is, and a copy outside the build folder lets you rebuild while Claude Code sessions are using the installed one. A build under `target/` also refuses your own Beacon home ([Running a build without installing it](#running-a-build-without-installing-it)).

## 3. Set up a repo with `beacon init`

From inside the repo (any of its worktrees):

```
cd path/to/your/repo
beacon init
```

It prints what it does, step by step:

1. **Profile.** If a profile already applies to the repo it says which and leaves it alone. Otherwise it proposes one from the tracked files (modules and the files that hold their public surface, schema file, test command, exclusions), prints it and writes it to `~/.beacon/profiles/<repo>.toml`. Review that file; [profile.md](profile.md) explains every key. It is never overwritten by a later `init`.
2. **Index.** It starts the daemon if needed and indexes the worktree (see [The first index](#4-the-first-index)).
3. **Agent integration.** It lists what it will add and where:
   - the MCP server `beacon` in `~/.claude.json`,
   - a `SessionStart` hook (hands a saved handoff to new, cleared and compacted sessions), a `PostToolUse` hook (logs which files a session read, in the background), a `PostToolUseFailure` hook (for `Bash` and `PowerShell`: the same for a command that ended with an error, so a failing test run counts as run; decision 0085) and a `PreToolUse` hook (for `Bash`, `PowerShell`, `Grep`, `Read` and subagent launches: adds a short note when the agent greps for a name Beacon knows or reads a whole large file, and appends what Beacon knows about the files and symbols a subagent's prompt names to that prompt; for Beacon's own tools it tells the daemon which folder the call comes from, so a subagent or session working in another worktree is answered for that worktree (decision 0044); it gives up after 150 ms and does nothing when no daemon is running), and the stop hook, as a `Stop`, a `SubagentStop` and a second `PreToolUse` entry for `SubagentHandback` (before an agent finishes, or a subagent hands its report back, once per agent and session: when it changed code whose users in other files nobody in the session edited, or whose tests it may not have run, it is told which, and keeps working once; it runs `beacon hook post-tool`, which older builds ignore for these events, waits at most 3 s for the daemon, does nothing without one, and has a 5-second timeout) in `~/.claude/settings.json`.

   Then it asks `Install into ~/.claude? [y/N]`. Answer `y` or `yes` (any case) to write them. Anything else, or running without a terminal (as from Claude Code's shell), writes nothing and prints `nothing changed. To do it without the question, run: beacon init --yes`; `beacon init --yes` installs without the question, `beacon init --no-install` skips this step and the next. The rule telling the agent when to use Beacon travels with the MCP server; nothing goes into your `CLAUDE.md` unless you agree to the next step.
4. **A section for your `CLAUDE.md`** (optional, decision [0042](decisions/0042-offer-the-claude-md-section.md)). The MCP server's rule alone did not make every session use Beacon; a section in your user-level `~/.claude/CLAUDE.md` (inside `--claude-dir` or `CLAUDE_CONFIG_DIR` when given), which Claude Code reads in every session of every project, did. `init` prints the section's full text ([assets/claude-md-section.md](../assets/claude-md-section.md)), says what changes and what you gain, and asks `May Beacon add this section to <file>? [y/N]`. Only `y` or `yes` writes it; `--yes` does not answer this question: `beacon init --claude-md` writes the section without asking, `beacon init --no-claude-md` skips the question ([Details](#details)).

### Details

**The `CLAUDE.md` section** (step 4). `init` says it asks to edit your user-level Claude Code instructions and names the file, then says what changes (one section of N lines between the lines `<!-- beacon:start -->` and `<!-- beacon:end -->`, added at the end of the file after one blank line, with a line ending added to the file's last line first when it has none, or making up a new file; nothing else touched), what you gain (sessions and their subagents find and open code with Beacon's `locate` and `read` and read the parts of files they need instead of whole files; your `CLAUDE.md` carries more weight than Beacon's own instructions), prints the section's full text ([assets/claude-md-section.md](../assets/claude-md-section.md)) with its markers, and asks `May Beacon add this section to <file>? [y/N]`. Only `y` or `yes` (any case) writes it: the file is created if missing, otherwise the section is appended after one blank line; nothing else in the file changes, and its line endings and its encoding are kept (UTF-8, UTF-8 with a byte order mark, or UTF-16 with one). Enter, anything else, or running without a terminal writes nothing, and `--yes` does not answer this question: `beacon init --claude-md` writes the section without asking, `beacon init --no-claude-md` skips the question.
- Once installed, a later `init` says `is current; unchanged`, or, after an update of Beacon changed the text, shows the lines that differ as what changes, says the gain (the section matches what this build's tools do) and asks `May Beacon update its section in <file>? [y/N]` (`--claude-md` updates without asking). Only what lies between the markers is replaced.
- If the file already has the section's heading (`# Finding and opening code: use Beacon`, a `#` heading outside fenced code and HTML comments) but no markers, a copy you wrote by hand, `init` looks at the lines under it up to the next `#` heading. If they are only lines of Beacon's section, of this build's text or of one earlier text Beacon shipped or started from (spacing aside, blank lines included; lines of two texts mixed do not count), `init` lists each line it will remove (`- ` lines), says the marked section takes their place so later updates and uninstall can find it, prints it, and asks `May Beacon replace lines A-B of <file>, listed above, with this section? [y/N]`; with `--claude-md` it replaces them and says so. If anything else is there (your own rules, a `##` subsection, a line you edited), it removes nothing: it quotes the first such line, offers to add the marked section at the end instead, and asks `May Beacon add this section at the end of <file>, leaving lines A-B as they are? [y/N]`; you can delete the old copy by hand. A `##` heading or a closed `# ... #` heading with the same words is not taken as the copy.
- A file Beacon cannot edit safely is left alone with a `note:` line, and `init` (or `init --uninstall`) carries on and exits as it would have: one that is not UTF-8 text or UTF-16 with a byte order mark (UTF-16 without one included), one with `<!-- beacon:start -->` but no `<!-- beacon:end -->` after it, and, when the section would be added at its end, one that ends inside a fenced code block or an HTML comment that is never closed. Markers inside fenced code (```` ``` ```` or `~~~`) are an example, not Beacon's block.
- After a yes, the write is refused with a `PROBLEM` line (and `init` exits 1) when the file is read-only, when it has other hard links on Linux (a write through a new file would cut them off), or when it changed while the question waited; run `init` again. `init` makes no backup of `CLAUDE.md`.

If `CLAUDE_CONFIG_DIR` is set, both settings files are inside that folder instead. `--claude-dir <dir>` does the same for one run: `<dir>/settings.json` and `<dir>/.claude.json`.

**How the settings files are changed** (`~/.claude.json` and `~/.claude/settings.json`, not `CLAUDE.md`, see step 4). Before changing an existing settings file, `init` copies it to `<file>.beacon-backup` (once; a later run never overwrites that backup), keeping the file's permissions; for a file it creates, the backup is `{}`. Everything else in the files stays as it was. Each file is written to a temp file beside it and renamed over it, so a kill never leaves half a file; a file that is a symlink is written through to the file it points at, and the link stays. After you answer, `init` reads both files again; one that changed while the question waited is planned again from its new contents (it prints the new plan), and one that changes between that read and the write is not written (run `init` again). Running `init` again changes nothing unless Beacon's entries are missing or point at another binary; an install made before the `PreToolUse` hook existed gets it on the next run, and one whose `PreToolUse` hook differs from what `init` writes (an older matcher, `async`, installed twice) is rewritten; `beacon doctor` reports each of these. If `mcpServers.beacon` already holds another server (one that does not run `beacon serve --mcp`), `init` leaves it alone, prints a `PROBLEM` line saying Beacon's MCP server was not installed and why, still installs the hooks, and exits 1; rename or remove that entry and run `init` again. Quitting Claude Code first is still safest: it rewrites `~/.claude.json` while it runs. When `init` ran from inside a Claude Code session, run `beacon doctor` again once that session has ended; if it says the MCP server is missing, run `beacon init --yes` again with Claude Code closed.

### Try it against a throwaway folder first

`--claude-dir <dir>` makes `init` and `doctor` treat `<dir>` as Claude Code's configuration folder, with both files inside it (`<dir>/settings.json` and `<dir>/.claude.json`). `BEACON_HOME` moves Beacon's own state (an absolute path). Together they let you see everything `init` does without touching your real settings:

```
cd path/to/your/repo
BEACON_HOME=/tmp/beacon-try beacon init --claude-dir /tmp/claude-try
BEACON_HOME=/tmp/beacon-try beacon doctor --claude-dir /tmp/claude-try
BEACON_HOME=/tmp/beacon-try beacon daemon --stop
```

(PowerShell: `$env:BEACON_HOME = "$env:TEMP\beacon-try"` first.) Look at the proposed profile in `/tmp/beacon-try/profiles/` and the two JSON files in `/tmp/claude-try/`, then delete both folders.

## 4. The first index

`beacon init` indexes the worktree it runs in before it asks anything (`indexed N blobs, ... symbols, ... import edges`). A small repo takes about a second; a large one (around 10,000 tracked files) 15 to 25 seconds, once. After that nothing needs to be run by hand: the daemon refreshes a worktree's view before it answers, so every call sees your current files, committed or not, and a new worktree or branch of the repo is indexed on its first call, sharing everything unchanged with the others. `beacon index` (or `beacon repo sync <folder>`) refreshes right away; `beacon status` shows what the index holds. What gets indexed: code and test files of the languages Beacon reads (symbols, and imports and uses where the language has them), Markdown by section, and every other text file for the text search; the profile's `never_index` patterns are never read ([profile.md](profile.md)).

## 5. Check with `beacon doctor`

```
beacon doctor
```

One line per check, `ok ...` or `PROBLEM ...: <how to fix>` (and `note: ...` lines that are not problems); it exits 1 if anything is wrong and changes nothing but the stored check for a newer release (below). Run it inside the repo to include the repo checks (index, profile, modules, schema file, the tools offered there). For the optional `CLAUDE.md` section it says `ok  Beacon's section in <file> is current`, or a note that it is older than this build's text (run `beacon init` to update it), that only a hand-written copy without markers is there, or that there is none; none of these is a problem. It also names, in a `note:` line, the agent definitions (the repo's `.claude/agents/*.md` and your `~/.claude/agents/*.md`) whose `tools:` list leaves out Beacon's tools or whose `disallowedTools:` removes them: their subagents cannot call Beacon, so the pre-tool hook gives them no brief; to let them, add `mcp__beacon__locate, mcp__beacon__read, mcp__beacon__impact, mcp__beacon__pack` to their `tools:` (doctor does not edit them).

It also says whether a newer release of Beacon exists, from the check the daemon makes about once a day ([decision 0057](decisions/0057-update-notice.md)), never as a problem: `note: Beacon X is available (running A): <release page>, see docs/upgrading.md` ([upgrading.md](upgrading.md) has the steps), `ok  Beacon A is up to date (checked <time> UTC)`, `note: could not check for a new version (<reason>)` (no `curl`, offline, or no release published yet), or `note: not checked for a new version yet`. When the stored check is missing or older than 48 hours, doctor checks once itself (at most 10 seconds); that check, and the file it stores in the Beacon home, are the only things it changes besides starting the daemon. The check sends GitHub one anonymous request with the user agent `beacon/<version>` and nothing about you or your machine. `BEACON_UPDATE_URL=off` turns it off.

## 6. The page: `beacon ui`

```
beacon ui             # opens the page in your browser
beacon ui --no-open   # only prints its address
```

The page shows what Beacon does: Activity (calls, sessions, response times, failures), Repos (the tracked repos, their index and languages, and what needs attention, each with the button that fixes it), Graph (the repo's modules, files and symbols, 2D and 3D), Savings (what `read` kept out of the agents' context) and Settings. The first link it prints is for this machine; the second, read-only, for other computers on your local network. The address and its token stay the same across daemon restarts. Details and access rules: [ui.md](ui.md).

**The firewall.** Other computers on the local network get the page read-only. Windows Defender Firewall drops them until a rule allows the port; [ui.md](ui.md#on-the-lan) has the command to run as administrator. On Linux with no firewall in the way the page answers other computers on the private network (only private addresses and this machine's own links count as the LAN, so a machine with a public address does not serve it to the internet); with `ufw`, `sudo ufw allow <port>/tcp` opens the port `beacon ui` prints. Nothing else needs a rule: the daemon's own connection is a local socket (a named pipe on Windows).

## 7. Check it works in Claude Code

Start a new Claude Code session in the repo (sessions that were already open do not get the new MCP server). Then:

- `/mcp` lists `beacon`, with its tools: `locate`, `read`, `note`, `impact` and `occurrences`, plus `pack` when the repo has modules and `schema` when it has a schema source (`beacon doctor` names the tools offered in the repo).
- Ask a question about the code, for example "use Beacon's locate to find where invoices are created". The session calls `mcp__beacon__locate`, gets one-line pointers (`path:lines  signature  [hash]`), and opens them with `mcp__beacon__read`.
- The same answers on the command line, in the repo: `beacon locate "invoice creation"`, `beacon read <path> <symbol>`, `beacon impact <path>`. The [README](../README.md#try-it) lists more.
- `beacon ledger` (or the page's Activity view) counts the calls sessions made.

## 8. More repos

The settings `init` installs are user-wide: once they are in, every Claude Code session on this machine has Beacon. For each other repo:

- `cd <other repo>` and `beacon init`: it proposes that repo's profile and indexes it, and says the settings are already in place (`unchanged`). Or `beacon repo add <path>`, which does the profile, the list and the index without touching Claude Code's settings (`--dry-run` shows what it would do).
- Or nothing: by default a repo that is not listed is tracked on its first call from a session, without a profile until you run one of the two above in it.

`beacon repo list` shows every repo Beacon knows; `beacon repo pause <repo>` stops Beacon in one repo without uninstalling anything (`beacon repo resume <repo>` brings it back); `beacon repo remove <repo>` drops its index data and keeps its notes. A pause or resume reaches Claude Code sessions started afterwards; a running session gets a one-line answer from every tool. `beacon repo unlisted ignore` makes Beacon serve listed repos only. The page from `beacon ui` does all of this. Details: [ui.md](ui.md).

## 9. Updating

Pull, build, and let the new build install itself ([decision 0053](decisions/0053-upgrade-command.md)). [upgrading.md](upgrading.md) says what to check before and after, and what changes for your version (`beacon --version` tells which you have).

```
cd beacon
git pull
cargo build --release
target/release/beacon upgrade --dry-run    # optional: prints the steps, changes nothing
target/release/beacon upgrade
beacon --version                           # the new build
cargo clean                                # then the build is no longer needed
```

(`target\release\beacon.exe` on Windows; from Claude Code, give `cargo build --release` a 10-minute timeout.) Run it in a shell without `BEACON_HOME`. `beacon upgrade` replaces the program Claude Code's settings run (else `~/.cargo/bin/beacon`; `--to <path>` names another, `--claude-dir` as for `init`), one step per line: it copies `state.db` to `~/.beacon/state-<version>-backup-<date>/` first when the new build moves it to a new version (one way: older builds then refuse it), stops the daemon, keeps the old program aside, copies itself in, runs the installed program once (the antivirus scans a new program at its first start, [decision 0049](decisions/0049-hook-start-up.md)), starts the daemon with its page at its old address when `beacon ui` was ever run, prints `beacon doctor`'s lines, starts re-indexing every listed repo in the background when the index format changed, and prints the versions installed before and now. If the installed program does not run (an antivirus quarantine, for example), it puts the old one back, starts it, and fails saying so. Before any step it refuses: a `BEACON_HOME` that names another folder than `~/.beacon` (run it without one; the installed program serves your own home), a `--to` that is a folder or not a file named `beacon` (`beacon.exe` on Windows), settings it cannot read or that run Beacon by a command that is not an absolute path (name the program with `--to`), installing over itself, and a `state.db` newer than the build (go back to the newer build, or restore a backup first).

- **Windows:** the old program is renamed to the first free `beacon.old.exe`, `beacon.old2.exe`, ... (a running program cannot be replaced, and every open Claude Code session runs `beacon serve --mcp` from it, but it can be renamed); each upgrade deletes the `beacon.old*.exe` files no process still runs.
- **Linux:** the old program is kept as `~/.cargo/bin/beacon.old` (one, replaced at the next upgrade) so you can go back; open sessions keep running the old file until they end.

Clients compare the program file's stamp, so running sessions switch to the new daemon on their next call. An update may change the hooks Beacon installs; when doctor names them, run `beacon init` in a repo (since decision 0044, the `PreToolUse` matcher also covers Beacon's own tools). `upgrade` itself adds the stop hook's three entries (decision 0084) when the program it replaces is older than them and the settings hold any of Beacon's hooks, running the installed program; it adds no other hook (one you removed stays removed) and changes none that is there; `--dry-run` lists them. It does not add the `PostToolUseFailure` entry (decision 0085): when Beacon's other hooks are there without it, `upgrade` prints one line, `doctor` a `note:`, and `beacon init` adds it.

**By hand**, the fallback (for example to install a build that has no `upgrade` command). Windows, in PowerShell:

```powershell
beacon daemon --stop
$b = "$env:USERPROFILE\.cargo\bin"
Rename-Item "$b\beacon.exe" "beacon.old.exe"     # allowed while sessions still run it
Copy-Item target\release\beacon.exe "$b\beacon.exe"
beacon ui --no-open                              # starts the new daemon and its page
beacon doctor
```

Linux: `beacon daemon --stop`, `cargo install --locked --path .`, `beacon doctor`. On both, `cargo clean` in the checkout afterwards; copy `state.db` aside first when the new build moves it to a new version ([upgrading.md](upgrading.md)), and run `beacon repo sync <folder>` per repo after an index format change, or let each index rebuild on its first call. On Windows, delete `beacon.old.exe` once the sessions that started before the update have ended (Windows refuses while one still runs it; if one already exists, delete it or pick another name).

### Running a build without installing it

`cargo build --release` alone gives `target/release/beacon` (`beacon.exe` on Windows). A program under a `target/debug` or `target/release` folder refuses your own Beacon home ([decision 0053](decisions/0053-upgrade-command.md)): every command but `upgrade`, `--version` and `help` fails with one line saying so, and its hooks do nothing, unless `BEACON_HOME` names another folder (an absolute path). This keeps a development build from replacing your daemon or moving `state.db` to a version the installed build refuses. So run it with a scratch `BEACON_HOME` (as in [the throwaway trial](#try-it-against-a-throwaway-folder-first)), or install it with `beacon upgrade`; registering it with `init` works only with `BEACON_HOME` set in Claude Code's environment too, and a later build in the checkout then replaces the program sessions are running (on Windows the build fails while one runs it).

## 10. Removing it

```
beacon init --uninstall
```

It asks the same question (or use `--yes`) and removes exactly Beacon's MCP server and its hooks, leaving every other entry. Then, if your `CLAUDE.md` holds Beacon's section, it prints the line numbers and each line it would remove (`- ` lines, from `<!-- beacon:start -->` to `<!-- beacon:end -->`, with the blank line before them when it goes too) and asks `Remove Beacon's section from <file>? [Y/n]` (Enter removes it; `--yes` removes it without asking; `--no-claude-md` leaves it). It removes only those lines (and the blank line `init` put before them when they end the file), never anything outside the markers; a copy without markers is yours and stays. It keeps the profile, the index and the notes; delete `~/.beacon` by hand to remove those. The `.beacon-backup` files hold your settings as they were before the first change (`{}` for a file `init` created); there is no backup of `CLAUDE.md`. Containers Beacon created (`mcpServers`, `hooks` and an event list) are removed when they are left empty; so after an install into a folder with no settings and an uninstall, both files hold `{}`.

To remove the program as well: close every Claude Code session first (on both systems; an open one starts the daemon again on its next call), run `beacon init --uninstall`, then `beacon daemon --stop`, then `cargo uninstall beacon` (on Windows also delete any `beacon.old*.exe` left in `%USERPROFILE%\.cargo\bin`; on Linux `~/.cargo/bin/beacon.old`). Then delete `~/.beacon` (the index, the notes, the ledger, the profiles, the logs and reports, any bench suite and the page's `ui.json`) and, if you no longer want them, `~/.claude.json.beacon-backup` and `~/.claude/settings.json.beacon-backup`. On Windows, remove the firewall rule if you added one: `Remove-NetFirewallRule -DisplayName "Beacon page"` (as administrator).

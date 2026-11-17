# Setting Beacon up for a repository

How to go from nothing to a repo whose Claude Code sessions use Beacon, how to check it, and how to remove it. What `init` writes, exactly, is in [architecture.md](architecture.md#init-and-doctor).

## 1. Build

```
cargo build --release
```

The binary is `target/release/beacon` (`beacon.exe` on Windows). `init` writes the absolute path of the binary you run it from into Claude Code's settings, so run it from where the binary will stay; after moving or rebuilding it elsewhere, run `beacon init` again and it updates the path.

The commands below write `beacon`; that only works when the binary is on your `PATH` (`beacon: command not found` otherwise). Either call it by its full path, or install a copy into Cargo's bin folder, which `rustup` has already put on the `PATH`:

```
cargo install --path .    # in the Beacon checkout; copies the binary to ~/.cargo/bin
```

A copy outside the build folder is the better choice once Claude Code uses Beacon: sessions then run the installed copy, so a later `cargo build --release` in the checkout is not blocked by them (Windows cannot replace a running program). To update the copy, close the Claude Code sessions that use it, run `beacon daemon --stop`, then `cargo install --path .` again; a daemon started from an older build is replaced on the next call.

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
   - a `SessionStart` hook (hands a saved handoff to new, cleared and compacted sessions), a `PostToolUse` hook (logs which files a session read, in the background) and a `PreToolUse` hook (for `Bash`, `PowerShell`, `Grep`, `Read` and subagent launches: adds a short note when the agent greps for a name Beacon knows or reads a whole large file, and appends what Beacon knows about the files and symbols a subagent's prompt names to that prompt; it gives up after 150 ms and does nothing when no daemon is running) in `~/.claude/settings.json`.

   Then it asks `Install into ~/.claude? [y/N]`. Answer `y` to write them. Anything else, or running without a terminal, writes nothing; `beacon init --yes` installs without the question, `beacon init --no-install` skips this step and the next. The rule telling the agent when to use Beacon travels with the MCP server; nothing goes into your `CLAUDE.md` unless you agree to the next step.
4. **A section for your `CLAUDE.md`** (optional, decision [0042](decisions/0042-offer-the-claude-md-section.md)). The MCP server's rule alone did not make every session use Beacon; a section in your user-level `~/.claude/CLAUDE.md` (inside `--claude-dir` or `CLAUDE_CONFIG_DIR` when given), which Claude Code reads in every session of every project, did. `init` says it asks to edit your user-level Claude Code instructions and names the file, then says what changes (one section of N lines between the lines `<!-- beacon:start -->` and `<!-- beacon:end -->`, added at the end of the file or making up a new one, nothing else touched), what you gain (sessions and their subagents find and open code with Beacon's `locate` and `read` and read the parts of files they need instead of whole files; your `CLAUDE.md` carries more weight than Beacon's own instructions), prints the section's full text ([assets/claude-md-section.md](../assets/claude-md-section.md)) with its markers, and asks `May Beacon add this section to <file>? [y/N]`. Only `y` or `yes` writes it: the file is created if missing, otherwise the section is appended after one blank line; nothing else in the file changes, and its line endings are kept. Enter, anything else, or running without a terminal writes nothing, and `--yes` does not answer this question: `beacon init --claude-md` writes the section without asking, `beacon init --no-claude-md` skips the question.
   - Once installed, a later `init` says `is current; unchanged`, or, after an update of Beacon changed the text, shows the lines that differ as what changes, says the gain (the section matches what this build's tools do) and asks `May Beacon update its section in <file>? [y/N]` (`--claude-md` updates without asking). Only what lies between the markers is replaced.
   - If the file already has a section with the same heading (`# Finding and opening code: use Beacon`) but no markers, a copy you wrote by hand, `init` says that those lines are replaced by the marked section so later updates and uninstall can find it, prints it, and asks `May Beacon replace lines A-B of <file> with this section? [y/N]`; with `--claude-md` it replaces them and says so. It never adds a second copy.

If `CLAUDE_CONFIG_DIR` is set, both files are inside that folder instead.

Before changing an existing file, `init` copies it to `<file>.beacon-backup` (once; a later run never overwrites that backup), keeping the file's permissions; for a file it creates, the backup is `{}`. Everything else in the files stays as it was. Each file is written to a temp file beside it and renamed over it, so a kill never leaves half a file; a file that is a symlink is written through to the file it points at, and the link stays. After you answer, `init` reads both files again; one that changed while the question waited is planned again from its new contents (it prints the new plan), and one that changes between that read and the write is not written (run `init` again). Running `init` again changes nothing unless Beacon's entries are missing or point at another binary; an install made before the `PreToolUse` hook existed gets it on the next run, and one whose `PreToolUse` hook differs from what `init` writes (an older matcher, `async`, installed twice) is rewritten; `beacon doctor` reports each of these. If `mcpServers.beacon` already holds another server (one that does not run `beacon serve --mcp`), `init` leaves it alone, prints a `PROBLEM` line saying Beacon's MCP server was not installed and why, still installs the hooks, and exits 1; rename or remove that entry and run `init` again. Quitting Claude Code first is still safest: it rewrites `~/.claude.json` while it runs.

## 4. Check with `beacon doctor`

```
beacon doctor
```

One line per check, `ok ...` or `PROBLEM ...: <how to fix>` (and `note: ...` lines that are not problems); it exits 1 if anything is wrong and never changes anything. For the optional `CLAUDE.md` section it says `ok  Beacon's section in <file> is current`, or a note that it is older than this build's text (run `beacon init` to update it), that only a hand-written copy without markers is there, or that there is none; none of these is a problem. Run it inside the repo to include the repo checks (index, profile, modules, schema file). Then start a new Claude Code session in the repo: `/mcp` should list `beacon`.

## 5. Choose which repos Beacon serves

`beacon init` lists the repo in `~/.beacon/repos.toml`. `beacon repo list` shows every repo Beacon knows; `beacon repo pause <repo>` stops Beacon in one repo without uninstalling anything (`beacon repo resume <repo>` brings it back); `beacon repo remove <repo>` drops its index data and keeps its notes. A pause or resume reaches Claude Code sessions started afterwards; a running session gets a one-line answer from every tool. By default a repo that is not listed is still tracked on first use; `beacon repo unlisted ignore` makes Beacon serve listed repos only. `beacon ui` opens a page that does all of this. Details: [ui.md](ui.md).

## 6. Remove it

```
beacon init --uninstall
```

It asks the same question (or use `--yes`) and removes exactly Beacon's MCP server and its three hooks, leaving every other entry. Then, if your `CLAUDE.md` holds Beacon's section, it prints the lines from `<!-- beacon:start -->` to `<!-- beacon:end -->` and asks `Remove Beacon's section from <file>? [Y/n]` (Enter removes it; `--yes` removes it without asking; `--no-claude-md` leaves it). It removes only those lines (and the blank line `init` put before them when they end the file), never anything outside the markers; a copy without markers is yours and stays. It keeps the profile, the index and the notes; delete `~/.beacon` by hand to remove those. The `.beacon-backup` files hold your settings as they were before the first change (`{}` for a file `init` created). Containers Beacon created (`mcpServers`, `hooks` and an event list) are removed when they are left empty; so after an install into a folder with no settings and an uninstall, both files hold `{}`.

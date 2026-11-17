# 0021: `init` proposes a profile but never overwrites one, edits Claude Code's settings in place after asking, and writes nothing into instruction files

- **Date:** 2026-11-14
- **Status:** accepted

## Context

Wave 5.1 makes setting a repo up one command: a profile, an index, and Beacon's MCP server and hooks in the user's Claude Code settings. Those settings are the user's own files, shared by every project, and `~/.claude.json` also holds Claude Code's account and project state, which Claude Code rewrites while it runs. A wrong edit there breaks every session, not just Beacon's.

Checked against the Claude Code documentation on 2026-11-14 (code.claude.com/docs/en/settings, /hooks, /mcp, /env-vars, /claude-directory): user-scope MCP servers live in `~/.claude.json` under `mcpServers`; user hooks in `~/.claude/settings.json` under `hooks`, as matcher groups of handlers; a command handler with `args` is spawned directly with no shell, without `args` it runs through `sh -c`, Git Bash or PowerShell; `"async": true` runs it in the background; `CLAUDE_CONFIG_DIR` relocates `~/.claude` and puts `.claude.json` inside it.

## Decision

- **The profile is proposed, never overwritten.** When a profile already applies (home or in-repo), `init` leaves it alone. Otherwise it writes a new home profile with `[repo] path`, so it applies to this repo only, and says it should be reviewed. The proposal is a guess from tracked files; the user owns the result.
- **Settings are edited in place.** Parsed with key order kept and written back with the file's own indentation, so everything else keeps its place. A file that is not valid JSON is reported and left untouched. Before the first change a file is copied to `<file>.beacon-backup`.
- **An explicit question.** `init` prints every addition and the file it goes to, and installs only on `y` or `--yes`. Without a terminal it installs nothing. Running it again writes nothing when the entries are already right, and updates an entry that points at another binary.
- **Hooks in exec form.** `command` is the absolute executable and `args` holds the subcommand, so no shell quoting is involved on Windows (Git Bash or PowerShell) or Linux.
- **Nothing in instruction files.** The routing rule travels in the MCP server's `instructions` (decision 0010), so `init` writes nothing into `CLAUDE.md` or any repo.
- **Uninstall removes only Beacon's entries**, recognised by a command that runs a `beacon` executable with exactly Beacon's arguments. A container it emptied is removed only when the backup shows it did not exist before. The profile, index and notes stay.
- **`doctor` only reads.** It reports one line per check and exits 1 on a problem; apart from starting the daemon it changes nothing.

## Consequences

- A user can try everything against a throwaway folder (`--claude-dir`, `BEACON_HOME`) before touching real settings.
- An `init` run while Claude Code is open can race with Claude Code's own writes to `.claude.json`; the docs tell the user to quit it first.
- A Claude Code version that predates handler `args` would run the bare executable and the hooks would do nothing; `doctor` cannot see that.
- Moving or rebuilding the binary elsewhere leaves the old path in the settings until `init` runs again; `doctor` reports a missing command.
- A profile proposal can be wrong for unusual layouts; the fix is editing the file, since `init` will not touch it again.

## Changes

- 2026-11-14 (audit findings C3, C9): settings are read again after the question and planned again when their bytes changed since they were loaded; `Doc::save` refuses a file whose bytes are not the ones it loaded, writes a temp file beside the real file (through a symlink, which stays a link) with that file's permissions and renames it over, so a kill cannot truncate it. The backup is made with a file copy, which keeps the file's permissions, and an earlier backup is never overwritten. This narrows the race with Claude Code's own writes to the moment between the last read and the rename; it does not remove it.
- 2026-11-14 (audit findings C4, C6): an existing `mcpServers.beacon` that is not a Beacon entry is reported and left alone instead of replaced; only a Beacon entry pointing at another binary is updated. `doctor` reports such an entry as a problem, and checks that every Beacon hook's executable exists.

## 2026-11-16: third audit

- **A file `init` creates gets the backup `{}`** (H17). Before, an install into a folder with no settings followed by an uninstall left `{"hooks": {"SessionStart": [], "PostToolUse": [], "PreToolUse": []}}` and `{"mcpServers": {}}`, and the backups were made at the uninstall, holding Beacon's own entries, so every later round kept the empty containers. With the `{}` backup the uninstall knows those containers were Beacon's and removes them.
- **An event list entry that is not an object is reported and left alone** (H13), as a list that is not an array was: `init` and `--uninstall` panicked on `"PreToolUse": ["oops"]`, and wrote `"hooks": null` into a user's group that had no handlers.
- **`doctor` checks the `PreToolUse` group as `init` writes it** (H14), so it says ok exactly when `init` would change nothing.

## 2026-11-17: the CLAUDE.md section

- **"Nothing in instruction files" is partly reversed** by decision [0042](0042-offer-the-claude-md-section.md): after the settings question `init` asks a separate one, default No, showing the user-level `<claude dir>/CLAUDE.md` and the whole section it would write between `<!-- beacon:start -->` and `<!-- beacon:end -->`. Only `y` or `yes` writes it; `--yes` does not, `--claude-md` does without the question, `--no-claude-md` and `--no-install` skip it. `--uninstall` offers to remove the marked block (default Yes; `--yes` removes it). `doctor` reports the section as current, older or absent, never as a problem. No repo file is ever written.

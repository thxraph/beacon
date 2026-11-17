# 0042: `init` offers a section for the user's `CLAUDE.md`, written between markers only on an explicit yes

- **Date:** 2026-11-17
- **Status:** accepted

## Context

Decision 0010 put Beacon's routing rule in the MCP server's `instructions` and wrote nothing into the agent's `CLAUDE.md`; decision 0021 kept `init` out of instruction files for the same reason. The rule alone did not make sessions use Beacon: even with the tools loaded up front and a firmer rule, a new monorepo session made 47 shell reads and searches and no Beacon call (0010, 2026-11-16). After the user put a short section in their own user-level `~/.claude/CLAUDE.md`, saying Beacon's `locate` and `read` are the required way to find and open code when its tools are there, sessions used them. A user-level `CLAUDE.md` reaches every session and subagent and weighs more than server `instructions`. The user wants that section offered when Beacon is installed, and wants to see it and agree explicitly before anything is written.

That file is the user's own, shared by every project, and holds their other rules: a wrong edit there changes every session.

## Decision

- **The text is a file of the repo**, `assets/claude-md-section.md`, embedded with `include_str!`: the user's hand-written section, checked against what the tools do today (`read` also takes a path, `path:N` and `path#symbol`; the follow from a folder in no repo works once the session read or edited a file there or searched with a path inside it).
- **Where:** `<claude dir>/CLAUDE.md`, the user-level file (`~/.claude/CLAUDE.md`, inside `--claude-dir` or `CLAUDE_CONFIG_DIR` when given). Never a repo's `CLAUDE.md`.
- **Between markers.** It is written between the lines `<!-- beacon:start -->` and `<!-- beacon:end -->`, so a later `init` can update it and `--uninstall` can remove it without guessing where it ends.
- **Consent:** a separate question after the settings question, showing the file and the whole text, default No (`[y/N]`); only `y` or `yes` writes. No terminal means no write. `--yes`, which answers the settings question, does not answer this one: the only way to write without the question is `--claude-md`; `--no-claude-md` and `--no-install` skip it. The same holds for an update of an older text and for replacing a hand-written copy (a section with the same heading and no markers), which is never duplicated.
- **What is written:** a missing file is created; otherwise the block is appended after one blank line, or replaces exactly the old block or the hand-written copy's lines. Every other byte is kept, the block takes the file's line ending, and the file is read again before the write and written through a temp file and a rename (the settings files' `settings::replace`), following a symlink.
- **Removal:** `init --uninstall` asks `[Y/n]` (default Yes, since it only removes what Beacon added; `--yes` removes without asking, no terminal removes nothing) and removes the lines from the start marker to the end marker, plus the blank line an append put before them. Nothing outside the markers is touched; a hand-written copy is never removed.
- **`doctor`** reports the section in one line and never as a problem: `ok` when current; a note when older (run `beacon init`), when only a hand-written copy is there, or when absent.
- **Nothing else writes it:** no other command and no daemon path.

## Consequences

- This partly reverses 0010's "Nothing is written into the agent's `CLAUDE.md`" and 0021's "Nothing in instruction files": Beacon may now write one marked block into the user's own user-level `CLAUDE.md`, and only after the user said yes to its full text or passed `--claude-md`. It still writes nothing into any repo, and the routing rule still travels in the MCP server's `instructions` for users who decline.
- An install that used to change nothing under `init --yes` in a script still changes nothing in `CLAUDE.md`; scripts that want the section must say `--claude-md`.
- The section speaks of every repo where Beacon's tools are present; in a repo that is paused or ignored the tools answer one line or are absent, and the section's first sentence makes it conditional on them.
- A user who edits inside the markers loses that edit at the next accepted update; edits belong outside the markers.
- An install followed by an uninstall gives the file back byte for byte, except that a file which had no final line ending keeps the one the append added.
- A file that held only Beacon's block is left empty after removal, not deleted.

## Changes

- **2026-11-18:** the question says what changes and what the user gains before it asks, as the user asked ("stating explicitly what the changes will be and what is to gain"). The add question opens with `Beacon asks to edit your user-level Claude Code instructions: <file>` and the fact that Claude Code reads it in every session of every project; then `What changes:` (one section of N lines, markers included, added at the end of the file or making up a new file, between the markers; nothing else touched; `init` updates it and `init --uninstall` removes exactly it), `What you gain:` (sessions and subagents find and open code with `locate` and `read` instead of grep, shell reads and whole-file reads; Beacon's own instructions are easily overlooked, the user's `CLAUDE.md` weighs more, so sessions use Beacon more and read the parts of files they need), the whole marked text, and `May Beacon add this section to <file>? [y/N]`. The update question shows the lines that differ under `What changes:`, gains that the section matches what this build's tools do, and asks `May Beacon update its section in <file>? [y/N]`; the hand-written copy's question says lines A-B are replaced by the marked section so later updates and uninstall can find it, and asks `May Beacon replace lines A-B of <file> with this section? [y/N]`. With `--claude-md` the same text is printed, opening with `Beacon edits ... (--claude-md)`, and no question. Defaults, flags and what is written are unchanged.

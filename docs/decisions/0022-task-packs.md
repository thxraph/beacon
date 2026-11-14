# 0022: Task packs are paths and symbol names resolved per worktree, proposals come from files three sessions touched together across modules, and cards that do not fit turn compact

- **Date:** 2026-11-14
- **Status:** accepted

## Context

Wave 4.3b. Two gaps in `beacon pack` (decision 0018):

- Some recurring work crosses modules (a flow that touches a route, a model in another module and a shared config), so no module pack fits it, and the agent rebuilds the same set of pointers every session. The hooks (decision 0016) already log which files each session read and edited, so the sets that recur can be found rather than guessed.
- On the main target repo a component exports 50 to 150 symbols. A full pointer line costs about 60 tokens, so a 400-token interface card showed only 5 to 7 of them, followed by "136 more left out". That is too little to tell an agent what a module offers.

A repo is often checked out as several worktrees whose files differ, and Beacon never writes into the repo, so whatever is stored must be in `<home>/state.db` and must still make sense in another worktree or after the code moves.

## Decision

- **Items are a path, or a path and a symbol name; never line numbers.** Line numbers differ between worktrees and go stale with every edit; a name does not. Items are resolved in the calling worktree each time the pack is served, with the same lookup `read <path> <symbol>` uses, and printed as the pointer lines `locate` prints, so `read` takes them.
- **A missing item is shown as missing, not served.** An item whose file or symbol is gone gets a `missing:` line instead of a pointer, so the agent sees that the pack is out of date and nothing points at the wrong code. A pack whose items are all missing still answers.
- **Stored in `state.db`, keyed by repo** (the common git dir, as notes are), as step 4: `task_pack` and `task_pack_item`. They are original data, so they survive the index being dropped.
- **Saving checks every item against the current worktree** and saves nothing when one does not resolve, and a name equal to a module's is refused, because a module wins the name lookup (module, then task pack, then contract card) and such a pack could never be served.
- **Proposals come from files that at least three sessions touched together, spanning modules.** From the hook log's reads and edits of the last 30 days, sessions with 2 to 40 files; two files are linked when three sessions touched both, and a proposal is a connected group of 3 to 25 linked files spanning at least two modules (top-level folders without modules). Groups inside one module are what the module pack is for; groups already inside a saved pack are left out. The thresholds are constants, not settings.
- **Nothing is saved without the user's command.** Proposals are worked out on each `--proposals` call and never stored; `--approve <n> --name <name>` saves one. Managing task packs is command line only, so the agent cannot create them through MCP, and the MCP `pack` tool's definition does not change: task packs are reached through its `name`, which keeps the up-front cost at 668 of the 700-token cap.
- **Cards that do not fit turn compact.** When every exported symbol fits as a full pointer line the card is as before. Otherwise it lists, per defining file, the names of its exported symbols, with a last line `open one with: read <path> <name>`; at about 8 tokens per name instead of 60, a 400-token card holds well over 100 names. A module pack's `surface:` section follows the same rule within its share. This replaces the card cut of decision 0018 (functions and classes first, then types, then the rest, by line): the same order now applies to the names within a file, and a compact card that still does not fit is cut from the end.

## Consequences

- A task pack keeps working across worktrees and edits as long as the files and names exist; a renamed symbol shows as missing until the pack is saved again.
- A symbol name that occurs more than once in a file resolves to the first, as `read` does.
- Proposals depend on the hooks being installed; without hook rows `--proposals` says so. The approved pack holds file items only; the user can save it again with symbols.
- Approving by number recomputes the proposals; if new hook rows changed the numbering, what `--approve` saves is what `--proposals` would now print under that number.
- A compact card costs the agent one `read` per symbol it wants to see, which it would have needed anyway for the source; the signatures are no longer on the card when it is compact.

## Changes

- **2026-11-14:** Two files are linked only when both, or neither, were touched by more than half of the counted sessions. Before, one file every session read (a handoff) linked unrelated groups into one proposal, and past 25 files the merged group was dropped, so such a repo showed `no proposals yet`. Leaving such files out of linking altogether, as first proposed, would also drop a task that most sessions repeat, since all its files are that frequent; linking within each class keeps it.
- **2026-11-14:** A compact card names each symbol name once per file: a value and a type exported under one name (`export const User`, `export type User`) are one name, and the `… N more` count counts names.

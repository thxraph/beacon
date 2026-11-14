# 0015: Notes live in the state file keyed by repo and branch, handoffs are free text, the newest handoff wins, and dead ends expire after 14 days

- **Date:** 2026-11-14
- **Status:** accepted

## Context

Wave 4.1 lets an agent (or the user) record decisions, dead ends and handoffs and get them back in a later session. Unlike everything in `index.db`, notes cannot be rebuilt from git, so they must survive the index being dropped (decision 0005) and rebuilt. A repo is often checked out as several worktrees on different branches, and what an agent learnt on one branch (a dead end, where it stopped) is noise on another, while a decision about the code holds for the whole repo. A later wave hands the branch's handoff to a new session at start and puts a module's decisions in its pack, so both must be cheap to fetch and short.

## Decision

- **In `<home>/state.db`, as version step 2** (decision 0010): a `note` table next to the ledger. The file is never dropped, so deleting `index.db` keeps every note.
- **Keyed by repo and branch.** `repo` is the checkout's common git dir, shared by all its worktrees. `branch` is the current branch name, or `detached:<worktree root>` when HEAD is detached. Decisions are shown on every branch; dead ends and handoffs only on the branch they were saved on.
- **Handoffs are free text**, not fixed fields (goal, done, next, open questions). The routing rule asks for those parts, but the agent writes them as it sees fit; Beacon only stores the text and the pointers.
- **The newest handoff wins.** Saving a handoff never deletes earlier ones, but only the newest of the branch is listed and put in the resume block. Old handoffs stay as history until someone deletes them.
- **Dead ends expire 14 days after they are saved**, the spec's proposal: a dead end is usually tied to the code as it was, and an old one may no longer hold. Expired notes are hidden at once and deleted on the next write.
- **Pointers are stored as given**, a JSON array of strings, not parsed or checked. They may be pointer lines, paths or anything else useful to the next session, and checking them against the index would tie notes to the rebuildable data.
- **Through the daemon**, like `locate` and `read`, with a ledger row per call (tool `note`, no note text).

## Consequences

- Notes are cheap: one small table and no new crate. The resume block and a module's decisions are plain queries the session-start hook and the module pack can call (`note::resume_block`, `note::module_decisions`).
- A branch that is renamed or deleted keeps its notes under the old name; they show again only on a branch with that name. Deleting by id cleans them up.
- A rebased or force-pushed branch keeps its handoff even if the code it points at moved; pointers are not followed or checked.
- Handoffs accumulate. Nothing prunes old handoffs yet; if the table grows, a later step can cap them per branch.
- The 14 days are a constant (`note::DEAD_END_DAYS`), not a setting, until someone needs another value.

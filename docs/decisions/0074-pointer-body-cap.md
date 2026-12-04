# 0074: A `locate` pointer's body is cut to 160 characters

- **Date:** 2026-12-03
- **Status:** accepted; changes the pointer line of [0008](0008-locate-ranking-and-pointers.md)

## Context

A symbol's pointer line carries its signature and its doc line, each cut to 200 characters when indexed, so a body could reach about 400 characters, while a text hit's line was already cut to 160 (`LINE_CHARS`). On monorepo, a large TypeScript repo with long signatures and docs, pointer lines had a median of 210 to 260 characters (the longest 400 to 528), so the default answer of 800 tokens held only 11 to 15 pointers; in the replay of decision [0072](0072-import-lines-cover-no-names.md), 110 misses were cut by the budget, and many of them had the file wanted at a full rank of 20 or better.

## Decision

- **In `locate` answers, each pointer's body (signature and doc, or a docs section's trail) is cut to 160 characters, `LINE_CHARS`, with `…` after the cut** (`pointer::clip`: the cut the hooks' notes already made to their bodies, at 100 characters, `hint::BODY_CHARS`, now shared). Text hits were within it already. The path, the range and the hash are never cut, so `read` and the hooks parse a cut line as before.
- **A docs section's trail keeps its last heading** (`docs::cut_trail`, audit 37): when it is over 160 characters, the headings before the last are cut with `…` to the room left, then ` > ` and the last heading, which is what tells the sections of a file apart; a last heading that alone leaves no room is itself cut. A text hit's line is cut with the same `clip`, so it too ends with `…` when cut.
- The order is unchanged: only what fits under the budget changes.

## Evidence

`beacon misses --ranking --days 14 --json`, replayed as in decision [0072](0072-import-lines-cover-no-names.md) (1,879 replays, 1,543 scored replay calls, against `dev` 7a1343a). A cut cannot change rank 1; it is judged on "anywhere" and the misses cut by the budget.

| Run | Rank 1 | Top 3 | Top 5 | Anywhere | MRR | dashboard, monorepo, beacon, planapp, kioskapp | Cut by the budget | Better / worse |
|---|---|---|---|---|---|---|---|---|
| `dev` | 699 | 968 | 1,065 | 1,140 | 0.551 | 0.581, 0.474, 0.610, 0.589, 0.597 | 110 | |
| **Bodies cut to 160 (kept)** | 699 | 968 | 1,069 | 1,148 | 0.551 | 0.581, 0.475, 0.610, 0.591, 0.597 | 102 | 8 / 0 |

The 8 replays that rose went from missing to ranks 4 to 16 (six code, two docs); none fell.

## Consequences

- An answer under the same budget holds more pointers where signatures or docs are long; a long signature's end (its return type, say) and the end of a long doc line are no longer in the answer, and `read` gives them.

## 2026-12-04: audit 37, a cut trail keeps its last heading

**Context.** `clip` kept the first 160 characters of a docs section's trail, so under a title of 160 characters or more every section of the file showed the same body, and the agent could not tell the sections apart nor learn the heading to give `read <path> <name>` (33 trails of this repo's own docs).

**Decision.** The trail keeps its last heading (the Decision above). A text hit's shown line is cut with `clip` too, so a cut line ends with `…` like a cut body.

**Evidence.** `beacon misses --ranking --days 14 --json` replayed as above on a fresh copy of the user's index, state and repo list and a fresh frozen copy of the logs, the window ending 2026-12-03 23:30 UTC: 1,958 replays, 1,613 scored replay calls. Each build was built in its own target folder, and two runs of the `dev` build were identical. Figures: rank 1, top 3, top 5, anywhere, MRR; per repo (dashboard, monorepo, beacon, planapp, kioskapp), MRR. The cut decides no rank: anywhere and the misses cut by the budget were the same as before audit 37 (1,199 and 105, against 1,190 and 114 for `dev`).

| Run | Rank 1 | Top 3 | Top 5 | Anywhere | MRR | Per repo | Docs: rank 1, top 5, MRR | Better / worse against `dev` |
|---|---|---|---|---|---|---|---|---|
| `dev` (7a1343a) | 734 | 1,012 | 1,115 | 1,190 | 0.552 | 0.588, 0.473, 0.610, 0.589, 0.572 | 155, 293, 0.534 | |
| The three changes before audit 37 (644f26b) | 774 | 1,035 | 1,128 | 1,199 | 0.570 | 0.603, 0.492, 0.626, 0.601, 0.613 | 183, 300, 0.585 | 63 / 19 |
| **The three changes after audit 37 (kept)** | 777 | 1,038 | 1,128 | 1,199 | 0.571 | 0.603, 0.492, 0.630, 0.597, 0.621 | 186, 300, 0.591 | 67 / 20 |
| The same, a named file first only for a section covering another term (not kept) | 774 | 1,034 | 1,129 | 1,198 | 0.570 | 0.599, 0.491, 0.629, 0.597, 0.621 | 183, 301, 0.585 | 63 / 13 |

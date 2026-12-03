# 0074: A `locate` pointer's body is cut to 160 characters

- **Date:** 2026-12-03
- **Status:** accepted; changes the pointer line of [0008](0008-locate-ranking-and-pointers.md)

## Context

A symbol's pointer line carries its signature and its doc line, each cut to 200 characters when indexed, so a body could reach about 400 characters, while a text hit's line was already cut to 160 (`LINE_CHARS`). On monorepo, a large TypeScript repo with long signatures and docs, pointer lines had a median of 210 to 260 characters (the longest 400 to 528), so the default answer of 800 tokens held only 11 to 15 pointers; in the replay of decision [0072](0072-import-lines-cover-no-names.md), 110 misses were cut by the budget, and many of them had the file wanted at a full rank of 20 or better.

## Decision

- **In `locate` answers, each pointer's body (signature and doc, or a docs section's trail) is cut to 160 characters, `LINE_CHARS`, with `…` after the cut** (`pointer::clip`: the cut the hooks' notes already made to their bodies, at 100 characters, `hint::BODY_CHARS`, now shared). Text hits were within it already. The path, the range and the hash are never cut, so `read` and the hooks parse a cut line as before.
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

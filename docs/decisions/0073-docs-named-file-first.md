# 0073: In docs answers, the sections of a file the query names come first

- **Date:** 2026-12-03
- **Status:** accepted; adds a first key to the order of `locate --kind docs` ([0011](0011-docs-layer.md), [0029](0029-multi-word-ranking.md))

## Context

Agents often name the document they want in a docs query: its file name (`CLAUDE.md` with a section number and a few words of the section), or the words of its stem (`step 114` for `docs/steps/step-114.md`, `development rules` for `docs/development.md`). Code gives a file whose name's stem is a term 70 ([0008](0008-locate-ranking-and-pointers.md)); the docs layer gave such a file only its path hit (20) and the terms its path covers, so a section of another document whose heading and lines covered the other words of the query ranked first. In the replay below, docs queries were 380 of 1,543 scored calls, at MRR 0.536.

## Decision

- **A Markdown file is named by the query** (`docs::names_file`) when a term equals its file name (`claude.md`) or its stem (the name up to its first `.`, `install`), or when the stem splits, on what is not a letter or digit, into parts that are all terms (`step-114` for `step 114`, `development-rules` for `development rules`). Terms are those of `locate` (lower case, ends cleaned, stop words dropped), and the file name is compared ignoring case.
- **The sections of a named file sort before all others**, as a key before the terms covered; among themselves, and among the others, the order is as before (coverage, then the trail's coverage, score, level, path, line). The key is per file, so `docs::one_per_branch`, whose branches lie within one file, groups as before.
- It applies wherever the docs layer answers: `kind: docs`, and the fall-through when code and tests find nothing (decision 0008, 2026-11-24).
- **Not adopted: one more covered term for a named file instead of a tier** (variant 2′). It gained less (below).

## Evidence

`beacon misses --ranking --days 14 --json`, replayed as in decision [0072](0072-import-lines-cover-no-names.md): one consistent copy of the user's index, state and repo list, the logs of the last 15 days copied once and the window's end fixed, 1,879 replays, 1,543 scored replay calls; the variant switched on in one build that with it off gave figures identical to `dev` (7a1343a).

| Run | Rank 1 | Top 3 | Top 5 | Anywhere | MRR | dashboard, monorepo, beacon, planapp, kioskapp | Docs: rank 1, top 5, MRR | Better / worse |
|---|---|---|---|---|---|---|---|---|
| `dev` | 699 | 968 | 1,065 | 1,140 | 0.551 | 0.581, 0.474, 0.610, 0.589, 0.597 | 150, 282, 0.536 | |
| **Named files first (kept)** | 725 | 982 | 1,073 | 1,142 | 0.563 | 0.598, 0.481, 0.625, 0.589, 0.622 | 176, 290, 0.584 | 31 / 18 |
| +1 covered term (2′) | 715 | 977 | 1,071 | 1,142 | 0.558 | 0.592, 0.479, 0.620, 0.589, 0.609 | 166, 288, 0.567 | 21 / 2 |

- The 31 replays that rose were queries naming a step file by its number, a project's `CLAUDE.md` by name, or a document by the words of its stem (`development`, `profile`, `upgrading`, `install`), mostly to rank 1 (from 2 to 9, and three from missing).
- The 18 that fell, all but one by one place, are the cost foreseen: an ordinary word that is also a document's stem (`install`, `profile`, a step number, `spec`) put that document first when the query was about another one. One fell from 5 past the budget.
- 2′ moved fewer replays either way: a named file's sections gain one covered term, which lifts them past sections covering one term more, not two.
- With no kind asked, the answers did not change: the docs layer answers there only when code and tests find nothing, which no replayed call of this window reached with a named file.

## Consequences

- A query naming a document gets that document's sections first, in the usual order among them; the best section of another document comes after the last of them.
- A query whose ordinary word is a document's stem (`install`, `profile`, `architecture`, `readme`) puts that document first even when it is about something else. Leaving such a word out of the query, or naming the other document, avoids it.
- A stem of one part is named by that one term; a stem of several parts only when every part is a term, so `0059-all-terms-but-one` is named only by a query holding all five of its parts.

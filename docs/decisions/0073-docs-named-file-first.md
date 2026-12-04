# 0073: In docs answers, the sections of a file the query names come first

- **Date:** 2026-12-03
- **Status:** accepted; adds a first key to the order of `locate --kind docs` ([0011](0011-docs-layer.md), [0029](0029-multi-word-ranking.md))

## Context

Agents often name the document they want in a docs query: its file name (`CLAUDE.md` with a section number and a few words of the section), or the words of its stem (`chapter 12` for `docs/chapters/chapter-12.md`, `development rules` for `docs/development.md`). Code gives a file whose name's stem is a term 70 ([0008](0008-locate-ranking-and-pointers.md)); the docs layer gave such a file only its path hit (20) and the terms its path covers, so a section of another document whose heading and lines covered the other words of the query ranked first. In the replay below, docs queries were 380 of 1,543 scored calls, at MRR 0.536.

## Decision

- **A Markdown file is named by the query** (`docs::names_file`) when a term, with `\` read as `/`, equals its file name (`claude.md`), its stem (the name up to its first `.`, `install`) or its path, ends with `/` and its path (`./docs/handoff.md`, an absolute path), or is what its path ends with after a `/` (`ops/index.md`), so a path names no other file of the same name; or when the stem splits, on what is not a letter or digit, into two or more parts that are all words of the query, its text split the same way (`chapter-12` for `chapter 12`, `development-rules` for `development rules`, `chapter-7` for `chapter 7`, `how-to-install` for `how to install`), at least one part is strong (two or more characters and not a stop word), and each weak part (one character or a stop word) stands in the query's words directly after the stem's part before it or directly before the part after it (so `1-hour … chapter` does not name `chapter-1.md`, nor `what to do …` `to-do.md`). Terms are those of `locate` (lower case, ends cleaned, stop words and words under two characters dropped); the parts are compared with the query's words instead, so a weak part can count (audit 37, below). The file name is compared ignoring case.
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

- The 31 replays that rose were queries naming a numbered document by its number, a project's `CLAUDE.md` by name, or a document by the words of its stem (`development`, `profile`, `upgrading`, `install`), mostly to rank 1 (from 2 to 9, and three from missing).
- The 18 that fell, all but one by one place, are the cost foreseen: an ordinary word that is also a document's stem (`install`, `profile`, a number, `spec`) put that document first when the query was about another one. One fell from 5 past the budget.
- 2′ moved fewer replays either way: a named file's sections gain one covered term, which lifts them past sections covering one term more, not two.
- With no kind asked, the answers did not change: the docs layer answers there only when code and tests find nothing, which no replayed call of this window reached with a named file.

## Consequences

- A query naming a document gets that document's sections first, in the usual order among them; the best section of another document comes after the last of them.
- A query whose ordinary word is a document's stem (`install`, `profile`, `architecture`, `readme`) puts that document first even when it is about something else. Leaving such a word out of the query, or naming the other document, avoids it.
- A stem of one part is named by that one term, not by a part of a longer word; a stem of several parts only when every part is a word of the query, so `0059-all-terms-but-one` is named only by a query holding all five of its parts. A stem made only of weak parts (`to-do`, `how-to`) is named only by its name or stem typed whole.
- A stem many files share (`README.md`, `index.md` in many folders) is named in every one of them by its one word, and all their sections come first.
- A dotted name's stem is its first part: `2026.12.03.md` is named by any query holding `2026`, as in code's stage 4.
- A path to a file in a folder also names a file of the same name at the repo's root (`docs/README.md` names `README.md` too, since a term ending with `/` and a path names that path's file), so both come first; with the `\` form the root file may lead. Left as is after audit 37's third look (one extra file in the first tier).

## 2026-12-04: audit 37, the parts of a stem and a file given with its folder

**Context.** The stem's parts were compared with the query's terms, which hold no word under two characters and no stop word, so `chapter-7.md` was not named by `chapter 7`, `plan-b.md` not by `plan b`, `how-to-install.md` not by `how to install`; and a file typed with its folder (`docs/handoff.md state`) was not named, the term being the whole path.

**Decision.** The rule above, as it now reads: a stem of two or more parts is named when every part is a word of the query's text (split the same way, so one character and stop words count); a term that is the file's path, or ends with `/` and its name, names it too. A narrower rule was measured and not kept: when the query has terms besides those naming the file, a named file's section comes first only if it covers one of them (for a stem many files share, `README.md`, `index.md`). It lost 3 at rank 1 and 0.001 MRR against the rule kept: it fixed several lower places but sent queries made of a file's name and words of its headings from rank 1 to 6, 8, 9 and past the budget.

**Evidence.** `beacon misses --ranking --days 14 --json` replayed as above on a fresh copy of the user's index, state and repo list and a fresh frozen copy of the logs, the window ending 2026-12-03 23:30 UTC: 1,958 replays, 1,613 scored replay calls. Each build was built in its own target folder, and two runs of the `dev` build were identical. Figures: rank 1, top 3, top 5, anywhere, MRR; per repo (dashboard, monorepo, beacon, planapp, kioskapp), MRR.

| Run | Rank 1 | Top 3 | Top 5 | Anywhere | MRR | Per repo | Docs: rank 1, top 5, MRR | Better / worse against `dev` |
|---|---|---|---|---|---|---|---|---|
| `dev` (7a1343a) | 734 | 1,012 | 1,115 | 1,190 | 0.552 | 0.588, 0.473, 0.610, 0.589, 0.572 | 155, 293, 0.534 | |
| The three changes before audit 37 (644f26b) | 774 | 1,035 | 1,128 | 1,199 | 0.570 | 0.603, 0.492, 0.626, 0.601, 0.613 | 183, 300, 0.585 | 63 / 19 |
| **The three changes after audit 37 (kept)** | 777 | 1,038 | 1,128 | 1,199 | 0.571 | 0.603, 0.492, 0.630, 0.597, 0.621 | 186, 300, 0.591 | 67 / 20 |
| The same, a named file first only for a section covering another term (not kept) | 774 | 1,034 | 1,129 | 1,198 | 0.570 | 0.599, 0.491, 0.629, 0.597, 0.621 | 183, 301, 0.585 | 63 / 13 |

Against the branch before audit 37: 4 replays better, 2 worse. The better ones were queries naming a decision or a spec by its number and the words of its stem, now named through parts the terms had dropped (`up`, a number) or kept whole (`start-up`), from 3, 4, 4 and 9 to rank 1. The worse ones (1 to 2, 5 to 6) are docs queries whose words, split on `-` and the like, now name another document by the parts of its stem, one of them through a word of one character; the cost of comparing parts with words rather than terms.

### 2026-12-04: audit 37's second look, weak parts and paths

**Context.** Comparing every part with every word of the query let a word of one character or a stop word anywhere in it name a file: `session token expiry 1-hour chapter` named `chapter-1.md`, `what to do when the cart is empty` named `to-do.md`, each before the section holding the whole query. And a term ending with `/` and a file's name named every file of that name: `docs\ops\index.md overview` answered `docs/api/index.md` first.

**Decision.** The rule above, as it now reads: a stem of several parts needs a strong part, and a weak part counts only beside the stem's part next to it in the query's words; a term naming a file by its path matches the path at a folder boundary (equal to it, ending with `/` and the path, or the end of the path after a `/`). The terms' `/` forms are made once per query.

**Evidence.** Replayed as above on a fresh copy of the user's index, state and repo list and a fresh frozen copy of the logs, the window ending 2026-12-04 00:30 UTC: 1,964 replays, 1,622 scored replay calls; each build in its own target folder, two runs of the `dev` build identical.

| Run | Rank 1 | Top 3 | Top 5 | Anywhere | MRR | Per repo | Docs: rank 1, top 5, MRR | Better / worse against `dev` |
|---|---|---|---|---|---|---|---|---|
| `dev` (ff218a1) | 793 | 1,052 | 1,144 | 1,215 | 0.578 | 0.611, 0.502, 0.634, 0.597, 0.625 | 188, 302, 0.593 | |
| **Weak parts and paths (kept)** | 793 | 1,052 | 1,144 | 1,215 | 0.578 | 0.611, 0.502, 0.634, 0.597, 0.625 | 188, 302, 0.593 | 1 / 0 |

One replay changed: a docs query holding a word joined to a one-character number, which had named a numbered document by that number, rose from 7 to 6. No other answer moved, so the gains of the note above are kept; a correctness fix, kept at equal figures.

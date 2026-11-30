# 0061: A hit in a file whose text holds every term scores 10 more; the file's coverage is not a comparison key

- **Date:** 2026-11-30
- **Status:** accepted; adds to the score of [0008](0008-locate-ranking-and-pointers.md) for two or more terms, and leaves the order by coverage of [0029](0029-multi-word-ranking.md) as it was

## Context

Of the misses of `beacon misses --ranking` ([0046](0046-ranking-score.md), [0056](0056-ranking-diagnostics.md)) that lost on "more terms covered", 39% are files whose text holds every term of the query, while their hit, a symbol, covers fewer terms than the hit ranked first (measured for [0059](0059-all-terms-but-one.md)). Hits are compared on the terms the hit covers (its name, parent, signature, doc, path, and a short symbol's own lines), not on what its file holds. The hypothesis tested here: compare hits on the coverage of their file (the hit's terms plus the file's text), or use it as the next key after the hit's coverage, without letting large files win just by containing every word (the lesson of 0029, where counting every symbol's body let long page components lead).

What "the file holds every term" means, as measured and as kept: the blob is among those the full-text table offers for every term of 3 or more characters (the trigram query stage 3 already runs, before its cut to 500), less those stage 3 read and found without one of them. No file is read for it beyond what stage 3 reads already, and nothing is stored. So beyond the 500 files read, a file is counted on the table's word, and the table offers files that hold every three-letter piece of a term without holding the term itself: in this project's own code files, about 1 in 5 of the files the table offered for pairs of common words of 4 or more letters lacked one of the two words (174 of 884 over 16 word pairs, measured by the audit of this change). The replays below ran with this behaviour, so their figures include it.

## Decision

- **With two or more terms, a hit in a file whose text holds every term of 3 or more characters gets +10** (`locate::ALL_TERMS_BONUS`), as much as one further term in a name's signature or doc. `fulltext::best_and_all` returns that set beside the 30 blobs stage 3 keeps; `locate` adds the bonus where it adds the place bonus.
- **The order of comparison is unchanged:** stage 1, then coverage (the hit's own, as before), then test code, then score (which now holds the bonus), then the ties. So the bonus only decides between hits of equal coverage, and lets a file holding every word pass a hit up to 9 points better scored (a name starting with a term, 60, over one containing it, 45, plus 8 for a path, say), not one 10 or more ahead.
- **One term:** no change (no coverage is counted, and nearly every name hit's file holds its one term).
- **No line cap:** capping by file size took the gain away (Evidence); large files holding every word are often the ones wanted.
- **Not adopted:** the file's coverage as a comparison key, before or after the hit's coverage, with or without caps on file size or on how many files hold every term; the coverage of the names of all the file's symbols, as a key or a tie-break.

## Evidence

`beacon misses --ranking --days 7 --json` on the user's logs, replayed against one copy of the user's index, state and repo list, release builds of `dev` (4ee46cd) and of the variant run back to back, since the window moves with the clock (the replays fell from 1,004 to 999 over the session). Figures are the replays' rank 1, top 3, top 5, anywhere and MRR; per repo (the user's five repos, repo A to E, as in 0059), MRR; "better / worse" counts the replays whose rank changed. Each variant is compared with the `dev` run beside it.

| Run | Replays | Rank 1 | Top 3 | Top 5 | Anywhere | MRR | Repos A, B, C, D, E | Better / worse |
|---|---|---|---|---|---|---|---|---|
| `dev` | 1,004 | 477 | 639 | 688 | 732 | 0.561 | 0.597, 0.517, 0.634, 0.585, 0.655 | |
| File holds every term: next key after coverage | 1,004 | 474 | 638 | 685 | 725 | 0.559 | 0.594, 0.517, 0.628, 0.579, 0.652 | 28 / 42 |
| File coverage in place of coverage (then the hit's) | 1,004 | 466 | 625 | 671 | 708 | 0.549 | 0.594, 0.505, 0.624, 0.577, 0.596 | 35 / 69 |
| File coverage, at most the hit's + 1 | 1,004 | 474 | 638 | 685 | 725 | 0.559 | the same as the next key (the two orders are equal) | 28 / 42 |
| `dev` | 1,003 | 478 | 639 | 688 | 732 | 0.562 | 0.597, 0.517, 0.639, 0.585, 0.655 | |
| Next key, files of at most 300 lines | 1,003 | 471 | 636 | 686 | 731 | 0.557 | 0.599, 0.510, 0.637, 0.578, 0.652 | 7 / 24 |
| Next key, only when at most 30 files hold every term | 1,003 | 475 | 638 | 686 | 725 | 0.560 | 0.594, 0.517, 0.634, 0.579, 0.652 | 27 / 41 |
| In place, files of at most 300 lines | 1,003 | 466 | 618 | 675 | 720 | 0.549 | 0.612, 0.498, 0.634, 0.567, 0.630 | 13 / 49 |
| In place, at most 30 files | 1,003 | 468 | 626 | 673 | 709 | 0.551 | 0.594, 0.507, 0.630, 0.577, 0.596 | 34 / 67 |
| In place, at most 10 files | 1,003 | 468 | 630 | 676 | 714 | 0.552 | 0.594, 0.509, 0.630, 0.581, 0.596 | 30 / 62 |
| In place, at most 30 files of at most 500 lines | 1,003 | 467 | 621 | 674 | 713 | 0.549 | 0.629, 0.499, 0.634, 0.565, 0.607 | 15 / 58 |
| `dev` | 1,003 | 478 | 639 | 688 | 732 | 0.562 | 0.597, 0.517, 0.639, 0.585, 0.655 | |
| File holds every term: after score, before the ties | 1,003 | 480 | 640 | 688 | 732 | 0.564 | 0.597, 0.517, 0.643, 0.589, 0.655 | 2 / 0 |
| Names of the file's symbols: next key after coverage | 1,003 | 472 | 639 | 687 | 723 | 0.559 | 0.608, 0.516, 0.627, 0.576, 0.655 | 26 / 46 |
| Names of the file's symbols in place of coverage | 1,003 | 472 | 629 | 676 | 706 | 0.553 | 0.588, 0.509, 0.630, 0.571, 0.655 | 32 / 68 |
| The same, files of at most 500 lines | 1,003 | 477 | 633 | 680 | 719 | 0.558 | 0.601, 0.513, 0.634, 0.577, 0.655 | 14 / 40 |
| Names as next key, files of at most 500 lines | 1,003 | 475 | 634 | 685 | 727 | 0.559 | 0.601, 0.514, 0.633, 0.580, 0.655 | 10 / 30 |
| `dev` | 1,001 | 477 | 638 | 687 | 731 | 0.563 | 0.597, 0.517, 0.639, 0.585, 0.655 | |
| Names after score | 1,001 | 476 | 637 | 687 | 728 | 0.562 | 0.606, 0.517, 0.634, 0.585, 0.655 | 7 / 11 |
| Every term, then names, after score | 1,001 | 478 | 638 | 687 | 728 | 0.564 | 0.606, 0.517, 0.637, 0.589, 0.655 | 9 / 11 |
| `dev` | 999 | 477 | 637 | 686 | 730 | 0.563 | 0.607, 0.517, 0.639, 0.585, 0.655 | |
| Scores in bands of 20, every term first within a band | 999 | 482 | 639 | 686 | 732 | 0.567 | 0.608, 0.519, 0.643, 0.595, 0.655 | 14 / 5 |
| Bonus +5 | 999 | 481 | 639 | 686 | 731 | 0.566 | 0.607, 0.518, 0.646, 0.589, 0.655 | 7 / 0 |
| **Bonus +10 (kept)** | 999 | 482 | 640 | 686 | 731 | 0.566 | 0.608, 0.518, 0.645, 0.595, 0.655 | 15 / 6 |
| Bonus +15 | 999 | 482 | 641 | 685 | 730 | 0.566 | 0.611, 0.519, 0.642, 0.595, 0.655 | 17 / 9 |
| Bonus +20 | 999 | 482 | 640 | 686 | 730 | 0.567 | 0.611, 0.519, 0.642, 0.595, 0.655 | 18 / 11 |
| Bonus +30 | 999 | 482 | 641 | 688 | 729 | 0.567 | 0.611, 0.520, 0.642, 0.595, 0.655 | 19 / 13 |
| Bonus +10, one-term queries too | 999 | 482 | 640 | 686 | 731 | 0.566 | the same as +10 | 15 / 6 |
| `dev` | 999 | 477 | 637 | 686 | 730 | 0.563 | 0.607, 0.517, 0.639, 0.585, 0.655 | |
| Bonus +10, files of at most 1,000 lines | 999 | 479 | 638 | 686 | 729 | 0.564 | 0.608, 0.518, 0.638, 0.589, 0.655 | 9 / 7 |
| Bonus +10, files of at most 400 lines | 999 | 478 | 637 | 686 | 730 | 0.563 | 0.607, 0.517, 0.639, 0.589, 0.655 | 8 / 7 |
| Bonus +50 | 999 | 481 | 642 | 686 | 727 | 0.566 | 0.603, 0.520, 0.639, 0.594, 0.655 | 24 / 27 |
| `dev` | 999 | 477 | 637 | 686 | 730 | 0.563 | 0.607, 0.517, 0.639, 0.585, 0.655 | |
| The change as committed | 999 | 482 | 640 | 686 | 731 | 0.566 | 0.608, 0.518, 0.645, 0.595, 0.655 | 15 / 6 |

- **As a comparison key, file coverage loses.** Lifting a file because its text holds every term lifts many files that are not the one wanted: in the replays that fell, the file wanted most often lacked one of the words (agents' queries of 5 to 10 words often carry one the file does not have), and files holding all of them came first. Caps on file size or on the number of such files cut both the gains and the losses; none made the key pay. The names of all of a file's symbols (known from stage 2 at no cost) did no better.
- **As a small score bonus, it pays.** Every bonus from 5 to 30 raised MRR and rank 1 with no repo down by more than 0.004; +50 started to cost repo A. Computed from the changed replays, MRR rose by 0.0024 (+5), 0.0032 (+10), 0.0031 (+15), 0.0034 (+20), 0.0035 (+30). +10 is kept: the full rank 1 gain, a unit the score already uses, and fewer losses than larger ones. +5, the one with no replay worse, gains less (MRR 0.0024, rank 1 +4).
- **The change as committed** (999 replays): rank 1 477 to 482, top 3 637 to 640, anywhere 730 to 731, MRR 0.563 to 0.566; repo C 0.639 to 0.645, repo D 0.585 to 0.595, the others within 0.001; queries of 2 words MRR 0.623 to 0.630, 4-5 words 0.527 to 0.533, 6 or more 0.504 to 0.507, 0-1 unchanged; misses below others 253 to 249, cut by the budget 84 to 83. With no kind asked, answers from another kind (tests, docs) stayed 54: the bonus reorders hits and adds none, so whether code found something, and so the fall-through, cannot change.
- **Speed** (release builds on Windows, `tests/speed.rs` `trace_of_locate_and_sync_on_10000_files`, the `dev` build and this one one after the other, times inside the daemon, the machine busy with another build): whole calls after the first 24 to 99 ms against 22 to 98 ms for `dev` (the first, 119 against 109 ms, carries the first call's start-up); `fulltext` 4.6 to 9.0 ms against 4.7 to 12.3 ms, `score` 0.5 to 13.6 ms against 0.6 to 13.2 ms. The set of blobs is the trigram query's result, which stage 3 already had; it costs a hash set of at most a few thousand ids. The 98 to 99 ms of `order status update` in both builds is the symbol lookups (59 to 63 ms) on a loaded machine, not this change. The replays of `beacon misses --ranking` took 29.2 s against 30.0 s.

## Consequences

- Among hits of equal coverage, the file whose text holds every word now tends to come first, which is most often the one a session opens next; a better-scored hit (a name equal to a term, 80, over one starting with it, 60) still wins.
- The hit's own coverage stays the first key after stage 1: the 39% of "more terms" misses whose files hold every word are mostly not moved, since the hit above covers more terms. What would move them is a better account of which symbol in such a file is about the query, not the file's words.
- A query whose rare word no file holds gives no bonus at all, and a file that misses one word gets none: the bonus is all or nothing, like stage 3's reads.
- `beacon misses --ranking` reports the bonus as part of the score (`first_by.score`).

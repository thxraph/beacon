# 0059: Rarity-weighted coverage, stems and "all terms but one" were measured on the real logs and not adopted

- **Date:** 2026-11-30
- **Status:** not adopted; [0008](0008-locate-ranking-and-pointers.md) and [0029](0029-multi-word-ranking.md) stand unchanged

## Context

A8 of the architecture review: the text stage keeps only files holding every term, which with 5 to 9 words (most queries) rarely holds, and then the answer falls back to names holding any one word. Every word weighs the same and words are not stemmed. It proposed three steps, each kept only if it raises the ranking score ([0046](0046-ranking-score.md)): (b) weigh the terms a hit covers by their rarity (first only to break ties of coverage, then generalised so that 3 rare terms can beat 4 common ones); (a) when fewer than 30 files hold every term, add files holding some of them, by the summed rarity of the terms they hold, files with every term still first; (c) a word of 5 or more letters ending in `s`, `es`, `ed` or `ing` also matches its stem.

What A7 ([0056](0056-ranking-diagnostics.md)) measured on the user's logs of the 7 days to 2026-11-30, 1,006 replays: MRR 0.563, rank 1 47.6%; of 527 misses 48.4% below others (70.9% of those ranked not first lost on more terms covered), 16.1% cut by the budget, 16.7% another kind, 8.3% some terms only, 8.0% no term, 2.5% hidden; the stem flag on 10.1%. Queries of 4 or more words ranked worse (rank 1 42.1% for 4-5 words, 40.4% for 6 or more, the largest group) than those of 0 or 1 (65.3%).

## Decision

None of A8's three steps is taken; `locate` is unchanged. The code of the best form was built and audited (audit 21) on a branch that was not merged and then deleted.

- **(b) Rarity in coverage: not taken.** No variant raised the score without a repo losing more than 0.01, and the churn was large for the gain (Evidence).
- **(c) Stems: not taken.** Rank 1 fell in every variant.
- **(a) Files holding some terms: not taken, even in its best form** (all terms but one, only when no file holds every term, at most 100 read and 30 kept). It raised MRR by 0.005 (0.564 to 0.569) with 19 replays better and 17 worse and one repo down 0.010, within noise, and audit 21 found two costs against that: a query with no kind asked would no longer fall through to a docs section holding every term when a code file held all terms but one, and on long queries the text stage roughly doubled, the whole call reaching about 100 ms on a 10,000-file repo, past decision [0024](0024-speed-of-the-hot-paths.md)'s budget, growing with every blob in the store.

## Evidence

`beacon misses --ranking --days 7` on the user's logs, replayed against one consistent copy of the user's index, state and repo list (the `dev` build of 22f01ad and the build under test run back to back, since the window moves with the clock; each step against the `dev` run next to it). Figures are rank 1, top 3, top 5, anywhere, MRR of the replays; per repo (the user's five repos, labelled A to E), MRR. "Better/worse" counts the replays whose rank changed.

**(b) Rarity in coverage** (weight of a term `ln(1 + N / df)`, `N` the blobs in scope, `df` the ones the full-text table offers for it; a term under 3 characters weighs as if every blob held it). `dev`, 1,010 replays: 481, 646, 694, 738, MRR 0.563 (repo A 0.607, repo B 0.521, repo C 0.636, repo D 0.585, repo E 0.655).

| Variant | Rank 1 | Top 3 | Top 5 | Anywhere | MRR | Repos losing more than 0.01 |
|---|---|---|---|---|---|---|
| Ties of coverage broken by rarity, before score | 484 | 635 | 689 | 733 | 0.563 | repo C 0.625, repo D 0.572 |
| Coverage by summed weight | 488 | 644 | 693 | 734 | 0.567 | repo E 0.633 (repo D 0.575) |
| Summed weight + 1 per term | 487 | 643 | 692 | 737 | 0.567 | repo C 0.622, repo D 0.575 |
| Summed weight + 3 per term | 486 | 636 | 692 | 736 | 0.565 | repo C 0.625, repo D 0.572 |
| Summed weight + 6 per term | 483 | 634 | 688 | 732 | 0.563 | repo C 0.625, repo D 0.572 |

Against a later `dev` run (1,004 replays, 478, 641, 689, 733, 0.563): the square root of the weight 482, 630, 686, 731, 0.565 (repo C 0.625, repo D 0.569); its square 482, 637, 680, 724, 0.564 (repo A 0.594, repo D 0.575, repo E 0.607). Summed weight changed 135 replays, 64 better and 71 worse: repo B, the largest, gained in every variant (MRR 0.521 to 0.533) and the four others lost, top 5 and anywhere fell. Rejected: no variant raises the score without a repo losing more than 0.01, and the churn is large for the gain. Of the 184 misses lost on more terms covered, 71 are files whose text holds every term of the query: their hit, a symbol, covers fewer terms than the hit above, so term weights cannot move them.

**(a) Files holding some of the terms.** `dev`, 1,004 replays: 478, 641, 689, 733, 0.563.

| Variant | Rank 1 | Top 3 | Top 5 | Anywhere | MRR | Better / worse |
|---|---|---|---|---|---|---|
| Fill to 30 when fewer hold every term, files holding 2 or more, most summed weight first | 460 | 619 | 676 | 728 | 0.547 | 49 / 118 |
| The same with coverage by summed weight | 461 | 616 | 669 | 720 | 0.547 | 75 / 133 |
| Fill to 30, files holding all terms but one | 469 | 634 | 687 | 731 | 0.557 | 36 / 87 |
| Fill to 30, files holding 3 or more | 464 | 621 | 676 | 728 | 0.550 | 47 / 111 |
| Only when 3 or fewer hold every term, all but one | 469 | 639 | 687 | 732 | 0.558 | 26 / 62 |
| Only when none holds every term, 2 or more | 475 | 643 | 694 | 735 | 0.563 | 22 / 31 |
| Only when none holds every term, all but one | 479 | 647 | 696 | 735 | 0.566 | 14 / 16 |
| The same reading 300 instead of 100 | 479 | 647 | 696 | 735 | 0.566 | 14 / 16 |

Files holding fewer terms bring in short symbols whose lines cover two or three of the words and push the file the session wanted down; the narrow form helps where the query names more than any one file holds. The best form (the last but one row, with a query's repeated words counted once) against `dev` run next to it, 1,003 replays: rank 1 479 to 480, top 3 641 to 652, top 5 689 to 700, anywhere 733 to 739, MRR 0.564 to 0.569; repo A 0.607 to 0.605, repo B 0.519 to 0.526, repo C 0.640 to 0.653, repo D 0.585 to 0.575, repo E 0.655 to 0.655; 36 replays changed, 19 better and 17 worse; misses with some terms only 44 to 39; queries of 4-5 words MRR 0.522 to 0.537, of 6 or more 0.506 to 0.511. repo D's fall is 4 replays of 125 (two from rank 1 to 2 or 3, one from 19 to missing, one from 4 to 6), at the limit of what was taken as noise. Combining it with coverage by summed weight gave 483, 642, 690, 732, 0.567, with repo D 0.569 and repo E 0.609: rejected with (b).

**(c) Stems.** `dev`, 1,001 replays: 477, 639, 687, 731, 0.562. The simple rule (`ing`, `es`, `ed`, `s` stripped from a word of 5 or more letters when 3 or more remain; a stem is a part of its word, so matching it matches the word too) in code and tests: 470, 638, 694, 727, 0.559; with docs too: 472, 644, 699, 730, 0.563. A careful rule (`es` only after `s`, `x`, `z`, `ch` or `sh`, no word ending in `ss`, at least 4 letters left, so `files` gives `file` and not `fil`, `string` stays): 471, 638, 695, 727, 0.560; with docs 472, 644, 697, 728, 0.562. Rejected: rank 1 falls in every variant (by 5 to 7) and MRR does not rise; top 5 rises by 7 to 12. A stem matches more files for every word that has one, and the extra matches outrank the file wanted more often than they find it.

**Speed** (release builds on Windows, `tests/speed.rs` `trace_of_locate_and_sync_on_10000_files`, times inside the daemon). The ten existing queries are unchanged within noise (whole calls 23 to 111 ms against 36 to 164 ms for `dev` in the run beside it, the difference being the machine). The added query `render save update`, whose three words no file holds together, now reads 100 of the 1,400 files holding two: `fulltext` 2.9 ms to 11.8 ms, the whole call 81 ms and 73 ms, within the 35 to 85 ms of decision [0024](0024-speed-of-the-hot-paths.md) for several words. The replays of `beacon misses --ranking` took 32.1 s and 32.4 s.

The worst case, measured by audit 21 (release build on Windows, generated TypeScript repos of 41-line files, times inside the daemon from the trace): a 9-word query of 8 words every file holds plus one no file holds, so the fallback offers every file. The text stage (`fulltext`) took 33 ms against 18 ms for the same words without the absent one (which reads the 500 files holding all of them) on 10,000 files; 65 ms against 38 ms on the same 10,000 files when the store also held 20,000 blobs of another repo; 95 ms against 40 ms on 30,000 files. The whole call took about 100 ms on 10,000 files (symbol lookups about 55 ms of it), past decision [0024](0024-speed-of-the-hot-paths.md)'s 35 to 85 ms for several words. Each per-term query costs about 10 to 12 ms per 30,000 blobs holding the term, and the full-text table is store-wide: the cost grows with every blob in the store (every tracked repo), not only with the scope.

## Consequences

- The misses lost on more terms covered are mostly not about which words are rare: 39% of them hold every word in their text and lose because coverage is counted per hit (a symbol), and the 0029 rule keeps long symbols from taking their bodies' words. That, not word weights, stems or more candidates, is the next lever for queries of 4 or more words; it is tried as its own measured experiment (decision 0061).
- The stem flag of `beacon misses --ranking` keeps counting the misses a stem would match, as a diagnostic.
- Any later ranking change is measured the same way: `beacon misses --ranking` replayed against one copy of the index, a `dev` build run back to back, kept only if overall MRR and rank 1 rise and no repo loses more than 0.01.

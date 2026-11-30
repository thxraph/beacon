# 0056: `beacon misses --ranking` says why the file touched next was not first

- **Date:** 2026-11-30
- **Status:** accepted; extends [0046](0046-ranking-score.md)

## Context

The ranking score ([0046](0046-ranking-score.md)) says how often `locate` ranked the file a session went on to touch, not why it did not. On the user's logs of the 7 days to 2026-11-30: 1,350 scored calls, rank 1 45.8%, top 5 63.9%, top 10 72.6%, MRR 0.553, and the replay with that day's build the same (0.542 against 0.542). 28% of the calls did not have the file in their top 10, and of 39 `locate` calls followed straight away by another, the first answer held the file in its top 5 in 2 or 3. "Nothing found" is rare (2.2% in the architecture review): most misses are wrong files.

The next ranking change, A8 of the architecture review (per-term candidates, rarer words weigh more, simple stems), needs a measure that says which misses it can move. Its steps act on different stages: per-term candidates on files that hold some of the terms but not all (today the text stage needs every term in one file); rarity on the order of files that are already candidates; stems on files that hold a word's stem only. A miss of a file that is hidden, of another kind or not in the replayed worktree is none of these.

The replay already runs this build's `locate` on the read-only index, so the same stages can be asked where the file stood, without the logged answers (which came from older builds and cannot be asked).

## Decision

- **Each replayed call or batch whose replay does not rank the file touched next first gets one reason**, from this build's stages on the same read-only index, in one read transaction (as the replay): below others; cut by the budget; the text stage's cap (its text holds every term of 3 or more characters, no name or path holds one, and the stage kept others); some terms only; no term; another kind; hidden (profile, not indexed, outside the module asked); not in the view of the worktree replayed. The reasons are in that order, the closest first, and a batch keeps the closest of its calls'. A flag beside it: a term of 5 or more letters ending in `s`, `es`, `ed` or `ing` the file lacks, but holds without the ending (A8's simple stems).
- **For a ranked code or test file, the part the first file won on**, in the order `locate` compares hits: stage 1 (exact name), terms covered, not test code, score, else a tie; the JSON counts every file above it this way. This splits ordering misses into those rarity could move (equal terms) and those it cannot (an exact name above). Docs answers are ranked by another code path (`docs.rs`) and are not split.
- **How the stages are asked.** `locate.rs` keeps its ranking in one function that returns the scope and the sorted hits before the budget's cut (`ranked_hits`); `ranked` formats and cuts them as before, and `placed` gives `beacon misses --ranking` each file at its first hit with its stage, terms covered, test flag and score. That is the only addition to `locate.rs`; the text stage's read limit (`fulltext::READ_MAX`) became `pub(crate)` so the reason can say whether a file was beyond it. Docs are ranked again through `docs::locate` with an unlimited budget. With no kind asked, the reason follows `locate`'s fall-through (code, then tests, then docs) to know which kind answered.
- **Output.** The text adds a table of reasons per repo, a table of what the first file won on, and tables by number of words (`locate`'s terms, in buckets 0-1, 2, 3, 4-5, 6+) and by kind asked, each with rank 1, MRR and the reasons. The JSON adds `reasons` to each repo's figures and the total, `by_words`, `by_kind`, and `diagnoses`, one per miss with the call's input, the file, its rank before and after the cut, what ranked above it, the terms it lacks, the stem flag and the text stage's counts. Still no file written, no daemon, no ledger row.
- **Not done:** reasons for the logged answers (they came from older builds); a reason for misses in worktrees not replayed (gone or not indexed); a finer split of the text stage's cap than "read or not". Each would add code for a figure A8 does not need.

## Consequences

- A8's steps can each be measured against the bucket they target: per-term candidates against "some terms only" (and the cap), rarity against "below others" and "cut by the budget" won on terms or a tie, stems against the stem flag. A step that moves no miss out of its bucket did not work, whatever MRR did.
- The reasons roughly double the time of the replays that miss: each ranks the query again without the cut and reads the file's text. `replay_ms` covers both.
- "Below others" and "cut by the budget" depend on the budget the call asked for: a call with a small budget can have the file second in the ranking and still miss it.
- The reasons describe the index as last synced. "Not in view" mostly means the worktree changed since the call (the file was added or deleted), not a ranking fault, and should be left out when judging a ranking change.
- `locate.rs` now has `ranked_hits` between the scope and the format: a change to the stages or the order shows in both the answer and the reasons, so the two cannot drift.

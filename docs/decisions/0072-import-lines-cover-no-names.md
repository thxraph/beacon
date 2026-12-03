# 0072: A text hit on an import or re-export line covers no term through the names it lists

- **Date:** 2026-12-03
- **Status:** accepted; changes the coverage of a text hit outside every symbol ([0008](0008-locate-ranking-and-pointers.md), [0029](0029-multi-word-ranking.md))

## Context

A replay of 14 days of logged `locate` calls (`beacon misses --ranking`, [0046](0046-ranking-score.md), [0056](0056-ranking-diagnostics.md)) put monorepo, a large TypeScript repo, at MRR 0.474 against 0.58 to 0.61 for the other repos. Most of its misses were "below others", and most of those lost on "more terms covered". Among the identifier-led queries looked at by hand, about half had an import or re-export line first: a text hit on a line outside every symbol counts every query term on the line toward coverage, so a line importing two of the names asked for covers two terms while each definition covers one, and the line wins. Several queries had four import lines in their first five. Many of those lines were continuation lines of a multi-line import (one name per line), so a test for a leading `import` would not find them.

## Decision

- **A text hit on a line outside every symbol that belongs to an import or re-export statement covers terms only through its path.** It stays in the answer at its score (25), with the line shown as before; its names no longer count toward coverage. Other text hits, and hits on a symbol's lines, are unchanged.
- **Which lines belong to such a statement** (`locate::import_heads` and `locate::import_lines`, at query time, from the file's text; nothing more stored, no index format change): a statement starts on a line that starts, after its indentation, with a head of the file's language, chosen by its extension as the comment marks are: `import `, `import{`, `export {`, `export{`, `export *`, `export type {`, `export type{` in JavaScript and TypeScript; `import `, `from ` in Python; `use `, `pub use `, `pub(crate) use `, `pub(super) use ` in Rust; `use ` in PHP; `import ` in Go and Java; none in any other language, whose files are not scanned. A statement goes on while it has brackets (`{`, `(`, `[`) open or its line ends with `\`, so every name of a multi-line import is in it; a blank line ends it. The scan runs once per file read by the text stage, only with two or more terms (coverage is not counted for one) and only when a matching line lies outside every symbol (audit 37, below).
- **Not adopted: such a line is no hit at all** (variant 1′, below). It gave the same figures; keeping the line costs nothing and still points at the importing file when nothing else does.
- **Not used: the blob's `uses` row.** Its imported names say which identifiers a line may hold, but not which lines are an import's (`} from './x'`, a call whose arguments are all imported names), and it costs one more read per file.

## Evidence

`beacon misses --ranking --days 14 --json` on the user's logs, replayed against one consistent copy of the user's index, state and repo list (SQLite's online backup, read-only), with the logs of the last 15 days copied once and the window's end fixed, so every run read the same calls: 1,879 replays, 1,543 scored replay calls. The variants were switched on one by one in one build; with all switched off it gave figures identical to the `dev` build (7a1343a), and two runs of it were identical. Figures: rank 1, top 3, top 5, anywhere, MRR; per repo, MRR; "better / worse" counts replays whose rank changed.

| Run | Rank 1 | Top 3 | Top 5 | Anywhere | MRR | dashboard, monorepo, beacon, planapp, kioskapp | Better / worse |
|---|---|---|---|---|---|---|---|
| `dev` | 699 | 968 | 1,065 | 1,140 | 0.551 | 0.581, 0.474, 0.610, 0.589, 0.597 | |
| **Import lines cover through their path only (kept)** | 711 | 976 | 1,069 | 1,139 | 0.556 | 0.581, 0.486, 0.610, 0.599, 0.603 | 22 / 2 |
| Import lines are no hit (1′) | 711 | 976 | 1,069 | 1,139 | 0.556 | the same | 22 / 2 |

- monorepo's rank 1 went from 222 to 232 of 592; the misses below others from 441 to 428, those lost on more terms covered (`first_by.terms`) from 267 to 255. Docs answers did not change.
- Of the 22 replays that rose, most were queries naming several identifiers whose definitions now come before the lines importing them (3 → 1, 5 → 1, 7 → 1, 10 → 1). The 2 that fell were queries whose file wanted was the one importing the names (a route file importing the helpers asked about, a page importing the components asked about): its import line had been its best hit, and its symbols cover fewer terms, so it fell past the budget. Those are real losses, the price of not counting the names an import lists.
- **Speed** (`tests/it/speed.rs` `trace_of_locate_and_sync_on_10000_files`, release builds on Windows, times inside the daemon, `dev` and the change alternated twice each on a busy machine): the `text` lap, where the scan runs, took 0.1 to 2.8 ms and 0.2 to 2.9 ms for `dev`, 0.3 to 2.7 ms and 0.4 to 2.4 ms with the change, for the ten queries; whole calls after the first 23 to 354 ms against 31 to 223 ms, the spread being the machine (the `fulltext` lap of one query ranged from 4.5 to 163 ms between runs of one build). The scan is one pass over the lines of a file the text stage read (at most 30), and runs only when a matching line lies outside every symbol.

## Consequences

- With several identifiers in a query, their definitions rank before the files importing them; a query that names what one file imports no longer finds that file by its import lines, only by its symbols, its text elsewhere or its path.
- A line outside every symbol that starts like an import of its file's language covers through its path only; the brackets rule can run past a statement whose brackets do not balance (a bracket in a comment on the line, say), up to the next blank line.
- The time of the text stage grows by one pass over the lines of a file that has a matching line outside every symbol.

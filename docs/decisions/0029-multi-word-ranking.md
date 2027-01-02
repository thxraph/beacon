# 0029: Question words are dropped from multi-word queries, a short symbol's own lines count toward coverage, and docs sections whose headings cover more terms rank first

- **Date:** 2026-11-14
- **Status:** accepted; changes the ranking rule of [0008](0008-locate-ranking-and-pointers.md) for two or more terms, and the order of `locate --kind docs`

## Context

With two or more words, `locate` ranks by coverage first: how many distinct terms occur in a hit's own text (name, parent, signature, doc) or its path (decision 0008). On a real TypeScript repo of about 10,000 files two weaknesses showed:

- A short function whose body is about the query, but whose name is not, ranked low. It covered one word through its path and sank under constants and types that merely had one word in their names.
- `locate --kind docs` ranked a 1,645-line section of an architecture document third for a two-word query. It covered both words through its lines and its text score (more matching lines, more score) tied with short sections whose heading held one of the words; the tie went to its shorter path.

An earlier attempt counted body words for every symbol. Long page components and classes contain every word, so they won everything.

## Decision

- **Each word's ends are cleaned first.** Characters other than letters, digits, `_` and `$` are stripped from the start and end of each word, then a possessive `'s` or `’s`: `handled?`, `(expiry)`, `"budget"` and `invitation's` become bare words; `Cart.total`, `user_id` and `foo-bar` keep their inner characters. Stage 1 compares the query as typed and, for a one-word query, also with its ends cleaned, so `budgetStop?` still finds `budgetStop` first.
  - 2026-11-14 (audit D3): the docs layer's exact-heading score (100) now compares the same way; `Installation?` had scored the heading `Installation` 80.
- **In a question, `is` and `in` are dropped too.** When the first word is where, what, which, who, how, why or when, `is` and `in` go like the list words (still only if another term remains). Outside a question they stay terms, so `is archived` and `in progress` still find `isArchived` and `inProgress`.
- **Question and function words are dropped.** Where the query is split into terms (`locate::scope`, so code, tests and docs alike), these words are left out when another term remains: where, what, which, who, how, why, when, are, was, does, do, the, an, of, on, to, for, and, or, with, that, this, it, be. A query of only such words keeps them all; a one-term query is never changed; stage 1 still compares the whole query as typed. There is no profile setting.
- **`get`, `gets`, `is` and `in` are not on the list.** They start identifiers. On the real repo, dropping them made `get user` lose `getUserId`, `get settings` lose the `get…Settings` functions, `is archived` lose `isArchivedPrincipal` and `in progress` lose `inProgress`. `do`, `for`, `to`, `on` and `with` were checked the same way: `do not disturb`, `user for company` and `to json` got better (the dropped word had matched names like `DocCell`, `holdOrderFor`, `toolSetDigest`), and `on click` and `with retry` stayed the same.
- **Code: a short symbol's own lines count.** With two or more terms, a symbol in one of the 30 files the text stage reads also covers the terms on its own lines: the lines whose smallest enclosing symbol it is, the same lines the text stage already points at it. This holds only when the symbol is at most 40 lines, is not a `const` holding a value, and already covers a term by its own text or path. A class therefore does not take its methods' words, and a table of rows does not take words from rows about other things.
- **Code: the text stage keeps the hits that cover most.** Each read file still gives at most 3 text hits. With two or more terms they are now chosen by coverage first (the same count as above, path included), then score; before, by score alone.
- **Docs: headings break coverage ties.** Sections still sort by the number of distinct terms in their trail, path and matching lines. Among equals, the section whose trail covers more terms now comes first, then score as before.
- **No change** for a query of one term (no coverage is counted), for stage 1, for `fulltext::best`, or for which files are read beyond what the terms select.

## Evidence

19 real queries, each as `locate`, and four also as `locate --kind docs`: 23 answers, judged on their first ten pointers by reading them.

- **Better: 5.** Two-word code queries lost module-registration constants and an unrelated method named like one word, and gained the row type and the functions that actually decide the thing asked about (for example the two functions that decide and fire a budget stop). The 1,645-line docs section left the answer.
- **Worse: 2.** For `manifest requires`, test-harness interfaces with a `requires` field pushed the kernel's own requires check out of the first ten. For a natural-language query, a function whose SQL says `WHERE` and names the `agents` table came first, because question words counted as terms; dropping them (below) fixed that row.
- **Same: 16.** Six byte-identical (including the single identifier), five with the same first ten, five with changes that neither helped nor hurt.
- **Stop words, after the rules above:** of the same 23 answers, 3 changed and all 3 got better: the two answers for `how are invitations expired` now point at the invitation expiry code and docs instead of unrelated sections matched by `how` and `are`, and `where is the agent budget enforced` now leads with budgets being enforced rather than agent provisioning. Of 8 new question-phrased answers, 4 got better (the expiry section of the invitation spec, the rate limiter, the budget stop functions, the upload size limits) and 4 stayed the same. The cost is a filter on a handful of words.
- **Clean ends and question `is`/`in`, after the rules above:** 23 answers plus 10 question queries; 8 answers changed, 5 better, 3 the same, none worse. The question an agent was really given, `where is an invitation's expiry handled?`, had led with an unrelated `expiry` method, decision-lane expiry code and `is…` names; it now leads with the invitation expiry constant and tick and answers exactly like `invitation expiry handled`. `how does the budget stop work?` lost `.stop()` methods of unrelated streams (the term had been `work?`) and gained the budget threshold code. `where is the agent budget enforced` now leads with agent budget constants. `handled` is still a term matched as a substring: `invitation expiry handled` keeps module-registration constants in places 4 to 10 that `invitation expiry` fills with the invitation row type and expiry comments, because the text stage then reads only files that also hold `handled`. There is no stemming.
- **Time:** the text phase costs about 1.3 ms more per call (8.3 to 8.7 ms before, 9.7 to 9.9 ms after, mean over 38 calls); whole calls were 62 to 64 ms before and after, within the noise.

## Tried and dropped

- **Body words for every short symbol, `const` tables included:** constants listing flags, activity rows or file fixtures came first for queries whose words sat in unrelated rows.
- **No anchor (body words may give a symbol its first term):** an interface whose comment mentioned "feature flag" came first for that query, and one mentioning "share" and "link" in passing for another.
- **A limit of 25 lines** lost a 36-line upload route that checks the file size limit; **80 lines** let a 60-line context builder lead an unrelated query. 40 sits between.
- **Body terms over the whole range** (nested symbols included): a short class took its methods' words and ranked beside the method itself.
- **Leaving the text stage's per-file choice by score:** the module-registration constants and import lines came back, and the budget-stop functions dropped out.
- **Ordering `fulltext::best` by density** (matching lines per line) instead of count: the first ten of three of the four docs answers did not change, and the fourth changed among equally poor sections. The heading tie-break alone fixes the long section, so `best` is unchanged.
- **The path in the docs tie-break:** three copies of one hand-off section came in for `session handoff` because their folder is named `handoffs`.

## Consequences

- A short function, method, interface or SQL table that is about the query can now rank with symbols named after it, without new reads.
- A query naming an identifier that starts with a listed word loses that word: `where clause` no longer finds `…WhereClause`, `when ready` no longer finds `whenReady`, `for each` finds `each` helpers rather than `FOREACH`. `where` and `when` stay on the list anyway, because questions starting with them are the input the routing rule asks for. Typing the identifier as one word (`whereClause`) avoids it.
- A verb such as `handled` or `enforced` stays a term and narrows the text stage to files that hold it; no stemming and no verb list.
- Ties between a name hit and a text hit at equal coverage still go by score, so a symbol named after one term beats a text hit with the same coverage.

## 2026-11-20: a term of two letters or digits counts only as a whole word

**Context.** Every term was matched as a lower-case substring, in names, signatures, docs, paths, lines and headings. A word of two characters matches inside many unrelated words: `hr` in `three`, `through` and `chrome`, `s1` in `class1`, `ui` in `build` and `guide`. Docs sections sort first by the number of terms they cover, so a docs query naming a spec by a two-letter word and stage ids (`S1`, `S9`) gave every generic spec section extra covered terms and ranked them above the spec file whose path held all the words.

**Decision.** A term of at most two characters, all letters or digits (`locate::SHORT_WORD`), counts only when it starts and ends at a word edge of the text it is looked for in (`locate::holds`). An edge is either end of the text, a character other than a letter or digit, a letter beside a digit, a lower-case letter before a capital (`hrModule`), or the last capital of a run before a lower-case letter (`HRModule`). So `hr` is in `hr-module`, `HR`, `hrModule` and `the hr spec`, not in `three` or `hrs`; `s1` is in `S1`, `s1-spec`, `stageS1` and `S1b`, not in `class1` or `S10`; `id` is in `userId` and `user_id`, not in `uuid` or `identity`. The rule applies everywhere a term counts: stage 2's name match and its further terms, the path stage and the +8 path bonus (also in the hook's read note), coverage (own text and path), the text stage's line masks and `fulltext::best` (no change at two characters, since only terms of 3 or more go there), the docs layer's headings, paths and lines, and a module picked by its name or summary. The database lookups that fetch candidates (`LIKE`, the trigram table) are unchanged; the rule decides what counts. Longer terms, and terms holding another character (`_x`), match anywhere as before. Case is compared on the text as written, so camel-case edges are seen.

**Evidence** (`beacon misses --ranking`, the "replay now" rows, the `dev` build and this one run back to back on the same logs and index; a build with the rule switched off gave figures identical to `dev`):

| Window | Repo | Calls | Rank 1 | Top 3 | Top 5 | Anywhere | MRR |
|---|---|---|---|---|---|---|---|
| 7 days | dashboard | 80 | 26 → 26 | 37 → 37 | 39 → 39 | 41 → 41 | 0.391 → 0.391 |
| 7 days | monorepo | 436 | 161 → 162 | 224 → 224 | 240 → 239 | 251 → 250 | 0.444 → 0.445 |
| 7 days | beacon | 229 | 110 → 111 | 153 → 153 | 163 → 163 | 176 → 176 | 0.585 → 0.587 |
| 7 days | kioskapp | 100 | 37 → 37 | 50 → 51 | 55 → 55 | 58 → 58 | 0.442 → 0.445 |
| 7 days | Total | 845 | 334 → 336 | 464 → 465 | 497 → 496 | 526 → 525 | 0.477 → 0.478 |
| 3 days | dashboard | 66 | 21 → 21 | 28 → 28 | 30 → 30 | 32 → 32 | 0.375 → 0.375 |
| 3 days | monorepo | 416 | 154 → 155 | 214 → 214 | 230 → 229 | 240 → 239 | 0.446 → 0.447 |
| 3 days | beacon | 192 | 94 → 95 | 132 → 132 | 140 → 140 | 150 → 150 | 0.598 → 0.601 |
| 3 days | kioskapp | 60 | 23 → 23 | 30 → 30 | 32 → 32 | 33 → 33 | 0.446 → 0.446 |
| 3 days | Total | 734 | 292 → 294 | 404 → 404 | 432 → 431 | 455 → 454 | 0.479 → 0.480 |

Call by call over the 7 days, 7 of 845 replays changed rank: 5 better (the docs query above went from rank 2 to 1; another docs query whose file had been missing came in at 6; two code queries rose 2 → 1 and 5 → 2; a docs query 3 → 2) and 2 worse (two code queries, 5 → missing and 6 → missing, whose file touched next had been lifted by `no` or `in` matching inside other words). Spot checks on this repo: `locate --kind docs hr` had answered 47 sections, none holding `hr` as a word (`three`, `through`, `threads`), and now answers nothing; `locate ui` no longer brings `Graph.build` (`build`) and shows the page's assets instead.

**Tried: three characters.** The same rule for terms of up to 3 characters (the text stage then also needs the edge for 3-character terms): 7 days, total rank 1 341, top 3 467, top 5 495, anywhere 523, MRR 0.481; 3 days 298, 406, 430, 453, 0.483. Rank 1 and MRR rise more than with two, but top 5 and anywhere fall further, dashboard loses one call from its top 3, top 5 and answers (MRR 0.391 → 0.387) and kioskapp one from its top 5; 26 replays changed rather than 7, 6 of them to missing. Three-letter words are often real words whose plural or longer form the query wants (`row` and `rows`, `tab` and `tabs`, `log` and `logs`, `doc` and `docs`), which substring matching finds and the edge rule would lose. Two is kept; three is a candidate to measure again on more logs.

**Consequences.** A two-letter word no longer matches longer words it starts: `id` does not find `identity`, `hr` does not find `hrs`, `ui` does not find `uikit` (but finds `UIKit` and `uiState`). Typing the longer word avoids it.

## 2026-11-20 (eighth audit S1, S2): scripts without case, the final sigma, plural acronyms

- **S1, scripts without case.** Chinese, Japanese and Korean letters count as letters but have no case, and these scripts write words without spaces, so the edge rule found no edge inside running text: `用户` was not in `用户管理`, `모듈` not in `모듈은`, and `hr` not in `hr模块` (all three matched before the rule). Now the whole-word rule applies only to a term whose characters are all cased letters (lower case, as terms are) or digits; any other two-character term matches anywhere as before. A cased letter beside a letter without case is an edge, so `hr` is in `hr模块` and `模块hr`. Cyrillic and Greek have case and keep the rule (`то` is not in `потом`).
- **S1, final sigma.** `str::to_lowercase` gives a word-final `Σ` as `ς`, while the window compared `char::to_lowercase` (`σ`), so the term `ος` (from the query `ΟΣ`) was not in `ΟΣ`. The comparison now takes `ς` and `σ` as equal.
- **S2, plural acronyms.** The edge "before the last capital of a run followed by a lower-case letter" split a plural `s` off the acronym before it: `ds` was in `getUserIDs`, `is` in `APIs` and `UIs list`, `rs` in `PRs`, `ls` in `URLs`, while `id` was not in `IDs`. When the lower-case run after that capital is a single `s` ending the word (no lower-case letter after it), the edge is before the `s` instead: `id` is in `IDs`, `pr` in `PRs`, `ui` in `UIs`, and `ds`, `is`, `rs`, `ls` are in none of them. `HRModule`, `UIKit`, `IOParser`, `UIState` and `IDsList` split as before.
- **Evidence.** `beacon misses --ranking --days 7` on the user's logs, the `dev` build (d030c3a) and this one back to back: the JSON is identical but for the times (854 replays; total replay MRR 0.536, rank 1 334 of 746, in both). The logged queries hold no term these cases touch; the change is for correctness, not the score. ASCII terms of two characters other than the plural case, and every term of three or more characters, behave as before.

## 2026-11-24: the comment lines above a symbol count for it

**Context.** Doc comments are not part of a symbol's range (the indexer keeps their first line as its doc), so a matching line in them was a text hit outside any symbol: answers held `src/hint.rs:707-707  /// that goes ahead after a held-back whole read, ...` instead of the function the comment describes, and a long comment gave several such lines.

**Decision.** At query time, nothing more stored. A symbol's comment lines are the unbroken run of comment lines ending on the line before it, at most 30 (`DOC_LINES`); a comment line starts, after its indentation, with `//`, `/*` or `*` (Rust, TypeScript, JavaScript), those or `#` (PHP), `#` (Python, Shell) or `--` (SQL). In the text stage a matching line in that run counts for the symbol (as one of its matching lines, and its terms as the symbol's own text for coverage, whatever its length or kind) when the symbol is inside the line's smallest enclosing symbol, if any, so a method's comment inside its class counts for the method. A blank line ends the run, so a comment that stands apart stays a line of its own. Python docstrings are inside the function already, so `"""` is not a comment line here.

**Evidence.** On the synthetic replay of decision [0008](0008-locate-ranking-and-pointers.md) (2026-11-24): `session dedup` went from rank 3 to 1 (the comment lines of `src/mcp.rs` and `src/served.rs` now name their symbols), `cargo test module filter` from 2 to 1; no query ranked lower.

- Audit 14 N6: the cap of 30 lines limited the distance from a line to the symbol, so the last 30 lines of a 40-line licence counted for the function below it. The whole run must now be at most 30 lines; a longer one counts for no symbol.

## 2027-01-01: test support that imitates code ranks aside

**Context.** In a repo with a server, a TypeScript front end and test mocks, a search in words about something on a page put mocks and page objects above the page's own code, so the agent had to search again. They are kind `code` (no `tests/` folder, no `.test.` name) and repeat the page's words in longer names and comments.

**Decision.** In a code query of two or more terms that is no qualified name, a hit that is no exact name and lies in test support (`filekind::test_support`: a folder `mocks`, `__mocks__`, `fixtures`, `__fixtures__`, `test-utils`, `test-support`, `e2e` or `cypress`, or a name such as `cart.mock.ts`) counts one term less and comes after the other hits of equal coverage, as inline test code does. Not when:

- the query asks for support: a term starts with `mock`, `fake`, `stub`, `fixture`, `test`, `e2e` or `cypress`, or it says `page object(s)`;
- the hit is a symbol whose name the query holds as an identifier (an inner capital or a `_`): `renderWithProviders theme`;
- it covers more terms than every hit outside such folders: then those folders hold the product's code (sports `fixtures/`, end-to-end encryption in `e2e/`) or the one thing the query is about. Chosen over "most of the repo's code lies there", which a feature folder named `fixtures` never reaches.

One-word queries and exact and qualified names rank as before. No option. Measured on an invented TypeScript shop with mocks and page objects: of 15 queries 7 moved up and none down, first places 8 before and 10 after (`tests/it/shop_ranks.rs` holds small cases of it); 20 queries on Beacon's own repo kept their answers.

**Tried: ranking the side the query does not name aside** (`page` or `button` against `server` or `endpoint`, by file extension). It is out: one `.py` or `.html` file switched it on, it sorted before the score, so Rust inline tests passed product code and stylesheet lines came above code, and nothing showed it helps on real repos.

**Limits.** Product code in such a folder is still demoted when code elsewhere covers the query as well. A mock that covers more terms than all code outside stays where it was.

## 2026-11-30: still no stems, terms still weigh the same (decision 0059)

Stems, rarity-weighted coverage and reading the files holding all terms but one were measured on the ranking score and not adopted ([0059](0059-all-terms-but-one.md)); this decision stands as it is.

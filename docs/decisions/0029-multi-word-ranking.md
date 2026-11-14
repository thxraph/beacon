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

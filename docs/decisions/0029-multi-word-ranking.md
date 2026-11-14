# 0029: A short symbol's own lines count toward coverage, and docs sections whose headings cover more terms rank first

- **Date:** 2026-11-14
- **Status:** accepted; changes the ranking rule of [0008](0008-locate-ranking-and-pointers.md) for two or more terms, and the order of `locate --kind docs`

## Context

With two or more words, `locate` ranks by coverage first: how many distinct terms occur in a hit's own text (name, parent, signature, doc) or its path (decision 0008). On a real TypeScript repo of about 10,000 files two weaknesses showed:

- A short function whose body is about the query, but whose name is not, ranked low. It covered one word through its path and sank under constants and types that merely had one word in their names.
- `locate --kind docs` ranked a 1,645-line section of an architecture document third for a two-word query. It covered both words through its lines and its text score (more matching lines, more score) tied with short sections whose heading held one of the words; the tie went to its shorter path.

An earlier attempt counted body words for every symbol. Long page components and classes contain every word, so they won everything.

## Decision

- **Code: a short symbol's own lines count.** With two or more terms, a symbol in one of the 30 files the text stage reads also covers the terms on its own lines: the lines whose smallest enclosing symbol it is, the same lines the text stage already points at it. This holds only when the symbol is at most 40 lines, is not a `const` holding a value, and already covers a term by its own text or path. A class therefore does not take its methods' words, and a table of rows does not take words from rows about other things.
- **Code: the text stage keeps the hits that cover most.** Each read file still gives at most 3 text hits. With two or more terms they are now chosen by coverage first (the same count as above, path included), then score; before, by score alone.
- **Docs: headings break coverage ties.** Sections still sort by the number of distinct terms in their trail, path and matching lines. Among equals, the section whose trail covers more terms now comes first, then score as before.
- **No change** for a query of one term (no coverage is counted), for stage 1, for `fulltext::best`, or for which files are read.

## Evidence

19 real queries, each as `locate`, and four also as `locate --kind docs`: 23 answers, judged on their first ten pointers by reading them.

- **Better: 5.** Two-word code queries lost module-registration constants and an unrelated method named like one word, and gained the row type and the functions that actually decide the thing asked about (for example the two functions that decide and fire a budget stop). The 1,645-line docs section left the answer.
- **Worse: 2.** For `manifest requires`, test-harness interfaces with a `requires` field pushed the kernel's own requires check out of the first ten. For a natural-language query, a function whose SQL says `WHERE` and names the `agents` table came first: stop words (`where`, `is`, `the`) count as terms.
- **Same: 16.** Six byte-identical (including the single identifier), five with the same first ten, five with changes that neither helped nor hurt.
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
- Natural-language queries remain weak: words like `how`, `are`, `where` and `the` are terms, match nearly every body, and also decide which files the text stage reads. Dropping such words is the next thing to try.
- Ties between a name hit and a text hit at equal coverage still go by score, so a symbol named after one term beats a text hit with the same coverage.

# 0011: Markdown is split into sections by line, and docs text joins the trigram table

- **Date:** 2026-11-14
- **Status:** accepted

## Context

Wave 2.2 adds the docs layer: `locate --kind docs` must point an agent at the part of a document that answers it, and `read` must return that part, the way code gets symbols. Decision 0007 left docs out of the index. Repos hold their docs mostly as Markdown, and the spec also mentions a "date of last change" per doc, which needs history from git.

## Decision

- **Only Markdown is indexed as docs:** files of kind `docs` ending in `.md`, `.mdx` or `.markdown` (`filekind` now also classifies `.markdown` as docs). Other docs files stay skipped.
- **Split by line, without a parser.** ATX headings (`#` to `######`, at most three leading spaces, then a space or end of line) start sections; lines inside ``` or ~~~ fences are never headings. Setext headings, front matter and HTML are not treated specially. No Markdown parser dependency.
- **A section is one heading.** Its trail is the headings from the top down to it, joined with ` > `. Text before the first heading is a level-0 section named `(top)`, kept only if it has a non-blank line.
- **Two end lines.** `end_line` runs to the next heading of the same or a higher level, so a section's range includes its sub-sections, and a pointer opens the whole topic. `own_end` runs to the next heading of any level; it is used to assign a matching line to exactly one, the deepest, section.
- **Docs text goes into `text_fts`**, the same trigram table as code, so phrases in a document body are found as fast as identifiers.
- **No date of last change.** It needs the git-signals layer, which is not scheduled.

## Consequences

- A stale pointer to a section is followed by its trail: inserting text above it still finds it (`(moved)`), renaming its heading or any parent heading makes it stale.
- The trigram table grows with every Markdown file. A generated repo of 100 Markdown files, 1.44 MB in all (20 sections each, lines of random words and numbers), gave a 3.4 MB index file after a checkpoint and vacuum: about 2.3 MB per MB of Markdown, nearly all of it the trigram table. Prose repeats trigrams more than that random text, so real docs should cost less. A repo with large generated docs may want them classified as generated.
- A heading-like line inside an HTML block or an indented list item is taken as a heading; a setext heading is not. Both are rare in the target repos and cheap to change later.
- A Markdown file under a test folder is classified as a test, so it gets a search row but no sections.

## 2026-11-24: one line per branch of a document

**Context.** A 24-line docs answer spent 15 lines on three decision files, each as its whole range (1-37) and then each of its sections (6-9, 10-22, ...): a term in a document's title made every section under it a candidate by its trail, and the sections tied with the title on coverage.

**Decision.**

- A section whose trail holds a term only in its ancestors' headings is no candidate by its trail. It still is one by its own lines or by the path (the file's first section), and then keeps the trail's score and coverage as before.
- After ranking, a section and the sections inside its range with the same coverage (both counts of the sort) give one line, at the place of the best of them: the outermost section when it is at most 60 lines (`SHORT_SECTION`), else the best of the others. A section inside it with more terms in its trail does not tie and keeps its own line.
  - Audit 14 N3: "the best of the others" was the first in rank order, and with every inner section holding the trail's score that was the first in the document (`--kind docs widget` on a long guide kept `Setup`, with one matching line, over `Tuning`, with eight, and folded away `Widget internals detail`, whose own heading names the widget). Now the section inside with the most evidence of its own is kept: a term in its own heading, then its own matching lines. A section whose own heading holds a term is never folded into one around it; it heads its own branch, and the sections inside it fold into it.

**Evidence** (a synthetic replay, not the user's logs: a scratch home holding a clone of this repo at ff8540e and one session log of 48 `locate` calls written for the purpose, 34 for code and 14 with `kind: docs`, each followed by a read of the file it is about; `beacon misses --ranking`, the "replay now" row, the `dev` build and this one on the same index). Rank 1 18 → 32, top 3 33 → 44, top 5 36 → 46, missing 12 → 2, MRR 0.532 → 0.795. No query ranked its file lower. The user's own logs were not replayed (the builder never runs Beacon against the real home). Docs ranks stayed the same but one (`lenient answers`, 5 → 4); `locate ranking` now names decisions 0046 and 0008 on one line each instead of five and four, and `json dashboard` names decision 0050 once (its `Decision` section, the decision being 103 lines) instead of six times, so the 800-token answers reach other files.

**Consequences.** The `Guide` example of `tests/docs.rs` answers its two top sections only: `Guide > Install` and `Guide > Usage` held `guide` only through their parent. Of a long document's tied sections whose own headings hold no term, only the one with the most matching lines stays; a narrower query, or `read` of the document or its outer section, reaches the others (the kept pointer covers only its own section). Sections that tie with each other while the section holding them is no candidate (three sections of one decision matched by their own lines) still give a line each.

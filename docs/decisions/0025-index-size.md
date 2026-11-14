# 0025: The trigram table keeps no positions, and the text stage orders its blobs by reading them

- **Date:** 2026-11-14
- **Status:** accepted

## Context

`index.db` reached 313 MB on the first target (168 MB before Markdown was indexed) and 429 MB on a second repo with 2,920 indexed contents. Decision [0007](0007-what-the-indexer-stores.md) already pointed at the trigram table. Nothing had measured the split.

The measurements below come from `tests/index_size.rs` (ignored): a generated corpus of 3,020 files and 48.4 MB in a packed git repo. It holds 1,800 chunks of Beacon's own Rust (4 to 20 KB), 600 TypeScript and 100 SQL files built from the test fixtures, 500 chunks of Beacon's docs, each with about a third of its identifiers renamed from a shared word list, and 20 repetitive HTML table files of 0.4 to 1 MB (13.8 MB). The brief asked for 1 to 3 MB markup files, but files over 1 MiB are already skipped (decision 0007), so markup only costs anything below that size.

**The split with the old table** (`fts5(body, content='', contentless_delete=1, tokenize='trigram')`, positions kept), from SQLite's `dbstat`:

| Part | MB |
| --- | --- |
| `text_fts` (data 94.41, idx 0.17, docsize 0.05) | 94.6 |
| `symbol` with its two indexes | 2.35 |
| `blob` with its unique index | 0.25 |
| `view` with `view_hash` | 0.34 |
| `doc_section` with its index | 0.33 |
| `import_edge` with its index | 0.11 |
| Free pages | 1.87 |
| **Total** | **99.9** |

A cold index took 9.6 s (12.0 s on an unpacked copy).

## Candidates

Each was measured as the trigram table alone, holding the same texts in a separate file:

| Candidate | Table MB | Saves | Costs |
| --- | --- | --- | --- |
| Today (`detail=full`) | 101.0 | | |
| No row for markup, or a 256 KB cap (the same files here) | 77.2 | 24% | Text in those files can't be found. The markup's 13.8 MB of text cost about 24 MB |
| `columnsize=0` | | | SQLite refuses it with `contentless_delete=1`. The docsize table is 0.05 MB anyway |
| `detail=column` | 22.2 | 78% | Same limits as `none` (no phrase queries, so no term longer than 3 characters), for twice the size |
| **`detail=none`** | **10.2** | **90%** | No positions: phrase queries are refused, so a term is asked as all its trigrams and the match is approximate. `rank` is always 0 |
| `detail=none` without markup, or capped | 10.1 | 0.6% more | Loses findability for nothing |
| `'optimize'` then `VACUUM` (with `detail=full`) | 95.0 | 6% | Optimize took 2 to 3 s |
| `'optimize'` (with `detail=none`, whole pipeline) | 6.9 | 0.12 MB of table | 438 ms. The freed pages stay in the file without `VACUUM` |
| `VACUUM` after a cold index (`detail=none`) | 10.2 file | 1.7 MB of free pages | 170 ms. The pages are reused by the next indexing run anyway (decision 0014) |

The SQLite FTS5 documentation says: with `detail=none` or `detail=column` "full-text queries may not contain any tokens longer than 3 unicode characters"; the trigram tokenizer turns a quoted string of more than 3 characters into a phrase of trigrams, and the table answers `phrase queries are not supported (detail!=full)`. `LIKE '%term%'` is no help on a contentless table: it returned 0 rows on both definitions, because the column reads as NULL. bm25 needs each phrase's occurrence count, and a contentless `detail=none` table has neither positions nor text to count them from, so `rank` came back as 0 for every row.

## Decision

- **`text_fts` gets `detail = none`.** Nothing else in the schema changes; `SCHEMA_VERSION` goes from 4 to 5, so every index is rebuilt once.
- **A term is matched as its trigrams.** `store::blobs_containing` asks for `"t1" AND "t2" AND …` over the distinct trigrams of every term. It returns every blob that holds all of them, in id order. This includes some blobs that don't hold the term itself (`sess ssion` holds every trigram of `session`). Terms under three characters still match nothing.
- **The text stage checks and orders by reading** (`fulltext::best`, for `locate` and `locate --kind docs`). Candidates are cut to the files in scope. If more than 500 remain, the 500 with the fewest lines are kept. They are read in parallel. A blob whose lower-case text lacks a term is dropped. The rest are ordered by the number of lines holding every term, then the number of lines holding some term (both most first), then fewest lines, then blob id. The first 30 go on to the existing per-line scoring, unchanged.
- **No size cap, no change to `filekind`, no `optimize`, no `VACUUM` after indexing.** With positions gone, markup costs almost nothing in the table (repetitive markup holds few distinct trigrams), so dropping it would lose text search for 0.6%. The other two save under 2 MB of a 12 MB file.
- **A schema-version rebuild compacts the file.** After the old tables are dropped, `Store::open` runs `VACUUM` and a truncating checkpoint before it creates the new ones. Without it the dropped tables' pages stay in the file as free pages: the first target's index was rebuilt to 45 MB of content inside a file that was still 299 MB.
- **`beacon status --sizes`** (hidden) prints the bytes of each table and index of `<home>/index.db`, the free pages and the total. It opens the file read-only, without the daemon, so it works on a real index while the daemon runs. `beacon status` keeps its `index file:` line.

## Consequences

- **Size:** 99.9 MB down to 12.2 MB on the corpus (trigram table 7.0 MB, free pages 1.7 MB): 8 times smaller. Measured on the real repos after the merge review: the first target went from 313 MB to 46 MB (trigram table 24 MB, symbols with indexes 10.6 MB, doc sections 5.8 MB), the second from 429 MB to 15.5 MB (trigram table 9.2 MB).
- **Cold index:** 9.6 s down to 5.6 to 6.7 s, since writing the table is cheaper. On the real repos: 25 s for the first target, 23 s for the second (53 s before).
- **Text stage time:** before, the ranked query cost 7.5 ms for `str`, 15.3 ms for `session` and 2.4 ms for `pub` on the packed corpus, plus about 1 ms to read the 30 blobs. Now the query alone is 0.4 to 1.4 ms, and query, reading up to 500 candidates and ordering take 10.6 to 11.6 ms for `str`, 10.9 to 11.6 ms for `session` and 12.0 to 12.2 ms for `store files`. That is 3 to 4 ms slower for a common 3-letter term and 4 ms faster for a 7-letter one. Reading up to 1,000 candidates instead would cost 18 to 20 ms. Whole `locate` calls take 32 to 38 ms before and after; the noise between runs is larger than the difference.
- **What is found:** the same blobs as before: every blob that contains every term of 3+ characters, ignoring case. Blobs that hold only the trigrams are dropped on reading. Nothing became unfindable: there is no cap and no kind change. A Unicode character whose lower case differs between SQLite's folding and Rust's `to_lowercase` could in theory now be dropped on reading. This needs non-ASCII text and has not been seen in a test.
- **Which 30 blobs are read, and in what order:**
  - Before, bm25 chose them. bm25 favours short files dense in the terms.
  - Now a file where the terms meet on the same lines comes first, then one with more matching lines.
  - With more than 500 candidates in scope (a common 3-letter term), only the 500 shortest are considered. A long file with many matches can then be missed, where bm25 would also have ranked it low.
  - The final order of pointers is unchanged: it comes from the per-line scores and coverage as before. Only the choice of the 30 blobs moved.
- **Watch:** on a repo where common terms hit thousands of files, the 500-file read bounds the text stage at roughly 10 ms on this machine. Reading from packs with long delta chains will be slower. `READ_MAX` in `src/fulltext.rs` is the knob.

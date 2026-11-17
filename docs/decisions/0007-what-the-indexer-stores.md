# 0007: What the indexer stores, and for which files

- **Date:** 2026-11-14
- **Status:** accepted

## Context

Wave 1.2 had to decide which file contents get symbols and search rows, how search text is kept, and how much of a declaration counts as its signature. The spec asks for symbols through tree-sitter (TypeScript, TSX and SQL first), trigram full-text search, and config, migrations and generated files kept out of default search.

## Decision

- **Only `code` and `test` contents are indexed.** `config`, `migration`, `generated`, `other` and, for now, `docs` are marked skipped and get no rows. So are files over 1 MiB and binary files. The docs layer is a later wave.
- **Search text is not stored.** `text_fts` is a contentless FTS5 table with the trigram tokenizer, keyed by the blob's id. Line numbers and snippets are worked out at query time from the file content, which stays in git.
- **Symbols** come from tree-sitter: functions (including arrow functions assigned to a `const`), other `const`/`let`/`var` declarators, classes and their members, interfaces, types and enums for TypeScript and TSX; tables, functions, views, indexes and types for SQL. JavaScript files are parsed with the TSX grammar. Other languages get search rows only.
  - 2026-11-16 (decision [0037](0037-python-symbols.md)): Python (`.py`, `.pyi`) gets symbols too: functions, classes, methods and nested classes; no import edges or uses. `SCHEMA_VERSION` goes from 7 to 8, so every index is rebuilt once.
  - 2026-11-17 (decision [0040](0040-php-symbols.md)): PHP (`.php`) gets symbols too: functions, classes, interfaces, traits, enums and their methods; no import edges or uses. `SCHEMA_VERSION` goes from 8 to 9, so every index is rebuilt once.
- **A signature** is the declaration up to its body, whitespace collapsed, at most 200 characters. The doc line is the first line of a `/** */` block or `//` comment directly above. Methods count as exported when their class is.
  - 2026-11-14 (audit A5): the doc line is tidied like a signature (whitespace collapsed, at most 200 characters); a 5,000-character `//` line had made a 5,059-byte pointer. Blobs indexed before keep their doc until they are indexed again.
- **Import edges** are the module specifiers exactly as written. Resolving them to files is left to the tool that needs it.
  - 2026-11-14 (wave 7.3a): TypeScript, TSX and JavaScript contents also get one `uses` row: their import bindings, their exports that are not a declaration, and per symbol the import bindings and top-level symbols it refers to, all as written, in a compact encoding (decision [0031](0031-function-index-and-symbol-graph.md)). Still nothing is resolved across files in the index; the daemon resolves them into its symbol graph.
  - 2026-11-15 (second audit P2): an import binding made by a dynamic import inside a symbol is stored with that symbol's position and applies to its uses alone; the row's format version goes to 2 and `SCHEMA_VERSION` from 6 to 7, so every index is rebuilt once.
  - 2026-11-14 (audit M1, C7): contents whose every path in the worktree's view matches the profile's `never_index` get blob state 3 (excluded) and no rows; rows of a content indexed before its pattern applied are dropped at the worktree's next indexing, unless another worktree holds it at a path that may be indexed. They are counted apart from "not yet indexed".
- **A blob is indexed where it is first seen.** Indexing a worktree handles only the contents in that worktree's view that are not indexed yet; rows of old contents stay, because another worktree may still point at them.
  - 2026-11-14 (audit A4): whether a content is indexed, and its kind in answers, follow its path in the caller's view, no longer the first path it was seen at. A content skipped for its kind is looked at again when it appears at a path of an indexed kind; `blob.kind` then names the kind of the path it was skipped through, which tells that case from a content skipped for its size or for being binary.

## Consequences

- On monorepo's main checkout: 7,263 contents indexed and 3,160 skipped in 23.8 seconds, giving 61,959 symbols and 44,024 import edges. The spec's target for a cold index is under 5 minutes. A second run does nothing in 14 ms.
- The index file is 168 MB for that one checkout, nearly all of it the trigram table. If size becomes a problem, the trigram table is where to look (fewer positions stored, or fewer files).
- The binary grew from 6.7 MB to 23.4 MB. The SQL grammar accounts for 13.7 MB of that, against 3.1 MB for TypeScript and TSX together.
- Substring search is case-insensitive and answers in a few milliseconds on that index; an exact symbol lookup is under a millisecond.
- The SQL grammar parses plpgsql function bodies as plain SQL, so they contain error nodes, but the function itself and the statements after it are still found. `CREATE INDEX` without a name gives no symbol.
- Nothing ever deletes rows for contents no worktree uses any more. A cleanup pass is still to be written.

## Changes

- **2026-11-17 (fourth audit L11):** Two `filekind` rules. A path was a migration when any of its segments, the file name included, started with `migration`, so `src/migration.rs` or `src/migrations.rs` was never indexed; now only a folder named `migration` or `migrations` makes one (Django's `app/migrations/`, Laravel's `database/migrations/`, Flyway's `db/migration/`, sea-orm's `migration/` and plain `db/migrations/` stay migrations). And pytest's `test_*.py`, `*_test.py` and `conftest.py` are tests wherever they sit, as PHPUnit's `*Test.php` became with decision [0040](0040-php-symbols.md); before, only those under a `tests/` folder were. `SCHEMA_VERSION` goes from 9 to 10 (with the PHP and Rust changes of the same audit), so every index is rebuilt once and blobs skipped or kinded under the old rules are classed again.

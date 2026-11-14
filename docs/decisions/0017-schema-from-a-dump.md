# 0017: The schema tool reads one dump file with its own statement scanner and keeps the result in memory

- **Date:** 2026-11-14
- **Status:** accepted

## Context

Wave 2.3 adds `schema`, which tells an agent what a table looks like so it never reads migrations or a schema dump. The target repo keeps a `pg_dump --schema-only` dump of about 27,000 lines and 330 tables, qualified by schema. Such a dump is very regular: one column or constraint per line, keys and foreign keys added afterwards by `ALTER TABLE … ADD CONSTRAINT`, identity columns by `ALTER COLUMN … ADD GENERATED`, indexes by `CREATE INDEX`. Migrations, by contrast, are a history that must be replayed, in whatever language the repo uses. The indexer already parses `.sql` files with the tree-sitter SQL grammar for symbols, but that grammar is slow on a file this size and fails on dialect it does not know.

## Decision

- **One file is the source:** the profile's `[schema] source`, a repo-relative path, usually a dump that a tool regenerates. Beacon does not read or replay migrations.
- **A small statement scanner, not the grammar.** Statements end at `;` outside quotes, dollar-quoted bodies and comments. Only `CREATE TABLE`, `ALTER TABLE` and `CREATE INDEX` are read, by a hand-written token walk; any other statement, or one the walk does not understand, is skipped and never fails the file. A hand-written schema with inline constraints gives the same shape.
- **Parsed in memory, per worktree and blob.** The daemon reads the file through the worktree's effective view (so an uncommitted edit counts), keeps the parsed tables with the path and blob hash, and parses again only when they change. No table in the index.
- **The table pointer uses `locate`'s form** (`path:start-end  schema.table  [hash7]`) so `read` accepts it.

## Consequences

- A generated 300-table, 25,000-line dump parses in about 40 ms in a release build (Windows), so re-parsing after an edit costs little and a cache in the database would buy nothing.
- A repo without a dump gets nothing from `schema` until it adds one. The answer is only as current as the dump.
- What the scanner does not read is silently absent: generated (computed) columns show no expression, `EXCLUDE` constraints, partitions, `ALTER COLUMN … TYPE`, comments on columns and views are not shown. Each can be added to the walk when a real repo needs it.
- Unquoted identifiers are lower-cased and quoted ones keep their case, as PostgreSQL does; other databases' quoting (backticks, brackets) is not understood.
- The daemon holds one parsed schema per worktree; a few hundred tables is well under a megabyte.
- The dump is still indexed by the tree-sitter SQL grammar like any other `.sql` file, which is slow on a very large dump; a profile can leave it out of the index with `never_index` and `schema` still reads it.

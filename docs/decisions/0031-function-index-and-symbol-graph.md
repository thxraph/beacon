# 0031: The indexer records what each symbol uses, as written; the daemon resolves it into a symbol graph per worktree

- **Date:** 2026-11-14
- **Status:** accepted

## Context

Wave 7.3a. The index held, per file content, its symbols and its import specifiers as written (decision [0007](0007-what-the-indexer-stores.md)), and `impact` built a file-level import graph from them (decision [0019](0019-impact-from-import-edges.md)). Nothing said which function uses which, so `impact <symbol>` listed the defining file's importers whose text holds the name. That over-reports (a file that imports the module and happens to contain the word) and misses every user that imports through a barrel file (`index.ts` re-exporting the symbol), which is how the repos Beacon serves expose their modules. The user asked for a function-level index and a dependency graph, and wants to see the graph in the page (wave 7.3b).

The constraints: decision 0007's rule that a blob's rows are derived from the blob alone (no cross-file resolution in the index, since a blob is indexed once for every worktree holding it); the index size and cold indexing time (decision [0025](0025-index-size.md)); and the daemon's memory, with a repo of 94 worktrees and a target of 500 MB.

## Decision

**What is stored, per TypeScript, TSX or JavaScript blob, as written:**

- **Import bindings:** local name, imported name, specifier. `import d from 's'` is (`d`, `default`, `s`), `import { a, b as c }` gives (`a`, `a`, `s`) and (`c`, `b`, `s`), `import * as ns` is (`ns`, `*`, `s`). Type-only imports count; `require`, `import x = require()` and `import()` give none.
- **Exports that are not a declaration:** exported name, the name it stands for, specifier or none. `export { a as b } from 's'`, `export * from 's'` (`*`, `*`), `export * as ns from 's'` (`ns`, `*`); `export { a as b }` and `export default a` without a source give the binding's imported name and specifier when `a` is an import binding, else (`b`, `a`, none); `export default function foo` gives (`default`, `foo`, none) beside the symbol.
- **Uses:** for each stored symbol, by its position in the blob's symbols (or for the file, outside every symbol), the names it refers to that are an import binding or another top-level symbol of the file. A reference belongs to the innermost symbol holding it, by the syntax node the symbol was made from (a method, not its class; each declarator of a `const a = 1, b = a` on its own). Identifiers in value and type position, shorthand properties, JSX names and `new X` count; property names, object keys, declaration names, export clauses and `export default <name>` do not. A namespace binding read as `ns.member` (value, type or JSX) records the member. A name declared anywhere inside the symbol (parameter, local, inner function or class, catch parameter, loop variable, type parameter) is dropped for that symbol: one set per symbol, no nested scopes. References to the symbol itself are dropped. Each (symbol, name, member) once, sorted.

**In one row per blob.** `uses(blob_id INTEGER PRIMARY KEY, data BLOB)`, written only for a blob with something in it. The lists are only ever read whole, per blob, to build a graph, so one row each holds them in a compact form: a version byte, a string table, then each list as LEB128 indexes into it (an optional string or owner as its index plus one). The key is the row id, so the table needs no index. One row per reference was not measured: it would repeat the blob id and every name on each row, and need an index on the blob to be read back. `SCHEMA_VERSION` goes from 5 to 6. The row is removed with the blob's other derived rows (prune, the `never_index` path), so a content indexed again (after its `never_index` pattern is taken out) gets a fresh one. It is written with a plain `INSERT`, like the other derived rows: a first version used `INSERT OR REPLACE`, and on the corpus below that alone made the cold index about 1 second slower and changed how the full-text table's segments were merged (7.03 MB of data and 1.66 MB of free pages became 6.86 and 0.05), for no reason found; no blob can be indexed while it still has a row.

**The symbol graph** (`src/symgraph.rs`), built for one worktree's view:

- **Nodes:** every stored symbol of every indexed code and test file, plus one node per file for its file-level uses. Numbered per file in path order: the file's node, then one per symbol in the order the indexer wrote them. Edges are kept both ways as offsets into one list of targets.
- **Resolution of a use written in file F:**
  1. A top-level symbol of F of that name: that symbol (the first of the name).
  2. An import binding (imported name `i`, specifier `s`): the file G that `impact::resolve(F, s, …)` gives (relative specifiers and workspace package entries; the one resolver). No file, or a file that is not an indexed code or test file: the use is dropped. Then the export `i` of G: an exported top-level symbol named `i` (for `default`, an anonymous default export, which the indexer names `default`); else an export row of G named `i`: with no specifier, G's top-level symbol of the name it stands for; with one, the same lookup in the file it resolves to (a namespace re-export, `*`, is that file itself; found there nothing: that file); else each `export *` of G in turn, never for `default`. A namespace binding with a member looks the member up in G; without one it is the file G. At most 8 re-exports are followed and no file is visited twice for one lookup. A file found but no symbol: the edge goes to the file G.
- **Kept like the import graph:** in `Ops`, keyed by worktree root with the view hash it was built from, rebuilt on first use after the view changed. At most 4 symbol graphs are kept, the least recently used dropped first (`symgraph::Cache`), because one repo has 94 worktrees. The symbols are shared with the store's in-memory symbols (decision [0024](0024-speed-of-the-hot-paths.md)) through `Arc`, not copied. The import graph also keeps each file's imports and the workspace entries, which the module and file graphs and the resolution read.

**`impact <symbol>`** answers from the symbol graph for a target naming a top-level symbol: the symbols and files with a resolved use of it, in other files and its own, each as `path:start-end  name` (a file-level use as the path), non-test users first; tests by the same-name rule, test files that use it, and test files importing a file that uses it. The first line says it comes from resolved imports and re-exports and names what it cannot see. `Class.method` and a plain name that only methods have stay approximate: the users of the class whose own lines contain the method's name.

**`graph.*` daemon methods** (`src/graph.rs`), JSON for the page and text for `beacon graph`, without ledger rows: `graph.modules`, `graph.module`, `graph.file`, `graph.symbol` and `graph.find`. They take the worktree of `cwd`, or a `repo` resolved as `repo.folders` resolves it, or an explicit `worktree`, and refresh it as the tools do.

## Consequences

**What is not seen.** A use through an instance or an object (`const s = new Service(); s.run()` is a use of `Service`, not of `run`), a dynamic `import()`, `require`, a `tsconfig` path alias, anything through an external package, a re-export from a file that is not indexed, and a name redeclared in a nested block of the same symbol (one set of declared names per symbol hides the import for the whole symbol, also where the inner name is out of scope). A destructured top-level declaration is no symbol, so its uses are the file's.

**Measured** (Windows, release builds):

- **Index size** on the generated corpus of `tests/index_size.rs` (3,020 files; 600 TypeScript files): 12.1 MB before, 12.2 MB after: the `uses` table is 0.12 MB (1%); every other table is the same size. The 1,800 Rust and 500 Markdown files get no row.
- **Cold index** of that corpus: before 4,571 to 5,074 ms (median 4,721) over four runs, after 4,610 to 5,714 ms (median 4,886), runs alternating: about 3.5% slower, within the noise between runs. On its own, extracting the uses of the 600 TypeScript files costs about 0.6 ms per file on one thread, against 2.5 ms to parse one.
- **Graph build** on a generated repo of 10,000 TypeScript files in 100 folders with a barrel each, every file using three symbols of other files, one through a barrel (`tests/graph.rs`, ignored, `cargo test --release --test graph -- --ignored --nocapture`): the first build 202 to 224 ms (it reads every symbol into the store's memory), later builds 157 to 160 ms (median of four, two runs); 50,100 nodes and 69,998 edges; the graph's own memory about 2.2 MB, and the 40,000 symbols it shares with the store about 9.5 MB. Four such graphs hold about 9 MB of their own. A first version took 465 to 504 ms: a lookup through a barrel resolved each `export *` specifier again and checked visited files in a list, and it counted visited files instead of depth, so a barrel of more than nine `export *` was not searched past its ninth file. Resolving each file's export specifiers once, a stamp per file for visited, and a depth counter fixed both.

**What to watch:**

- A fresh daemon's first build reads the whole symbol table into memory, as its first `locate` does.
- The graph is rebuilt whole after any change of the view; an edit in a large repo costs one build on the next `impact <symbol>` or `graph.*` call.
- Four graphs of 10,000 files fit easily in the memory target; a repo many times larger would make the cap the knob (`symgraph::KEEP`).
- `symbol.exported` is false for a symbol exported only through `export { a }`; the resolution handles it through the export row, but the flag itself still says what it said before.

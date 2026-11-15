# 0019: Impact comes from import edges and name matching, resolved by a few fixed rules and kept in memory

- **Date:** 2026-11-14
- **Status:** accepted

## Context

Wave 3.1 adds `impact`: given a file or a symbol, the files that import it and the tests that cover it, with the command that runs only those tests, so an agent runs a few tests instead of the whole suite. The index already stores each blob's import specifiers exactly as written (decision 0007), and the spec chooses import edges plus name matching over a type checker: no language server, nothing run, the same answer on Windows and Linux. The specifiers have to be resolved to files somewhere, and the answer must come back within a tool call's latency on a repo of thousands of files.

## Decision

- **Graph from stored import edges, not a type checker.** One SQL query reads the import edges of every blob in the worktree's effective view; each specifier is resolved to a file of the view or dropped.
- **Resolved:** relative specifiers (as written; `.js`/`.jsx` replaced by `.ts`/`.tsx`; `.ts`, `.tsx`, `.js`, `.jsx`, `.mjs` appended; a folder's `index.ts`, `index.tsx`, `index.js`; first hit wins), and workspace package names (from `pnpm-workspace.yaml` or `package.json` `workspaces`, read as the `workspaces` adapter reads them, whatever the profile's adapter) to the package's entry file, a sub-path import counting as the entry. **Not resolved:** external packages, `tsconfig` path aliases, anything else.
- **Tests are chosen** by name (test files beside the file whose name starts with the file's name minus its last extension and a `.`), by direct import, and by importing a direct importer: one further level, no more. "Test" is the index's file kind.
- **Symbol impact is approximate:** the defining files' importers whose text contains the name (the method's name for `Class.method`), and the answer says so on its first line.
- **The graph lives in the daemon's memory**, per worktree, with the hash of the view it was built from (the same hash the modules use), and is rebuilt on the first `impact` after the view changed. Nothing new is stored in `index.db`.

## Consequences

- No new dependency and no schema change. A path alias or a re-export through an external package hides an importer; adding `tsconfig` paths would be the next step if real repos need it.
- A sub-path import of a workspace package points at the package's entry, so it over-reports importers of the entry and misses the file actually imported.
- Two levels of importers keep the test list short; a test that reaches the file through three files is not named. The module line (`module <m> has <N> test files (pack <m>)`) is the fallback when no test is found.
- Name matching for symbols both over-reports (a file that imports the module and happens to contain the word) and under-reports (an importer that uses the symbol through a namespace import under another name still matches only if the name appears).
- Build time, release build, Windows, generated repo of 10,000 files and 40,000 import edges: a median 76.5 ms over 5 builds (min 66.6, max 80.6; the machine was running other builds). About 45 ms of it is the two SQL queries (the view and the edges); resolution reuses one buffer and stores the graph as indexes into the sorted path list. A first version that allocated every candidate path took 170 ms. Each `impact` call still reads the view once (about 18 ms at that size). Run it with `cargo test --release --test impact -- --ignored --nocapture`.

## Changes

- **2026-11-14:** The same-name rule compared names only up to the first `.`, so `user.service.ts` listed `user.controller.spec.ts` as a same-name test. A test now matches when its name starts with the file's name minus its last extension, plus `.`: `user.service.` for `user.service.ts`. A file named with one dot (`user.ts`) still matches every test that starts with `user.`.
- **2026-11-15 (second audit G1, G12):** The graph is kept with the symbol graph under a key that changes whenever the worktree's profile is reloaded or its view or the indexed state of a content in it changes, for at most four worktrees, and is dropped when a prune removes its worktree (decision [0031](0031-function-index-and-symbol-graph.md), Changes).
- **2026-11-14 (wave 7.3a):** `impact <symbol>` for a top-level symbol answers from the symbol graph of decision [0031](0031-function-index-and-symbol-graph.md): the symbols and files with a resolved use of it, through barrels and renamed imports, each as `path:start-end  name` (a file-level use as the path); tests by name, test files that use it, and test files importing a file that uses it. A file that only contains the word is no longer listed. The first line says what the answer is based on and what it cannot see; the count line counts uses and files. `Class.method` stays approximate: the users of the class whose lines contain the method's name. The file answer is unchanged. The import graph now also keeps each file's imports and the workspace entries.
- **2026-11-15 (second audit G3):** a sub-path import of a workspace package (`@acme/kit/src/deep`) resolves to the file it names inside the package's folder, with the same extension and index tries as a relative specifier; the package's folder is its entry file's path minus the entry name. Else it resolves to the file it names under the package's `src/` folder, tried the same way: a package whose `package.json` `exports` maps `./sql` to `./dist/sql.js` is imported as `@acme/kit/sql`, and its source is `src/sql.ts` (`exports` itself is not read). Only when neither exists does it still count as importing the entry, as before. The consequence noted above, importers of the entry over-reported and the file imported missed, now holds only for such sub-paths.

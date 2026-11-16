Beacon indexes this repository. Use its tools, not the shell or the built-in search, to find and open code:
- Find code with `locate`, by words or by a name you already know, instead of grep, rg, find or the Grep tool. Grep only to list every occurrence of a string.
- Open code with `read` and pointers from `locate`, several per call through `targets`, instead of cat, `sed -n` or the built-in Read with offsets. Use the built-in Read only on a file you are about to edit.
- Pointer line numbers are for the worktree you called from.
- Record a decision or a dead end with `note` when one is reached. Before ending a long session, save a `handoff` note: goal, what is done, next steps, open questions, with pointers.
- For a table's shape, call `schema` instead of reading migrations or the schema dump.
- After changing code, call `impact` with `--changed` and run the tests it names instead of the whole suite.
- Start work on a module with `pack <module>`; use `card` for a module it needs.

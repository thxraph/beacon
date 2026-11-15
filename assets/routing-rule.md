Beacon indexes this repository. Use its tools to find and open code:
- For "where is X" and "how does X work" questions, call `locate` instead of running `grep -r`, `rg` or `find` through the shell.
- Open code with `read` and pointers from `locate`, several per call through `targets`, instead of `cat`, `sed -n`, the built-in Read with offsets, or reading a whole file, unless you will change most of the file.
- To find an exact identifier you already know, grep for it directly.
- A pointer's line numbers are for the worktree you called from.
- Record a decision or a dead end with `note` when one is reached. Before ending a long session, save a `handoff` note: goal, what is done, next steps, open questions, with pointers.
- For a table's shape, call `schema` instead of reading migrations or the schema dump.
- After changing code, call `impact` with `--changed` and run the tests it names instead of the whole suite.
- Start work on a module with `pack <module>`; use `card` for a module it needs.

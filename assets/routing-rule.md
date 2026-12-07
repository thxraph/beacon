Beacon indexes this repo; use its tools, not the shell or built-in search:
- Find code with `locate` (words or names), not grep, rg, find or Grep; every occurrence of a text with `occurrences`.
- Open code with `read` and `locate` pointers, several per call (`targets`), not cat, `sed -n` or Read with offsets; Read only a file you will edit. Pointers are for the worktree you called from.
- Save a decision or dead end with `note`; end a long session with a `handoff` note: goal, done, next steps, open questions, pointers.
- A table's shape: `schema`, not migrations or dumps.
- After a change, run only the tests `impact --changed` names.
- Start a module with `pack <module>`; `card` for one it needs.

# 0038: Shell scripts get their functions as symbols, and nothing else

- **Date:** 2026-11-16
- **Status:** accepted

## Context

monorepo holds 80 `.sh` scripts, and sessions there read them. Until now Beacon stored a `.sh` file's text for `locate`'s text stage and nothing more: no pointer to a function, no `read <path>#<name>`, no note from the pre-tool hook when a session greps for a function's name. `.bash` files were not indexed at all, since `filekind` did not class them as code (fixed on the languages branch). The table of parsed languages (`index::LANGUAGES`) makes a new language a row plus an extractor.

## Decision

- **A `Shell` row** for the extensions `sh` and `bash`, stored as `blob.lang` = `shell`, parsed with `tree-sitter-bash` 0.25.1 (built on `tree-sitter-language`, like the TypeScript and SQL grammars, so it works with `tree-sitter` 0.27).
- **Functions only.** Each function definition (`name() { … }`, `function name { … }`, `function name() { … }`) is a symbol of kind `function`, exported, without parent. Its signature is the header before the body; its doc the first text line of the run of `#` lines directly above it, never the shebang; its range starts at the header, as for TypeScript. Definitions inside a top-level `if`, `case`, loop or subshell count; function bodies are not walked, so a function defined inside another is not a symbol, as with the other extractors.
- **No variables, no `source` graph, no uses, no impact.** A script's interface is its functions; following `source` lines would need paths resolved at run time.
- **Scripts without an extension are left out.** The table is by extension; a shebang check would read every extensionless file to decide.
- **`SCHEMA_VERSION` goes from 7 to 8**, so every index rebuilds itself once and existing `.sh` contents, stored as `sh` with no symbols, are parsed again as `shell` without the user doing anything.

## Consequences

- `locate` returns a shell function's pointer, `read <path>#<name>` its lines, and `pack` lists it with the functions and classes.
- A shell function's name is a name Beacon knows: the pre-tool hook's `Beacon knows <name>` note and `beacon misses` count a grep for it, as intended.
- `impact` and the graph show a shell function with no users and its file with no imports.
- The rebuild costs one cold index per repo on the first call after the upgrade.
- The release binary grew from 30,178,816 to 31,516,160 bytes on Windows (1.3 MB for the bash grammar).

## Changes

- **2026-11-17 (fourth audit L8):** `read path#foo.bar` finds a function named `foo.bar`, a name Bash allows and some Bash libraries use. `read` split a name on its last `.` into a parent and a member, and shell functions have no parent; it now takes a symbol whose whole name is the given name, or else a member of that parent, so `Class.method` works for the other languages as before (no symbol of theirs has a `.` in its name).

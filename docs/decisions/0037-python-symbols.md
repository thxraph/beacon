# 0037: Python files get symbols only: functions, classes and methods

- **Date:** 2026-11-16
- **Status:** accepted

## Context

Until now a `.py` file was indexed as code with its full-text row and no symbols (stored with `blob.lang` = `py`), so `locate` found its lines but no definitions, `read path#name` could not name a function, and the pre-tool hook and `beacon misses` never knew a Python name. The language table of `src/index/mod.rs` makes a new language one row, a `Grammar` and an extractor. Imports, uses, `impact` and the graph need a resolver per language (module paths, packages, relative imports), which is a separate piece of work.

## Decision

- **A row `Python`**: extensions `py` and `pyi`, stored as `python`, reads `symbols`, grammar `tree-sitter-python` 0.25.0 (works with `tree-sitter` 0.27). `src/index/python.rs` extracts symbols; no import edges, no `uses` row.
- **Kinds.** `def` and `async def` at module level: `function`. `class`: `class`. A `def` in a class body: `method`, `parent` the class's name. A class in a class body: `class` with `parent` the outer class, and its methods have the inner class as parent (one level of name, as for TypeScript members).
- **Where.** Module level and class bodies, also inside `if`, `elif`, `else`, `try`, `except`, `finally` and `with` blocks there (`if TYPE_CHECKING:`, `try: … except ImportError: def f(): …`). Function bodies are not walked: no nested functions, lambdas or locals. Module-level assignments are not symbols.
- **Lines.** A decorated definition starts at its first decorator, as a decorated TypeScript class does; it ends where the definition ends.
- **Signature.** From `def`, `async def` or `class` to the `:` before the body, whitespace collapsed, cut at 200 characters as TypeScript's are. Decorators are not in it (TypeScript's signature of a decorated class does include them).
- **Doc.** The first non-empty line of the docstring (a string that is the body's first statement), tidied, as the first text line of a JSDoc block is.
- **Exported.** A name not starting with `_`. A method is exported when its class is and its name does not start with `_`; `__init__` is exported with its class, since TypeScript's `constructor` is exported with its class. Other dunder methods (`__len__`, `__eq__`) are not.
- **`SCHEMA_VERSION` goes from 7 to 8**, so every index rebuilds itself once and existing `.py` contents are stored as `python` with symbols; nobody has to run anything.

## Consequences

- `locate` ranks Python definitions like any other symbol, pointer lines read `def Class.method(self, x)`, and `read path#name` and `read path#Class.method` work. A card lists a Python surface file's exported functions and classes only when `[modules] surface` names one (the default is `index.ts`); its re-export scan, written for TypeScript, finds nothing in Python text.
- Python names now count as names Beacon knows: the pre-tool hook adds its note beside a search for one, and `beacon misses` counts such a search as a miss. This is intended.
- No Python file has import edges or uses, so `impact` of a Python file lists no importers and of a Python symbol says nothing uses it, and the graph shows Python symbols with no edges, as for SQL. `impact --changed` names a changed Python file under `not TS/JS code`.
- Not extracted: module-level variables and constants, `type X = …` aliases, nested functions, and anything inside `for`, `while` or `match` blocks.
- The one-time rebuild costs a cold index of every repo at the first call after the upgrade.

## Changes

- **2026-11-17:** Python now has imports and uses (decision [0041](0041-imports-and-uses-for-more-languages.md), its Python section): `import` and `from … import` statements (relative ones, `import *`, imports in functions and under `if TYPE_CHECKING:`), file-level imports as re-exports, attribute chains on imported modules and the names each function, class and method refers to are stored, resolved through the package roots of the view (the repo root, `__init__.py` chains, `src/` folders, the roots `pyproject.toml`, `setup.cfg` and `setup.py` declare, namespace packages), and feed `impact`, `impact --changed`, the symbol graph and the `graph.*` answers. The consequence above that `impact` of a Python file lists no importers and of a Python symbol says nothing uses it no longer holds, and a changed Python file is compared symbol by symbol in `impact --changed`. `impact` finds pytest's `test_<name>.py` by name, and the `run:` line hands Python tests to `pytest` when the profile's command is not Python's, a `conftest.py` as its folder. The index format goes to 14 (12 on its own branch, past PHP's 13 at the merge).
- **2026-11-18 (sixth audit P3):** `filekind` takes Django's `tests.py` (an app's default test module, `polls/tests.py`) for a test, beside pytest's names; an app's `tests/` folder already was one. A stock Django app's tests are now among the tests `impact` lists, and a `python manage.py test {files}` command gets them as dotted labels (decision [0041](0041-imports-and-uses-for-more-languages.md), its Python section). Symbols are unchanged; the index format goes to 15 with the sixth audit's other fixes there.
- **2026-11-30 (decision [0069](0069-self-uses-in-rust-python-php.md)):** the symbols are unchanged; a method's uses now hold what it reads through its first parameter (`self.m`, `cls.m`) and `super()`, and a class's name read with a method of the file's class (`Cart.fee()`), so `impact Class.method` lists the methods calling it through them. `method calls on instances (self.x())` leaves the `not seen` list for `method calls on instances other than self and cls`. Python's `FORMAT` goes from 1 to 2.

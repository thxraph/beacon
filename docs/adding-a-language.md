# Adding a language

How to teach Beacon a new language, step by step: what each level of support gives, the files to touch in order, the language's format number, the tests and the docs. PHP is the worked example throughout; its two waves are small enough to read whole: `git show --stat b3f5f83` (symbols, [decision 0040](decisions/0040-php-symbols.md)) and `git show --stat 63918ce` (imports and uses, [decision 0041](decisions/0041-imports-and-uses-for-more-languages.md), PHP). Python went the same way (`2ff44b5`, decision [0037](decisions/0037-python-symbols.md); `a44820d`, decision 0041, Python).

Work as [development.md](development.md) says: a branch off `dev`, the checks on Windows and Linux, the docs in the same commit.

## The three levels

| Level | What Beacon then does with the files | What it takes |
| --- | --- | --- |
| **1. Text only** | `locate`'s text search finds lines in them; `read` reads them by path and line. No symbols, so no pointers to definitions | The extension among `filekind`'s code extensions |
| **2. Symbols** | `locate` finds and ranks its functions, classes and methods by name; `read path#Name` and stale-pointer following; the outline of the read gate and the pre-tool hook's notes; `beacon misses` counts searches for its names; `doctor` checks the grammar | A tree-sitter grammar, a `LANGUAGES` row and an extractor of symbols |
| **3. Imports and uses** | `impact` of a file and of a symbol, with the tests to run; `impact --changed`; the symbol graph and the Graph tab; module edges | The uses contract of decision 0041 and a resolver in `src/imports/` |

Each level builds on the one before. Shell and SQL stop at level 2; TypeScript, Rust, Python and PHP reach level 3. Go, Java, C#, Ruby, C and C++ are at level 1 today.

## Before you start

- Read [decision 0007](decisions/0007-what-the-indexer-stores.md) (what the indexer stores per content) and the decision of the language closest to yours: [0036](decisions/0036-rust-symbols.md) Rust, [0037](decisions/0037-python-symbols.md) Python, [0038](decisions/0038-shell-symbols.md) Shell, [0040](decisions/0040-php-symbols.md) PHP; for level 3, all of [0041](decisions/0041-imports-and-uses-for-more-languages.md), whose "What a new language must provide" is the contract.
- Copy [decisions/0000-template.md](decisions/0000-template.md) to the next free number for your language. Write down what is a symbol and what is not, which names are exported, and what your level-3 resolver will not see (its limits); later readers rely on that list.
- Everything an extractor stores is derived from the file's content alone, never from its path (contents are stored once per git blob and shared by every path and worktree that holds them). Whatever needs the path (module paths, package roots) belongs to the resolver.

## Level 1: text only

1. **`src/filekind.rs`**: add the extension, lowercase, to `CODE_EXTS`. Only contents whose path `filekind::classify` classes as code or test (or Markdown docs) are indexed at all (`indexable` in `src/index/mod.rs`); any other file is never read.
2. **Test files by name**, if the language has a convention: `classify` already treats `tests/`, `test/` and `__tests__/` folders and `*.test.*` and `*.spec.*` as tests; a convention of your own goes there too, as PHPUnit's `*Test.php` and pytest's `test_*.py` did. Add cases to the unit tests at the bottom of the file (`classify_php`, `classify_pytest_files`).
3. Whether indexes built before pick the new extension up without a rebuild depends on what they stored for those contents (`pending_jobs` in `src/index/mod.rs` looks again at contents skipped for their kind); test it, and when in doubt bump `SCHEMA_VERSION` (below).

## Level 2: symbols

In this order:

1. **The grammar.** Add the tree-sitter grammar crate to `Cargo.toml` beside the others (`tree-sitter-php = "0.25.1"`), in the same commit as the code that uses it. It must match the `tree-sitter` version there (0.27). A grammar of an incompatible ABI still compiles: `Extractor::parse` panics at run time with "grammar matches the tree-sitter version" on the first file of the language, so check it by parsing one, with `cargo test --test it index::<lang>` once the golden test exists, or with `beacon doctor` from a development build on a scratch `BEACON_HOME` once its grammar check is in (step 5). Its C code is compiled by the build, so nothing changes for users.
2. **`src/index/mod.rs`**:
   - a variant in `enum Grammar`;
   - its row in `LANGUAGES`: `name` (shown on the page and in `beacon stats overview`), `extensions` (lowercase, without the dot, each in one row only), `stored` (the `blob.lang` its contents are stored under: keep the value its contents had at level 1, the bare extension, as PHP kept `php`, or pick a name of the language, as Rust went from `rs` to `rust` and Shell from `sh` to `shell`: contents stored under either are indexed again (below), and the unit test's list of stored values records the change), `reads` (what Beacon reads, shown beside the name: `"symbols"`, `"functions"`, later `"symbols, imports, uses"`), `grammar`, `imports: None` for now, and `format: <lang>::FORMAT`. The rows are in the order the page shows them. The extractor choice, `blob.lang`, the Repos view's Languages panel and `stats.overview` all come from this table, so they need no code change (their tests do, below);
   - its arm in `Extractor::parse` (`Grammar::Php => tree_sitter_php::LANGUAGE_PHP.into()`) and in `Extractor::from_tree`, which calls your extractor (for symbols only: `Extracted { symbols: php::symbols(tree, src), ..Extracted::default() }`, as Shell and SQL still do). **`from_tree` ends in `_ => ts::extract(tree, src)`**, so a forgotten arm compiles and your files are read as TypeScript, silently; the golden test of your fixture (Tests, below) is what catches it;
   - `mod <lang>;` at the top;
   - the unit test `every_extension_is_stored_under_its_language_and_in_one_row` checks that each extension is in one row only and that `filekind` classes it as code; add a case for your extension's `lang`, `grammar` and `imports_of` as PHP's and Shell's are.
3. **`src/index/<lang>.rs`**, the extractor: `pub(super) fn symbols(tree: &Tree, src: &[u8]) -> Vec<Symbol>`, and `pub(super) const FORMAT: i64 = 1;` with the doc comment the others have (below). `src/index/shell.rs` (40 lines of walk) and `src/index/php.rs` are the shortest to start from. The conventions every extractor follows, so that `locate`, `read` and the outline treat all languages alike:
   - **What is a symbol:** the top-level definitions and the members of class-like definitions (methods, and associated items where the language has them), each with `parent` the class-like's name; top-level ones have none. Function bodies are not walked (no nested functions, closures, lambdas or locals). Definitions inside top-level conditionals count where the language allows them (Python's `if`/`try`, PHP's `if`).
   - **`kind`:** reuse the kinds that exist (`function`, `method`, `class`, `interface`, `trait`, `enum`, `struct`, `type`, `const`, `static`, `module`, `macro`; SQL's `table`, `view`, `index`, `schema`): a module's interface card orders its entries by kind (`src/pack.rs`), and the symbol graph reads `function`, `class`, `method` and `module` (`src/symgraph.rs`).
   - **`signature`:** the definition's text from its first token after the attributes or decorators to the start of its body (`{`, Python's `:`), or to its end without the final `;`, with whitespace collapsed and cut at 200 characters: `tidy()` in `mod.rs`. A constant or alias gives its first line (`first_line()`).
   - **`doc`:** the first text line of the doc comment directly above (`///`, `/** */`, `#` runs for Shell) or of the docstring (Python); a plain comment that is not the language's doc form is not a doc.
   - **Lines** (`start_line`, `end_line`, 1-based): from the first attribute or decorator directly above, else the definition itself, to its end. The doc comment above is not included (`locate` counts a comment block right above a definition on its own, below).
   - **`exported`:** the language's notion of public (Rust's plain `pub`, Python's names without a leading `_`, PHP's methods that are not `private` or `protected`, every Shell function).
   - **Cost:** one pass over each list of siblings; never walk back from each item to find its comments or attributes (each step back costs the item's depth in tree-sitter). Trees deeper than `MAX_DEPTH` (2,000 levels) never reach the extractor, but recursion within that depth must fit a 2 MB thread stack; `tests/it/extractor_safety.rs` checks it.
   - **Invariants:** in debug builds `index::check` (`src/index/check.rs`) checks every extraction (symbol lines within the content, no empty names, and at level 3 the rules of the `uses` row) and panics with the path when one breaks.
   - **Errors:** tree-sitter parses broken files; extract what it gives and never panic on odd input. A panic is caught (`contained`) and leaves that content without symbols, but it is a bug.
4. **`src/locate.rs`, `comment_marks`:** the prefixes that start a comment line in your language, so a comment block right above a definition counts for it in the ranking (`"php" => &["//", "/*", "*", "#"]`).
5. **`src/doctor.rs`, `check_grammars`:** a one-function sample in your language, so `beacon doctor` says `ok  the <Name> grammar parses`; add that line to `doctor_checks` in `tests/it/init.rs`.
6. **The index format** ([below](#the-index-format)): the new row's format number makes every index read its contents again; pin its golden output.

## Level 3: imports and uses

Decision [0041](decisions/0041-imports-and-uses-for-more-languages.md) holds the contract in full ("What a new language must provide", then "What does not come by itself"); here is the order of work.

1. **`src/imports/mod.rs`**: a variant in `enum Imports`, and its arm in every `match` on it: `reaches_private` (may a binding reach items that are not exported?), `has_test_code` (may a file that is no test file hold test code, as Rust's `#[cfg(test)]`?), `class_members` (do `this.m`-style uses resolve to methods?), `type_members` (do `Type::m`-style uses also reach the type's items named `m`, decision 0063?), `receiver_uses` (does the extractor store `self.m()`-style uses under the name `uses::RECEIVER`, decision 0069?), `ordered_bases` (is a member a class does not declare looked up along its bases in Python's order rather than traits first then the base class, decision 0070?), `super_uses` (does the extractor store a member read past the owner's class, Python's `super().m` or TypeScript's `super.m`, under the name `uses::SUPER`, decisions 0070 and 0078?), `member_uses` (the words the first line of `impact <symbol>` gives those uses) and `seen` (the first line of `impact <symbol>`: what the answer is based on and what it cannot see). None of these has a `_ =>` arm, so the compiler lists every place to fill.
2. **Its row:** `imports: Some(Imports::<Lang>)` and `reads: "symbols, imports, uses"`.
3. **The extractor of imports and uses**, `src/index/<lang>_uses.rs`, with `pub(super) fn extract(tree: &Tree, src: &[u8]) -> Extracted` called from `Extractor::from_tree` in place of the symbols-only arm (`Grammar::Php => php_uses::extract(tree, src)`); it calls the symbols extractor and adds the rest. `src/index/uses.rs` defines the forms, the same for every language:
   - `imports`: every specifier the file writes, each once, as the resolver will receive it;
   - `uses.bindings` (`local`, `imported`, `spec`, `owner`), `uses.exports` (re-exports), `uses.uses` (`owner`, `name`, `member`: names written inside each symbol, or the file, that are a binding or a definition of the file; each once, sorted), `uses.tests` (the positions of symbols that are test code in a file that is not a test file; `WHOLE_FILE` for all of it);
   - **every `spec` of a binding and of an export must be byte for byte one of the file's `imports`**: the graph resolves only specifiers stored as import edges, so one written differently resolves to nothing, silently. Of two bindings with the same `owner` and `local`, the first wins. A chain through modules (`a.b.c.f()`, `\A\B\f()`) gets a binding of its own named by the whole chain as written. Names declared inside a symbol (parameters, locals) hide its uses. 0041's Rust, PHP and Python sections show each of these. A language with inheritance also stores each base of a class-like as a use owned by it whose member is `uses::BASE` and the base's position (`^0`, `^1`, in the order written: the graph looks inherited members up through them, decision 0070), and the calls through the receiver of members the class-like does not declare when it has a base.
4. **The resolver**, `src/imports/<lang>.rs`: a context read once per import graph from the view's files (config files such as `composer.json` or `pyproject.toml` through the checkout, as `imports/php.rs` and `imports/python.rs` do), and `resolve(from, spec, paths) -> Option<(&path, whole)>`: the file of `paths` that a specifier written in `from` names, `whole` when it names the file as a module rather than an item in it, `None` for anything outside the repo. Look files up in `paths`, not in the view (`impact --changed` passes deleted files too). **Read nothing in a view without files of the language** (`Context::read` runs for every repo): check `paths` for one of its extensions first. Then add its field and arm in `Context`, `Context::read`, `Context::resolver`, `Resolver` and `Resolver::resolve` in `src/imports/mod.rs`.
5. **What does not come by itself** (decision 0041), in `src/impact.rs` and `src/pack.rs`:
   - test files named after a file: an arm in `same_name_tests` (`php_same_name_tests`: `Foo.php` has `tests/FooTest.php`);
   - the `run:` line: a variant in `Runner`, its arm in `Runner::of`, and how `Runner::of_command` tells a command of its runner (`php_runner`), so its tests are never handed to another language's command; the list of languages in `tests_section` of `src/pack.rs`; the `tests.command` row of [profile.md](profile.md) says what goes where.
6. **The index format** ([below](#the-index-format)): raise the language's `FORMAT` by one, since contents indexed with symbols only have no import edges or `uses` row, and pin the new golden output.

## The index format

Every content already indexed was stored by the extractor of the build that indexed it, and it is never extracted again while its rows live. So what each extractor writes has a number, and the index records the numbers its rows were written with (decision [0067](decisions/0067-index-format-per-language.md)):

- **A language's format number**, `FORMAT` beside its extractor (`src/index/ts.rs` for TypeScript, TSX and JavaScript, `rust.rs`, `python.rs`, `php.rs`, `shell.rs`, `sql.rs`, `md.rs`), in its `LANGUAGES` row as `format`. The table `lang_format` of `index.db` records each row's number. When a build's number differs, or the row has none (a language new in this build), the next refresh clears that language's indexed contents (their symbols, import edges, `uses` rows, sections and full-text rows), stored under its `stored` name or one of its extensions, and indexes them again; other languages' contents are not touched. **Any change to what an extractor writes for some input raises its number by one**: a symbol more or less, a field read differently, an import edge, a `uses` row. A change to `src/index/uses.rs`'s encoding, to `tidy`, `first_line` or `MAX_DEPTH` in `mod.rs`, or to anything else the extractors share, raises the number of every language whose rows it changes.
- **`SCHEMA_VERSION`** in `src/store/mod.rs` is the shape of the tables. An `index.db` whose `user_version` differs is dropped and rebuilt from git on the next call that indexes. Raise it for a new or changed table or column, a change to the full-text row or to which contents are indexed at all (`indexable`, `filekind`), and a change of a language's `stored` name to one that is neither its old name nor one of its extensions (contents under the old name would not be found). Users then see each repo's index rebuild once (2.4 to 2.8 seconds for the 10,000-file corpus of `tests/it/speed.rs`, 15 to 25 seconds for a large real repo, or right away with `beacon repo sync <folder>`).
- **The golden output.** `each_extractor_s_output_is_pinned_to_its_format_number` in `tests/it/extractor_safety.rs` pins, per extractor, a digest of the rows it writes for its fixtures in `tests/fixtures/format/` (copies that no other test uses, so they change only for this) to its number, in `GOLDEN`. When the rows change and the number does not, it fails and says to raise the number and pin the new digest it prints; when the number moves and the rows do not, it fails and says to add the case the change is about to those fixtures, so the digest moves. A fixture there only grows. A change that raises `SCHEMA_VERSION` pins new digests without raising the numbers. A new language adds its fixtures there and its row to `GOLDEN`; the test fails until it does.
- `beacon upgrade` re-indexes every listed repo in the background when `SCHEMA_VERSION` or a language's number changed (for a language's number, only that language's contents are read again). Say so in the version's section of [upgrading.md](upgrading.md) ("Every index rebuilds once" for `SCHEMA_VERSION`, "<Language> files are indexed again" for a language's number, with why), and add the new value to the "Index format" paragraph of [architecture.md](architecture.md#the-index-store).
- **Branches in parallel:** when two branches each raise the same number (`SCHEMA_VERSION`, or one language's `FORMAT`), the merge that brings in the second sets it once more, past every value either used, and pins the merged digest (Branches in [development.md](development.md#branches)). Branches that change different languages do not collide.

## Tests

| Where | What | The PHP example |
| --- | --- | --- |
| `tests/fixtures/sample.<ext>` | A synthetic file with every kind of definition, docs, nesting, odd forms and a syntax error. Never code copied from a real repo | `sample.php` |
| `tests/it/index.rs` | A golden test of the symbols of that fixture, every field of every symbol | `php_symbols` |
| `tests/it/locate.rs` | A definition and a method found by `locate` and read by `path#Class.method` through a throwaway repo | `a_php_method_is_located_and_read` |
| `tests/it/extractor_safety.rs` | The fixture passes `index::check` (`every_fixture_passes_the_check` fails until a fixture of the language exists); rows in `deep_cases` with the language's own nestable constructs (`every_language_has_deep_cases` fails until there is one); its arms in `after()` and in the comment of `deep_contents_keep_their_text_rows`; a `deep_<lang>_is_safe` test; its fixtures copied to `tests/fixtures/format/` and its row in `GOLDEN` (`each_extractor_s_output_is_pinned_to_its_format_number` fails until there is one) | `deep_php_is_safe` |
| `tests/it/stats.rs` | The language in the Languages table of `stats.overview`, with its `reads` | `overview_counts_indexed_contents_per_language_and_the_text_only_extensions` |
| `tests/it/init.rs` | doctor's grammar line | `doctor_checks` |
| `tests/page/checks.js` | The Languages panel lists the rows in order (a page check, run by hand: [development.md](development.md#the-page-checks-testspage)) | the check `repos languages`: `node tests/page/run.js <beacon> repos` runs it with the other Repos checks |
| Level 3: `tests/fixtures/uses.<ext>` and `tests/it/<lang>_imports.rs` (with its `mod` line in `tests/it/main.rs`) | Golden extraction of every import and use form; resolution of each specifier form; the symbol graph; `impact` of a file, a symbol and `--changed` with their tests; the `graph.*` methods; the `run:` line; the language beside TypeScript in one repo. Model: `tests/it/rust_imports.rs` | `uses.php`, `tests/it/php_imports.rs` |

Unit tests of the extractor's helpers go in a `#[cfg(test)] mod tests` at the bottom of its file. For level 3, also run the ignored timing tests of `tests/it/graph.rs` before and after (`cargo test --release --test it graph:: -- --ignored --nocapture`) and record that TypeScript's figures did not move, as decision 0041 did.

## Docs to update, in the same commit

- [architecture.md](architecture.md): the `src/index/` row's list of languages (and `src/imports/`'s at level 3); a paragraph in "What a symbol is, per language" (or one of its own, as Rust's); at level 3, "What each <Lang> symbol uses" under Impact and the languages of the `uses` table row; the "Index format" paragraph.
- Your decision file, and its row in [docs/README.md](README.md#decisions) and in `CLAUDE.md`'s decisions list; a dated line under Changes of [decision 0007](decisions/0007-what-the-indexer-stores.md).
- [layout.md](layout.md): a line for each new file (`src/index/<lang>.rs`, `src/index/<lang>_uses.rs`, the resolver in the `src/imports/mod.rs` line, the fixtures, `tests/it/<lang>_imports.rs`); `tests/it/docs_layout.rs` fails until they are there.
- The languages table of the [README](../README.md).
- [upgrading.md](upgrading.md): the language's contents indexed again, above.
- [profile.md](profile.md): the `tests.command` row, at level 3.

## The checks

```
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```

on Windows and on Linux ([development.md](development.md#the-checks)), and the page checks for the Languages panel. While working: `cargo test --test it extractor_safety::`, `cargo test --test it index::<lang>`, `cargo test --lib index::`. Then try it on a real repo of the language with a development build and a scratch `BEACON_HOME` ([install.md](install.md#running-a-build-without-installing-it)), without writing anything into that repo: `beacon index`, `beacon locate <a name you know>`, `beacon read <path>#<Name>`, and at level 3 `beacon impact <path>` and `beacon impact <Name>`.

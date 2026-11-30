# 0040: PHP files get symbols only: functions, class-likes and their methods

- **Date:** 2026-11-17
- **Status:** accepted

## Context

`filekind` already classed `.php` as code, so a PHP file was indexed for its text (stored with `blob.lang` = `php`) and nothing else: `locate` found lines that mention a name but no definition, `read path#Class.method` found nothing, and the pre-tool hook and `beacon misses` never knew a PHP name. The language table (`index::LANGUAGES`) makes a new language a row, a `Grammar` and an extractor, as for Rust, Python and Shell (decisions [0036](0036-rust-symbols.md), [0037](0037-python-symbols.md), [0038](0038-shell-symbols.md)). Imports (`use`, `require`), autoloading and uses would need a resolver of their own (namespaces to paths through `composer.json`), a separate piece of work.

## Decision

- **A `PHP` row**: extension `php` only, stored as `php`, reads `symbols`, grammar `tree-sitter-php` 0.25.1 (built on `tree-sitter-language`, so it works with `tree-sitter` 0.27). `src/index/php.rs` extracts symbols; no import edges, no `uses` row. `.phtml` (view templates, which seldom define anything), `.php5`/`.php7`/`.php8` (rare) and `.inc` (used by other languages too) are left out.
- **`LANGUAGE_PHP`, not `LANGUAGE_PHP_ONLY`.** A `.php` file is HTML text around `<?php … ?>` blocks. `LANGUAGE_PHP` parses the HTML as `text` and `text_interpolation` nodes with no error; `LANGUAGE_PHP_ONLY` expects PHP from the first byte and turns every stretch of HTML into `ERROR` nodes. The extractor walks error nodes, so on the test files both found the same symbols, but only by recovering; the full grammar does not rely on it.
- **Kinds.** `function` (top level), `class` (also `abstract`, `final`, `readonly`), `interface`, `trait`, `enum`, and `method` for a method of any of the four, with the class-like's name as `parent`, so pointers read `public function Invoice.addLine(int $cents): void` and `read path#Invoice.addLine` works, as for TypeScript, Rust and Python.
- **Where.** The file's level, the bodies of braced namespaces, and `if`/`elseif`/`else` blocks there (the `if (!function_exists('f')) { function f() … }` idiom), also inside error nodes. Function and method bodies are not walked, as in the other extractors: closures, arrow functions and anonymous classes (`new class { … }`) have no name and are not symbols, nor are the methods of an anonymous class.
- **Namespaces are neither symbols nor parents.** A namespace is PHP's counterpart of Rust's module path from the file tree, which Rust leaves out, not of an inline `mod`: under PSR-4 it mirrors the folder the pointer already shows, the usual `namespace App\Billing;` statement covers the rest of the file rather than enclosing items, and a namespace symbol would repeat in every file of the folder. The parent stays one level, the class-like, so `read path#Class.method` works. Braced namespaces are treated the same.
- **Not symbols:** constants (top-level `const`, `define()`, class constants), properties, promoted constructor parameters and enum cases, as Python stores no attributes, TypeScript no class properties and Rust no fields or variants.
- **Lines** start at the declaration's attributes (`#[Entity]`), as at Python's decorators and Rust's attributes; the doc comment is left out. **Signature:** from the first token after the attributes (modifiers included: `abstract public function …`) to the body's `{`, or to the end without the final `;` (interface and abstract methods), whitespace collapsed, cut at 200 characters. **Doc:** the first text line of a `/** … */` block ending on the line above, as TypeScript reads a JSDoc block; a `/* */` or `//` comment is not a doc.
- **Exported.** Functions and class-likes always (PHP has no file-private declarations). A method unless it is `private` or `protected`: a method with no visibility modifier is public in PHP. This follows Rust's and Python's reading (visibility on the item), with PHP's default.
- **`filekind`:** `*Test.php` (PHPUnit's convention, checked case-sensitively so `latest.php` stays code) is a test, besides the `tests/` folders already counted.
- **`SCHEMA_VERSION` goes from 8 to 9**, as for the earlier languages: existing indexes hold `.php` contents as indexed with no symbols, and nothing else would look at them again. Every index rebuilds itself once.

## Consequences

- `locate` ranks PHP definitions like any other symbol, and `read path#name` and `read path#Class.method` work. Two methods of the same name in one file (an interface's and a class's `amountDue`) are told apart by `Class.method`.
- PHP names now count as names Beacon knows: the pre-tool hook adds its note beside a search for one, and `beacon misses` counts such a search as a miss. This is intended.
- No PHP file has import edges or uses, so `impact` of a PHP file lists no importers, of a PHP symbol says nothing uses it, and the graph shows PHP symbols with no edges, as for Python and SQL. `impact --changed` names a changed PHP file under `not TS/JS code`.
- A syntax error keeps what the parser recovers: the definitions around it stand, and a broken one is kept with the signature as far as it parsed (`function broken($a`).
- The one-time rebuild costs a cold index of every repo at the first call after the upgrade.
- `beacon doctor` checks the PHP grammar like the others.
- The release binary grew from 33,318,400 to 34,409,984 bytes on Windows (+1.1 MB for the PHP grammar).

## Changes

- **2026-11-17 (fourth audit L2):** a comment between the attributes and the declaration (`#[Route('/x')]`, then `/** … */` or `// …`, then `public function action()`) was read as the start of the signature, and a docblock there was lost. The signature now starts at the first token after the attributes that is not a comment, and the doc is the first text line of the `/** */` block above the attributes, else of one between them and the declaration. `SCHEMA_VERSION` goes from 9 to 10 (with the Rust and `filekind` changes of the same audit), so every index is rebuilt once.
- **2026-11-17 (PHP imports and uses):** PHP files now have import edges and a `uses` row (`src/index/php_uses.rs`, resolved by `src/imports/php.rs` through Composer's autoload maps and the names the files declare), so the consequence above that `impact` and the graph see no PHP uses no longer holds; the symbols are unchanged. The rules and limits are in decision [0041](0041-imports-and-uses-for-more-languages.md), section "PHP". `SCHEMA_VERSION` goes from 12 to 13.
- **2026-11-17 (fourth audit, left):** L12, the `*Test.php` rule being a case-sensitive suffix (`FooTest.PHP` stays code, a production class named `SpeedTest.php` becomes a test), stays as decided above: the case keeps `latest.php` code, and PHPUnit's convention is the suffix.
- **2026-11-30 (decision [0069](0069-self-uses-in-rust-python-php.md)):** the symbols are unchanged; a method's uses now hold `$this->m()`, `self::m()`, `static::m()` and `parent::m()`, and a class's name with a member is also a use without it, so `impact Class.method` lists the methods calling it through them. `method calls on objects ($this->m(), $obj->m())` becomes `method calls on objects other than $this ($obj->m())` in the `not seen` list. PHP's `FORMAT` goes from 1 to 2.

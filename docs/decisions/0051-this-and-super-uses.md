# 0051: In TypeScript and JavaScript, `this.m`, `super.m` and `C.m` are uses of the method

- **Date:** 2026-11-21
- **Status:** accepted

## Context

The indexer records, per symbol, the names it uses that are an import binding or a top-level symbol of the file, and `ns.member` on a namespace binding (decision [0031](0031-function-index-and-symbol-graph.md)). A member call through `this` named nothing: inside class `Turns`, `handle` calling `this.restartReason(…)` did not make `Turns.handle` a user of `Turns.restartReason`. So `impact Turns.restartReason`, `impact --changed` (its text and the `users` and `uses` of `--json`), packs and the `graph.*` answers missed every call between the methods of one class, and `impact Class.method` had only its approximate answer (the users of the class whose lines mention the method), which never lists the class's own methods. Dashboard, which reads `impact --changed --json` to tell what a change reaches, hit exactly this (the user's choice, 2026-11-21).

The indexer stores a class's `method_definition`s (methods, getters, setters, the constructor, static and `#private` ones) as symbols with the class as `parent`, right after the class (decision [0007](0007-what-the-indexer-stores.md)); fields are not symbols. A blob's rows come from the blob alone (0031), so a base class in another file can only be resolved in the symbol graph.

## Decision

TypeScript, TSX and JavaScript only. No new list in the `uses` row and no change to its encoding: a member of a class is a use `(owner, class name, member)`, which until now only a namespace binding had.

**What the indexer records** (`references` in `src/index/ts.rs`):

- **`this.m`** (a call, a read or an assignment, `this?.m`, `this.m?.()`, and `this['m']` with a string literal) inside a method, getter, setter, constructor, static method, static block or field initializer of a stored class `C`, when `C` declares a method `m` (the stored symbols `C.m`; `#m` as written): a use of `C` with member `m`, owned by the symbol holding it (a field initializer's is the class's). `this[expr]` gives nothing, and so does a member `C` does not declare (a field, an inherited method, a typo).
- **What `this` is** follows the language: an arrow function keeps it; a nested `function`, a function expression, a method of an object literal and a nested class (a class expression, or any class that is not stored) each start their own, and inside them `this.m` gives nothing.
- **`super.m`** (and `super['m']`) inside a stored class written `extends B`, `B` a plain name: a use of `B` with member `m` when `B` is an import binding (not a namespace) or a top-level class of the file that declares `m`. `extends ns.B`, `extends mixin(B)` and any other heritage give nothing; `super(…)` is not a use.
- **`C.m`**, `C` the name of a top-level class of the file and not hidden there, when `C` declares `m`: a use of `C` with member `m`, besides the use of `C` it already was (so the users of the class do not change).
- These uses are not hidden by a name declared inside the symbol (`this` and `super` are not names), and one inside the class's own lines (a field initializer) is kept although its owner is the class.

**How the symbol graph resolves them** (`src/symgraph.rs`): for a file whose language has `Imports::class_members` (TypeScript only), a use with a member whose name is not a namespace binding goes, as before, to the node its name reaches (a binding, else the file's top-level symbol), and then, when that node is a class, or a top-level symbol sharing its name with a class of the same file (`interface C` merged with `class C`), to every method of that class named the member (a getter and its setter both); else nowhere. A use of a method inside itself is no edge. For the other languages a member on a name that is not a namespace is still ignored, as before.

**What `impact` says** (`src/impact.rs`, `src/imports/mod.rs`): the users of a method are its own resolved users added to the approximate ones (the users of its class that mention it); for the other languages a method has no resolved users, so nothing changes. The first line of a TypeScript answer says `not seen: uses through an instance or object other than this and super, …`, and for a method `approximate: users of its class that mention <name>, and its uses through this, super and the class's name; …`.

**`SCHEMA_VERSION` 16 to 17**: the contents already indexed have no rows of the new form, so every index rebuilds once (docs/upgrading.md, "From 0.2.1 to 0.2.2").

## Consequences

- `impact Turns.restartReason` lists `Turns.handle`; `impact --changed` lists it among a changed method's users in its text and in the `users` of `--json`, and `handle`'s `uses` lists `Turns.restartReason`; `graph.symbol`, `graph.file` and the page draw the edges between a class's methods.
- **Not seen:** calls on other instances and objects (`const t = new Turns(); t.handle()`, `obj.method()`, a parameter typed as the class): telling what `t` is needs types, which the indexer does not have. Static calls through an imported class (`import { Turns } …; Turns.create()`) stay a use of the class only: recording a member on every binding read with a dot would grow the rows for every `z.object()`-style call into an external package, for one edge. Inherited methods through `this` (`this.m()` where only the base class declares `m`), a base class's base for `super.m`, class fields, classes that are not stored (in a namespace, a class expression), a quoted method name (`'m'() {}`) and a computed one.
- **Possible later work:** the same rule for Python's `self.m()` and `cls.m()`, PHP's `$this->m()`, `self::m()`, `static::m()` and `parent::m()`, and Rust's `self.m()` and `Self::m()`, each in its own extractor with its language's arm of `Imports::class_members`; `this.m` through the base class when the class does not declare `m`.
- The row of a file whose classes call their own methods grows by one use per (method, member) pair; files without `this` are unchanged.
- **Measured** (Windows, release, the test binaries of `dev` at `3da99bb` and of this change run alternately on a machine shared with other work). The 10,000-file corpus of `symbol_graph_build_timing` (`tests/graph.rs`) has no `this`, so it measures what the change costs code without it: the same 50,100 nodes and 69,998 edges; indexing 891, 923, 1,048 ms before and 900, 955, 884 ms after; the graph's first build 110.4, 139.0, 137.1 ms before and 110.4, 121.4, 110.2 ms after; later builds (median of four) 76.4, 79.7, 82.1 ms before and 75.2, 81.2, 77.2 ms after. The cold index of `tests/index_size.rs` (3,020 files, built from each tree's own sources, so the two corpora differ slightly: 37,784 and 37,608 symbols) took 5,518 and 4,681 ms before, 5,412 and 6,078 ms after, within the noise between runs; its `uses` table is 1.38 MB before and 1.37 MB after. Per `this` or `super` the walk does a set lookup and moves its cursor to the parent and back; `Node::parent`, which walks down from the root, is not used for it.

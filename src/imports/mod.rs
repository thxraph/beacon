//! The languages with imports and uses, and per language how a specifier written in a file
//! resolves to a file of the view. The one place a language plugs into the import graph, the
//! symbol graph, `impact` and the `graph.*` answers; what it extracts per blob is its
//! extractor's (`index::Extracted`). See decision 0041.

mod outside;
mod php;
mod python;
mod rust;
mod ts;

pub(crate) use outside::Outside;
pub(crate) use python::STATEMENT as PYTHON_STATEMENT;

use crate::git::Checkout;
use crate::store::{File, Store};
use anyhow::Result;
use std::collections::HashSet;

/// A language whose files have import edges and a `uses` row, named by its `index::LANGUAGES`
/// row.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Imports {
    TypeScript,
    Rust,
    Python,
    Php,
}

impl Imports {
    /// Whether a binding reaches every item of the file it names, whatever its visibility and
    /// with the items of the file's inline modules (Rust: the compiler checked visibility), or
    /// only exported top-level symbols (TypeScript).
    pub fn reaches_private(self) -> bool {
        match self {
            Imports::TypeScript => false,
            Imports::Rust => true,
            // `from m import _private` is allowed.
            Imports::Python => true,
            // Every top-level declaration is public; a binding names a class-like or function.
            Imports::Php => false,
        }
    }

    /// Whether a file that is not a test file may hold test code (its `uses` row's `tests`:
    /// Rust's `#[cfg(test)]` items), so that `impact` looks for it.
    pub fn has_test_code(self) -> bool {
        match self {
            Imports::TypeScript => false,
            Imports::Rust => true,
            Imports::Python => false,
            Imports::Php => false,
        }
    }

    /// Whether a use with a member on a name that is no namespace stands for a method of the
    /// class the name reaches (TypeScript's `this.m`, `C.m`, decision 0051; Python's
    /// `super().m`, `C.m`, and PHP's `parent::m()`, `C::m()`, decision 0069), and a use of the
    /// receiver (`uses::RECEIVER`) for a method of the owner's class, so a method has resolved
    /// users. For the others the member of such a use is not looked at.
    pub fn class_members(self) -> bool {
        match self {
            Imports::TypeScript => true,
            Imports::Rust => false,
            Imports::Python => true,
            Imports::Php => true,
        }
    }

    /// Whether a use with a member on a name that is no namespace (Rust's `Type::m`) also
    /// stands for the items named `m` of the type or trait the name reaches, those of its
    /// `impl` and `trait` blocks in any file, beside the type itself (decision 0063).
    pub fn type_members(self) -> bool {
        match self {
            Imports::TypeScript => false,
            Imports::Rust => true,
            Imports::Python => false,
            Imports::Php => false,
        }
    }

    /// Whether its extractor stores a member read from a method's receiver as a use named
    /// `uses::RECEIVER` (Rust's `self.m()`, Python's `self.m`, PHP's `$this->m()`; decision
    /// 0069), which the graph resolves from the owner. TypeScript names the class instead
    /// (decision 0051), so a class of its named `Self` stays a class.
    pub fn receiver_uses(self) -> bool {
        match self {
            Imports::TypeScript => false,
            Imports::Rust => true,
            Imports::Python => true,
            Imports::Php => true,
        }
    }

    /// Whether a member a class does not declare is looked up along its bases in Python's order
    /// (depth first and left to right, a class reached twice taken at its last place), stopping
    /// at a base outside the repo; else the used traits come first, then the base class, and a
    /// base outside the repo is passed over (PHP, Rust's traits, TypeScript's base class;
    /// decisions 0070 and 0078).
    pub fn ordered_bases(self) -> bool {
        match self {
            Imports::TypeScript => false,
            Imports::Rust => false,
            Imports::Python => true,
            Imports::Php => false,
        }
    }

    /// Whether its extractor stores a member read from the bases of a method's class, past the
    /// class itself, as a use named `uses::SUPER` (Python's `super().m`, decision 0070;
    /// TypeScript's `super.m`, decision 0078), which the graph looks up along the owner's
    /// class's bases.
    pub fn super_uses(self) -> bool {
        match self {
            Imports::TypeScript => true,
            Imports::Rust => false,
            Imports::Python => true,
            Imports::Php => false,
        }
    }

    /// The language's name and the uses of a method `class_members` resolves, for the first
    /// line of `impact <symbol>`; `None` without such uses (Rust's are its type's, decision
    /// 0063).
    pub fn member_uses(self) -> Option<(&'static str, &'static str)> {
        match self {
            Imports::TypeScript => Some((
                "TypeScript",
                "this, super and the class's name, its subclasses' included, and as a member of any other value (x.m) in the files that use its class",
            )),
            Imports::Rust => None,
            Imports::Python => Some((
                "Python",
                "self, cls, super() and the class's name, its subclasses' included",
            )),
            Imports::Php => Some((
                "PHP",
                "$this, self, static, parent and the class's name, its subclasses' and its trait's users' included",
            )),
        }
    }

    /// The first line of `impact <symbol>`: what the answer is based on and what it cannot see.
    pub fn seen(self) -> &'static str {
        match self {
            Imports::TypeScript => {
                "from resolved imports and re-exports; not seen: uses through an object other than a namespace import (a method's through an instance are looked for only in the files that use its class), aliases not in a tsconfig or jsconfig, external packages"
            }
            Imports::Rust => {
                "from resolved use paths, modules and re-exports; not seen: method calls on values other than self, macros defined in other files, #[path] modules, external crates"
            }
            Imports::Python => {
                "from resolved imports, module attribute chains and re-exports; not seen: method calls on instances other than self and cls, dynamic imports, names in strings, packages outside the repo"
            }
            Imports::Php => {
                "from resolved use statements, namespaces, Composer autoload maps and includes; not seen: method calls on objects other than $this ($obj->m()), names in strings and docblocks, dynamic includes, vendor packages"
            }
        }
    }
}

/// The language with imports of the file at `path`, by its extension.
pub fn of(path: &str) -> Option<Imports> {
    crate::index::imports_of(path)
}

/// What each language reads from the whole view to resolve specifiers: TypeScript's workspace
/// packages and tsconfig aliases, Rust's crates, Python's package roots, PHP's Composer autoload
/// maps and declared names. Read once per import graph.
pub struct Context {
    ts: ts::Context,
    rust: rust::Crates,
    python: python::Packages,
    php: php::Autoload,
}

impl Context {
    /// Reads the view's `files` (in path order); `paths` are the paths specifiers may name (a
    /// deleted file among them, for `impact --changed`). A language reads nothing in a view
    /// without its files.
    pub fn read(
        store: &Store,
        checkout: &Checkout,
        files: &[File],
        paths: &HashSet<&str>,
    ) -> Result<Context> {
        Ok(Context {
            ts: ts::Context::read(checkout, files, paths)?,
            rust: rust::Crates::read(store, checkout, files, paths)?,
            python: python::Packages::read(store, checkout, files, paths)?,
            php: php::Autoload::read(store, checkout, files, paths)?,
        })
    }

    /// The resolver for the importing files `files` (the same files, in the same order).
    pub fn resolver<'c>(&'c self, files: &[File]) -> Resolver<'c> {
        Resolver {
            ts: self.ts.resolver(files),
            rust: &self.rust,
            python: &self.python,
            php: &self.php,
        }
    }
}

/// Resolves specifiers for the files a `Context` was made for, by their index.
pub struct Resolver<'c> {
    ts: ts::Resolver<'c>,
    rust: &'c rust::Crates,
    python: &'c python::Packages,
    php: &'c php::Autoload,
}

impl Resolver<'_> {
    /// The file of `paths` that `spec`, written in the file `from` (at index `at` of the files),
    /// names, and whether the specifier names that file as a whole (a Rust or Python module path
    /// naming a module's file, as against an item inside it), so that a binding of it is a
    /// namespace.
    /// `None`: it names no file of the view. `buf` is scratch space.
    pub fn resolve<'a>(
        &'a self,
        at: usize,
        from: &str,
        spec: &str,
        paths: &HashSet<&'a str>,
        buf: &mut String,
    ) -> Option<(&'a str, bool)> {
        // No fallback arm: a language added to `Imports` without its arm here does not compile
        // (fifth audit R6). A file of no language with imports has no import edges; it is
        // answered as TypeScript's, as before.
        match of(from) {
            Some(Imports::Rust) => self.rust.resolve(from, spec, paths),
            Some(Imports::Python) => self.python.resolve(from, spec, paths),
            Some(Imports::Php) => self.php.resolve(from, spec, paths, buf),
            Some(Imports::TypeScript) | None => self
                .ts
                .resolve(at, from, spec, paths, buf)
                .map(|p| (p, false)),
        }
    }
}

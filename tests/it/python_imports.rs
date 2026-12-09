//! Python imports and uses (decision 0041): extraction of every import and use form, resolution
//! of module paths through package roots (the repo root, a `src/` layout, `__init__.py` chains,
//! roots a `pyproject.toml`, `setup.cfg` or `setup.py` declares, namespace packages, relative
//! imports); the symbol graph; `impact` for a file, a symbol and the uncommitted change; the
//! `graph.*` methods; and a repo of Python, TypeScript and Rust together. Everything runs on
//! throwaway git repos with synthetic Python.

use crate::common;

use beacon::git::{self, Checkout};
use beacon::impact::{Graph, Target, impact};
use beacon::index::Extractor;
use beacon::index::uses::{Binding, Export, Use};
use beacon::ops::Ops;
use beacon::profile::Repo;
use beacon::store::{self, Store};
use beacon::symgraph::SymbolGraph;
use common::{git, write};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

/// A fresh folder holding `repo/` (with `files` committed) and `home/`.
fn setup(name: &str, files: &[(&str, &str)]) -> (PathBuf, PathBuf, PathBuf) {
    let (dir, repo) = common::repo("python", name);
    for (path, content) in files {
        write(&repo, path, content);
    }
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "one"]);
    let home = dir.join("home");
    std::fs::create_dir_all(&home).unwrap();
    (dir, repo, home)
}

/// Syncs and indexes the worktree, loads its profile and modules, and builds both graphs.
fn refresh(store: &mut Store, home: &Path, root: &Path) -> (Checkout, Repo, Graph, SymbolGraph) {
    let c = git::discover(root).unwrap();
    store::sync(store, &c).unwrap();
    beacon::index::index_worktree(store, &c).unwrap();
    let repo = Repo::load(home, store, &c).unwrap();
    let graph = Graph::build(store, &c).unwrap();
    let sg = SymbolGraph::build(store, &c, &graph).unwrap();
    (c, repo, graph, sg)
}

fn open(home: &Path) -> Store {
    Store::open(&home.join("index.db")).unwrap()
}

fn ask(store: &Store, c: &Checkout, repo: &Repo, graph: &Graph, target: &str) -> String {
    let t = Target {
        target: target.to_string(),
        budget: None,
        ..Default::default()
    };
    impact(store, c, repo, graph, &t).unwrap()
}

/// A node as `path#name`, `path#Parent.name`, or `path` for a file's own node.
fn label(sg: &SymbolGraph, id: u32) -> String {
    let n = sg.node(id);
    let f = &sg.files()[n.file];
    match n.symbol {
        Some(k) => {
            let s = f.symbol(k);
            match &s.parent {
                Some(p) => format!("{}#{p}.{}", f.path, s.name),
                None => format!("{}#{}", f.path, s.name),
            }
        }
        None => f.path.clone(),
    }
}

/// The node of the symbol `name` (with `parent`) of `path`.
fn node(sg: &SymbolGraph, path: &str, parent: Option<&str>, name: &str) -> u32 {
    let i = sg.file_of(path).expect(path);
    let k = sg.files()[i]
        .symbols()
        .position(|s| s.name == name && s.parent.as_deref() == parent)
        .expect(name);
    sg.symbol_node(i, k)
}

fn users(sg: &SymbolGraph, path: &str, parent: Option<&str>, name: &str) -> Vec<String> {
    let id = node(sg, path, parent, name);
    sg.used_by(id).iter().map(|&u| label(sg, u)).collect()
}

fn used(sg: &SymbolGraph, path: &str, parent: Option<&str>, name: &str) -> Vec<String> {
    let id = node(sg, path, parent, name);
    sg.uses(id).iter().map(|&u| label(sg, u)).collect()
}

/// `impact` through the in-process daemon handler.
fn impact_of(ops: &Ops, root: &Path, target: &str) -> String {
    let params = json!({"cwd": root.to_string_lossy(), "target": target});
    ops.handle("impact", params)
        .unwrap()
        .as_str()
        .unwrap()
        .to_string()
}

fn method(ops: &Ops, root: &Path, name: &str, mut params: Value) -> Value {
    params["cwd"] = json!(root.to_string_lossy());
    ops.handle(name, params).unwrap()
}

const PY_SEEN: &str = "from resolved imports, module attribute chains and re-exports; not seen: method calls on instances other than self and cls, dynamic imports, names in strings, packages outside the repo";

// --- Extraction ---

fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures")
            .join(name),
    )
    .unwrap()
}

fn bind(local: &str, imported: &str, spec: &str) -> Binding {
    Binding {
        local: local.into(),
        imported: imported.into(),
        spec: spec.into(),
        owner: None,
    }
}

fn bind_in(owner: u32, local: &str, imported: &str, spec: &str) -> Binding {
    Binding {
        owner: Some(owner),
        ..bind(local, imported, spec)
    }
}

fn export(name: &str, target: &str, spec: &str) -> Export {
    Export {
        name: name.into(),
        target: target.into(),
        spec: Some(spec.into()),
    }
}

fn use_(owner: Option<u32>, name: &str, member: Option<&str>) -> Use {
    Use {
        owner,
        name: name.into(),
        member: member.map(str::to_string),
    }
}

#[test]
fn python_imports_and_uses_of_every_form() {
    let got = Extractor::default().extract("pkg/shop/cart.py", &fixture("uses.py"));
    let names: Vec<(&str, Option<&str>)> = got
        .symbols
        .iter()
        .map(|s| (s.name.as_str(), s.parent.as_deref()))
        .collect();
    assert_eq!(
        names,
        [
            ("Cart", None),
            ("total", Some("Cart")),
            ("add", Some("Cart")),
            ("helper", None),
            ("shadow", None),
            ("deep", None),
        ]
    );
    // Every specifier once, in the order first written: a module path, relative ones with their
    // dots, a `from` import's specifier through each name it imports, the chains written on a
    // module an `import` bound; `__future__` has none. An `import a.b` statement also gives
    // `import a.b`, the file it loads (sixth audit X6).
    assert_eq!(
        got.imports,
        [
            "os",
            "pkg.store.files",
            "import pkg.store.files",
            "pkg.budget",
            "import pkg.budget",
            ".sibling",
            "..parent_name",
            ".models.Item",
            ".models.Order",
            "..core.engine",
            "typing.TYPE_CHECKING",
            "pkg.types.Kind",
            ".lazy.load",
            "pkg.budget.track",
            "pkg.budget.LIMIT",
            "pkg.store.files.count",
            "os.getcwd",
            "pkg.store.files.Reader",
            "pkg.budget.cut",
        ]
    );
    let u = got.uses;
    assert_eq!(
        u.bindings,
        [
            bind("os", "os", "os"),
            // `import a.b.c` binds the chain as written.
            bind("pkg.store.files", "files", "pkg.store.files"),
            bind("budget", "budget", "pkg.budget"),
            bind("sibling", "sibling", ".sibling"),
            bind("renamed", "parent_name", "..parent_name"),
            bind("Item", "Item", ".models.Item"),
            bind("Purchase", "Order", ".models.Order"),
            bind("*", "*", "..core.engine"),
            bind("TYPE_CHECKING", "TYPE_CHECKING", "typing.TYPE_CHECKING"),
            // Under `if TYPE_CHECKING:` still a binding of the file.
            bind("Kind", "Kind", "pkg.types.Kind"),
            // An import in a function binds for that function alone.
            bind_in(3, "load", "load", ".lazy.load"),
            // A chain on a module an `import` bound gets a binding named by the chain as
            // written, its specifier the module path cut after the name it reaches: the first
            // capitalized name after the imported module, else the last.
            bind("budget.track", "track", "pkg.budget.track"),
            bind("budget.LIMIT", "LIMIT", "pkg.budget.LIMIT"),
            bind("pkg.store.files.count", "count", "pkg.store.files.count"),
            bind("os.getcwd", "getcwd", "os.getcwd"),
            bind("pkg.store.files.Reader", "Reader", "pkg.store.files.Reader"),
            bind("pkg.budget.cut", "cut", "pkg.budget.cut"),
        ]
    );
    // Every name a file-level import binds is a name of the module, so another file may import
    // it from there: a re-export. `import a.b.c` binds `a`, which is no specifier of the file.
    assert_eq!(
        u.exports,
        [
            export("os", "os", "os"),
            export("budget", "budget", "pkg.budget"),
            export("sibling", "sibling", ".sibling"),
            export("renamed", "parent_name", "..parent_name"),
            export("Item", "Item", ".models.Item"),
            export("Purchase", "Order", ".models.Order"),
            export("*", "*", "..core.engine"),
            export("TYPE_CHECKING", "TYPE_CHECKING", "typing.TYPE_CHECKING"),
            export("Kind", "Kind", "pkg.types.Kind"),
        ]
    );
    assert_eq!(
        u.uses,
        [
            // The file's own code.
            use_(None, "Cart", None),
            use_(None, "TYPE_CHECKING", None),
            use_(None, "helper", None),
            // A decorator, a base class (also as the class's base, decision 0070; a metaclass
            // is none), a metaclass the glob import may give, and the class body.
            use_(Some(0), "Item", None),
            use_(Some(0), "Item", Some("^0")),
            use_(Some(0), "Meta", None),
            use_(Some(0), "budget.LIMIT", None),
            use_(Some(0), "budget.track", None),
            // A parameter's annotation; `self` and `int` are not uses.
            use_(Some(1), "Kind", None),
            use_(Some(1), "helper", None),
            use_(Some(1), "pkg.store.files.count", None),
            // An attribute of an imported name: the name, and the member.
            use_(Some(2), "Purchase", None),
            use_(Some(2), "Purchase", Some("check")),
            use_(Some(3), "load", None),
            use_(Some(3), "os.getcwd", None),
            use_(Some(3), "renamed", None),
            use_(Some(3), "sibling", None),
            use_(Some(3), "sibling", Some("run")),
            // `helper` is used before the local of that name; the parameter `sibling` and the
            // loop variable `Item` hide the imports; `print` is a builtin.
            use_(Some(4), "engine_name", None),
            use_(Some(4), "helper", None),
            use_(Some(5), "pkg.budget.cut", None),
            use_(Some(5), "pkg.store.files.Reader", None),
        ]
    );
    assert!(u.tests.is_empty());
}

/// The symbols (by name) the top-level symbol `name` uses, as (name, member).
fn uses_of(got: &beacon::index::Extracted, name: &str) -> Vec<(String, Option<String>)> {
    let k = got
        .symbols
        .iter()
        .position(|s| s.name == name && s.parent.is_none())
        .expect(name) as u32;
    got.uses
        .uses
        .iter()
        .filter(|u| u.owner == Some(k))
        .map(|u| (u.name.clone(), u.member.clone()))
        .collect()
}

fn named(name: &str, member: Option<&str>) -> (String, Option<String>) {
    (name.to_string(), member.map(str::to_string))
}

/// A local name hides the uses of that name written after its binding in its scope only (the
/// fifth audit's U1, for Python).
#[test]
fn python_locals_hide_only_later_names_in_their_scope() {
    let src = "from app import store, helper, tokens, Kind

def param(store):
    return store.files() + helper()

def later():
    a = helper()
    helper = 3
    return helper

def same(tokens=tokens):
    tokens = tokens(1)
    return tokens

def lam():
    f = lambda helper: helper + 1
    return f(helper())

def comp(xs):
    return [tokens for tokens in xs] + tokens()

def loops(xs):
    for helper in xs:
        pass
    return helper

def handlers():
    with open('x') as store:
        store.read()
    try:
        pass
    except Kind as tokens:
        tokens.args
    return helper()

def walrus():
    if (helper := 1):
        return helper

def matcher(v):
    match v:
        case Kind(tokens=t):
            return t + helper()
        case store:
            return store

def nested():
    def helper():
        return 1
    return helper()

def outer_uses():
    def inner(store):
        return store
    return store.files()

class Holder:
    store = store
    other = store.files()
";
    let got = Extractor::default().extract("app/a.py", src.as_bytes());
    // The parameter hides the module, also as an attribute chain's head.
    assert_eq!(uses_of(&got, "param"), [named("helper", None)]);
    // `helper()` is called before the local is assigned.
    assert_eq!(uses_of(&got, "later"), [named("helper", None)]);
    // A default is evaluated outside the function; in the body the parameter hides the name.
    assert_eq!(uses_of(&got, "same"), [named("tokens", None)]);
    // A lambda's parameter is seen inside the lambda only.
    assert_eq!(uses_of(&got, "lam"), [named("helper", None)]);
    // A comprehension's variable is seen inside the comprehension only.
    assert_eq!(uses_of(&got, "comp"), [named("tokens", None)]);
    // A loop variable stays after the loop.
    assert!(uses_of(&got, "loops").is_empty());
    // `with … as` and `except … as` bind after them.
    assert_eq!(
        uses_of(&got, "handlers"),
        [named("Kind", None), named("helper", None)]
    );
    assert!(uses_of(&got, "walrus").is_empty());
    // A class pattern is a use; a capture binds for what follows.
    assert_eq!(
        uses_of(&got, "matcher"),
        [named("Kind", None), named("helper", None)]
    );
    // A nested function's name is local; its parameter hides nothing outside it.
    assert!(uses_of(&got, "nested").is_empty());
    assert_eq!(
        uses_of(&got, "outer_uses"),
        [named("store", None), named("store", Some("files"))]
    );
    // A class body's assignment hides what follows it in the class body.
    assert_eq!(uses_of(&got, "Holder"), [named("store", None)]);
}

#[test]
fn python_glob_imports_keep_any_name_but_builtins() {
    let src = "from .parts import *
from os.path import *

def pick(k: Kind) -> int:
    return len(helper(k)) + Shape.area() + __name__
";
    let got = Extractor::default().extract("app/a.py", src.as_bytes());
    assert_eq!(got.imports, [".parts", "os.path"]);
    assert_eq!(
        got.uses.bindings,
        [bind("*", "*", ".parts"), bind("*", "*", "os.path")]
    );
    assert_eq!(
        uses_of(&got, "pick"),
        [
            named("Kind", None),
            named("Shape", None),
            named("helper", None)
        ]
    );
    // Without a glob only the file's own names and bindings are kept.
    let got = Extractor::default().extract(
        "app/b.py",
        b"def f():\n    return g() + unknown() + len([])\n\ndef g():\n    return f\n",
    );
    assert_eq!(uses_of(&got, "f"), [named("g", None)]);
    assert_eq!(uses_of(&got, "g"), [named("f", None)]);
}

/// As deep as `beacon::index::MAX_DEPTH` allows (one level of the tree per level here) each
/// form is extracted; 30,000 levels give nothing (the depth limit, 2026-11-24), and no overflow.
#[test]
fn python_nested_deeper_than_the_stack_does_not_overflow_it() {
    let sources = |depth: usize| {
        let chain = format!(
            "import a\ndef f():\n    return a{}\ndef after():\n    pass\n",
            ".b".repeat(depth)
        );
        let parens = format!(
            "def f():\n    return {}x{}\ndef after():\n    pass\n",
            "(".repeat(depth),
            ")".repeat(depth)
        );
        [chain, parens]
    };
    for src in sources(30_000) {
        let got = Extractor::default().extract("deep.py", src.as_bytes());
        assert_eq!(got, beacon::index::Extracted::default());
    }
    for src in sources(beacon::index::MAX_DEPTH - 20) {
        let got = Extractor::default().extract("deep.py", src.as_bytes());
        assert!(got.symbols.iter().any(|s| s.name == "after"));
    }
}

// --- Resolution ---

/// A flat layout: a regular package with relative imports and a module named like the
/// standard library's, a namespace package, a script folder, tests.
fn flat() -> Vec<(&'static str, &'static str)> {
    vec![
        ("app/__init__.py", "from .core import Engine\n"),
        (
            "app/core.py",
            "import logging\n\n\nclass Engine:\n    def run(self):\n        return start()\n\n\ndef start():\n    \"\"\"Starts.\"\"\"\n    return 1\n",
        ),
        ("app/logging.py", "def log():\n    pass\n"),
        ("app/util/__init__.py", "\"\"\"Utilities.\"\"\"\n"),
        ("app/util/text.py", "def slug(s):\n    return s.lower()\n"),
        (
            "app/views.py",
            "import os\nimport json\nimport requests\nfrom . import core\nfrom . import Engine\nfrom .util.text import slug\nfrom .util import text\nfrom .. import nothing\n\n\ndef page():\n    return core.start() + slug(\"A\") + text.slug(\"b\")\n",
        ),
        ("nsp/tools/fmt.py", "def fmt(x):\n    return str(x)\n"),
        (
            "scripts/run.py",
            "import app.views\nimport nsp.tools.fmt as f\nfrom app import Engine\nfrom helpers import assist\n\n\ndef main():\n    Engine().run()\n    app.views.page()\n    f.fmt(1)\n    assist()\n",
        ),
        ("scripts/helpers.py", "def assist():\n    return 2\n"),
        (
            "tests/test_core.py",
            "from app.core import Engine, start\n\n\ndef test_start():\n    assert start() == 1\n\n\ndef test_engine():\n    assert Engine().run() == 1\n",
        ),
        ("tests/conftest.py", "import pytest\n"),
    ]
}

#[test]
fn a_flat_layout_relative_imports_and_namespace_packages_resolve() {
    let (_dir, repo, home) = setup("flat", &flat());
    let mut store = open(&home);
    let (_c, _r, graph, _sg) = refresh(&mut store, &home, &repo);
    let imports = |p: &str| graph.imports(p);
    // `.core.Engine` names the module `core`.
    assert_eq!(imports("app/__init__.py"), ["app/core.py"]);
    // `import logging` inside the package is the standard library's, not `app/logging.py`.
    assert!(imports("app/core.py").is_empty());
    // `from . import core` names the module; `from . import Engine` a name of the package's
    // `__init__.py`; `..` above the repo and the external modules name nothing.
    assert_eq!(
        imports("app/views.py"),
        ["app/__init__.py", "app/core.py", "app/util/text.py"]
    );
    // Through a namespace package (`nsp/` has no `__init__.py`), the package's `__init__.py`,
    // and the script's own folder.
    assert_eq!(
        imports("scripts/run.py"),
        [
            "app/__init__.py",
            "app/views.py",
            "nsp/tools/fmt.py",
            "scripts/helpers.py"
        ]
    );
    assert_eq!(imports("tests/test_core.py"), ["app/core.py"]);
    assert!(imports("tests/conftest.py").is_empty());
}

#[test]
fn a_src_layout_resolves() {
    let (_dir, repo, home) = setup("src", &src_layout());
    let mut store = open(&home);
    let (_c, _r, graph, _sg) = refresh(&mut store, &home, &repo);
    assert_eq!(graph.imports("src/shop/cart.py"), ["src/shop/money.py"]);
    assert_eq!(graph.imports("tests/test_cart.py"), ["src/shop/cart.py"]);
    // `tests/shop/` is a folder of its own: `shop` is still `src/shop`.
    assert_eq!(
        graph.imports("tests/shop/test_money.py"),
        ["src/shop/money.py"]
    );
    // `src` itself can head an import too.
    assert_eq!(graph.imports("tools/report.py"), ["src/shop/money.py"]);
}

fn src_layout() -> Vec<(&'static str, &'static str)> {
    vec![
        ("pyproject.toml", "[project]\nname = \"shop\"\n"),
        ("src/shop/__init__.py", "\"\"\"Shop.\"\"\"\n"),
        (
            "src/shop/cart.py",
            "from shop.money import cents\n\n\ndef total(items):\n    return sum(cents(i) for i in items)\n",
        ),
        ("src/shop/money.py", "def cents(x):\n    return x * 100\n"),
        (
            "tests/test_cart.py",
            "from shop.cart import total\n\n\ndef test_total():\n    assert total([1]) == 100\n",
        ),
        (
            "tests/test_money.py",
            "from shop.cart import total\n\n\ndef test_via_cart():\n    assert total([2]) == 200\n",
        ),
        (
            "tests/shop/test_money.py",
            "import shop.money\n\n\ndef test_cents():\n    assert shop.money.cents(1) == 100\n",
        ),
        (
            "tools/report.py",
            "from src.shop.money import cents\n\n\ndef report():\n    return cents(3)\n",
        ),
    ]
}

#[test]
fn declared_package_roots_resolve() {
    let (_dir, repo, home) = setup(
        "declared",
        &[
            (
                "pyproject.toml",
                "[tool.setuptools]\npackage-dir = {\"\" = \"lib\", \"alias\" = \"vendor/real\"}\n\n[tool.poetry]\npackages = [{ include = \"acme\", from = \"code\" }]\n",
            ),
            ("lib/kit/money.py", "def cents():\n    return 1\n"),
            ("vendor/real/__init__.py", "def thing():\n    return 1\n"),
            ("vendor/real/part.py", "def piece():\n    return 1\n"),
            ("code/acme/x.py", "def ax():\n    return 1\n"),
            (
                "setup.cfg",
                "[metadata]\nname = t\n\n[options]\npackage_dir =\n    =pysrc\n",
            ),
            ("pysrc/cfgpkg/y.py", "def why():\n    return 1\n"),
            (
                "tools/setup.py",
                "from setuptools import setup\n\nsetup(name=\"t\", package_dir={\"\": \"tsrc\"})\n",
            ),
            ("tools/tsrc/tpkg/z.py", "def zed():\n    return 1\n"),
            ("tools/run.py", "from tpkg.z import zed\n"),
            (
                "other/setup.py",
                "from setuptools import setup\n\nsetup(name=\"o\", package_dir=dirs())\n",
            ),
            ("other/osrc/opkg/w.py", "def w():\n    return 1\n"),
            (
                "main.py",
                "from kit.money import cents\nfrom alias import thing\nfrom alias.part import piece\nfrom acme.x import ax\nfrom cfgpkg.y import why\nfrom tpkg.z import zed\nfrom opkg.w import w\nfrom undeclared.q import q\n",
            ),
            ("elsewhere/undeclared/q.py", "def q():\n    return 1\n"),
        ],
    );
    let mut store = open(&home);
    let (_c, _r, graph, _sg) = refresh(&mut store, &home, &repo);
    // `package-dir`'s root and named package, poetry's `from`, `setup.cfg`'s and a literal
    // `setup.py` `package_dir`; not one `setup.py` computes, and not a folder nothing declares.
    // A root another project declares (`tools/setup.py`) is that project's alone (sixth audit
    // X5).
    assert_eq!(
        graph.imports("main.py"),
        [
            "code/acme/x.py",
            "lib/kit/money.py",
            "pysrc/cfgpkg/y.py",
            "vendor/real/__init__.py",
            "vendor/real/part.py",
        ]
    );
    assert_eq!(graph.imports("tools/run.py"), ["tools/tsrc/tpkg/z.py"]);
}

// --- The symbol graph ---

#[test]
fn uses_resolve_through_imports_chains_and_re_exports() {
    let (_dir, repo, home) = setup("symbols", &flat());
    let mut store = open(&home);
    let (_c, _r, _graph, sg) = refresh(&mut store, &home, &repo);
    // In its own file, through a module bound by `from . import core`, and by name.
    assert_eq!(
        users(&sg, "app/core.py", None, "start"),
        [
            "app/core.py#Engine.run",
            "app/views.py#page",
            "tests/test_core.py#test_start"
        ]
    );
    // Through the package's re-export `from .core import Engine`.
    assert_eq!(
        users(&sg, "app/core.py", None, "Engine"),
        ["scripts/run.py#main", "tests/test_core.py#test_engine"]
    );
    // A chain on a module `import app.views` bound, one on an aliased module, a name from the
    // script's folder, a re-exported class.
    assert_eq!(
        used(&sg, "scripts/run.py", None, "main"),
        [
            "app/core.py#Engine",
            "app/views.py#page",
            "nsp/tools/fmt.py#fmt",
            "scripts/helpers.py#assist"
        ]
    );
    // By name and through the module `text`; the module itself too.
    assert_eq!(
        used(&sg, "app/views.py", None, "page"),
        [
            "app/core.py",
            "app/core.py#start",
            "app/util/text.py",
            "app/util/text.py#slug"
        ]
    );
}

// --- impact ---

const PYTEST: &str = "[tests]\ncommand = \"pytest {files}\"\n";

#[test]
fn impact_of_a_python_file_and_symbol_with_their_tests() {
    let (_dir, repo, home) = setup("impact", &src_layout());
    write(&home, "profiles/repo.toml", PYTEST);
    let mut store = open(&home);
    let (c, r, graph, _sg) = refresh(&mut store, &home, &repo);
    // Test files by name, `tests/<package>/test_<module>.py` and `tests/test_<module>.py`,
    // before the importers' tests.
    assert_eq!(
        ask(&store, &c, &r, &graph, "src/shop/money.py"),
        "src/shop/money.py
imported by 3 files, 1 of them tests:
  src/shop/cart.py
  tools/report.py
  tests/shop/test_money.py
tests to run (3):
  tests/shop/test_money.py  same name
  tests/test_money.py  same name
  tests/test_cart.py  imports an importer
run: pytest tests/shop/test_money.py tests/test_money.py tests/test_cart.py"
    );
    let h = &git(&repo, &["hash-object", "src/shop/money.py"])[..7];
    assert_eq!(
        ask(&store, &c, &r, &graph, "cents"),
        format!(
            "{PY_SEEN}
src/shop/money.py:1-2  def cents(x)  [{h}]
3 uses in 3 files, 1 of them tests:
  src/shop/cart.py:4-5  total
  tools/report.py:4-5  report
  tests/shop/test_money.py:4-5  test_cents
tests to run (3):
  tests/shop/test_money.py  same name
  tests/test_money.py  same name
  tests/test_cart.py  imports a user
run: pytest tests/shop/test_money.py tests/test_money.py tests/test_cart.py"
        )
    );
}

/// `impact --changed` through the in-process daemon handler.
fn changed(ops: &Ops, root: &Path) -> String {
    impact_of(ops, root, "--changed")
}

#[test]
fn impact_of_a_python_edit_and_a_deleted_module() {
    let (_dir, repo, home) = setup("changed", &flat());
    write(&home, "profiles/repo.toml", PYTEST);
    let ops = Ops::open(&home).unwrap();
    assert_eq!(changed(&ops, &repo), "nothing changed against HEAD");
    write(
        &repo,
        "app/core.py",
        &flat()[1].1.replace("return 1\n", "return 2\n"),
    );
    let h = &git(&repo, &["hash-object", "app/core.py"])[..7];
    assert_eq!(
        changed(&ops, &repo),
        format!(
            "1 file changed against HEAD: 1 symbol changed, 0 added, 0 removed
app/core.py:9-11  def start()  # Starts.  [{h}]
changed, 3 uses in 3 files, 1 of them tests:
  app/core.py:5-6  Engine.run
  app/views.py:11-12  page
  tests/test_core.py:4-5  test_start
tests to run (1):
  tests/test_core.py  same name
run: pytest tests/test_core.py"
        )
    );
    git(&repo, &["checkout", "-q", "--", "app/core.py"]);
    git(&repo, &["rm", "-q", "app/util/text.py"]);
    let got = changed(&ops, &repo);
    assert!(
        got.contains("app/util/text.py\ndeleted, imported by 1 file:\n  app/views.py\n"),
        "{got}"
    );
}

// --- The graph methods ---

#[test]
fn graph_methods_on_a_python_repo() {
    let (_dir, repo, home) = setup("graph", &flat());
    let ops = Ops::open(&home).unwrap();
    let file = method(&ops, &repo, "graph.file", json!({"path": "app/core.py"}));
    let paths = |v: &Value| -> Vec<String> {
        v.as_array()
            .unwrap()
            .iter()
            .map(|x| {
                x["path"]
                    .as_str()
                    .unwrap_or_else(|| x.as_str().unwrap())
                    .to_string()
            })
            .collect()
    };
    assert_eq!(
        paths(&file["importers"]),
        ["app/__init__.py", "app/views.py", "tests/test_core.py"]
    );
    let start = file["symbols"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["name"] == "start")
        .unwrap();
    assert_eq!(start["used_by"], 3);
    let symbol = method(&ops, &repo, "graph.symbol", json!({"target": "slug"}));
    let names = |v: &Value| -> Vec<String> {
        v.as_array()
            .unwrap()
            .iter()
            .map(|x| {
                x["pointer"]
                    .as_str()
                    .unwrap()
                    .split("  ")
                    .next()
                    .unwrap()
                    .to_string()
            })
            .collect()
    };
    assert_eq!(names(&symbol["used_by"]), ["app/views.py:11-12"]);
}

// --- Python beside TypeScript and Rust ---

#[test]
fn python_typescript_and_rust_in_one_repo_each_resolve_their_own() {
    let (_dir, repo, home) = setup(
        "mixed",
        &[
            ("Cargo.toml", "[package]\nname = \"kit\"\n"),
            ("src/lib.rs", "pub mod budget;\n"),
            ("src/budget.rs", "pub fn tokens() -> usize {\n    1\n}\n"),
            (
                "tests/budget.rs",
                "#[test]\nfn t() {\n    kit::budget::tokens();\n}\n",
            ),
            (
                "web/src/tokens.ts",
                "export function tokens(s: string): number {\n  return s.length;\n}\n",
            ),
            (
                "web/src/tokens.test.ts",
                "import { tokens } from './tokens';\ntest('t', () => tokens('a'));\n",
            ),
            ("py/app/__init__.py", ""),
            ("py/app/tokens.py", "def tokens(s):\n    return len(s)\n"),
            (
                "py/tests/test_tokens.py",
                "from app.tokens import tokens\n\n\ndef test_tokens():\n    assert tokens(\"a\") == 1\n",
            ),
        ],
    );
    write(
        &home,
        "profiles/repo.toml",
        "[tests]\ncommand = \"vitest run {files}\"\n",
    );
    let ops = Ops::open(&home).unwrap();
    let py = &git(&repo, &["hash-object", "py/app/tokens.py"])[..7];
    let rs = &git(&repo, &["hash-object", "src/budget.rs"])[..7];
    let ts = &git(&repo, &["hash-object", "web/src/tokens.ts"])[..7];
    const RUST_SEEN: &str = "from resolved use paths, modules and re-exports; not seen: method calls on values other than self, macros defined in other files, #[path] modules, external crates";
    const TS_SEEN: &str = "from resolved imports and re-exports; not seen: uses through an object other than a namespace import (a method's through an instance are looked for only in the files that use its class), aliases not in a tsconfig or jsconfig, external packages";
    // Each language resolves its own; the `run:` line hands no `.py` or `.rs` file to the
    // TypeScript runner.
    assert_eq!(
        impact_of(&ops, &repo, "tokens"),
        format!(
            "{PY_SEEN}
{RUST_SEEN}
{TS_SEEN}
py/app/tokens.py:1-2  def tokens(s)  [{py}]
1 use in 1 file, 1 of them tests:
  py/tests/test_tokens.py:4-5  test_tokens
tests to run (1):
  py/tests/test_tokens.py  same name
src/budget.rs:1-3  pub fn tokens() -> usize  [{rs}]
1 use in 1 file, 1 of them tests:
  tests/budget.rs:1-4  t
tests to run (1):
  tests/budget.rs  same name
web/src/tokens.ts:1-3  function tokens(s: string): number  [{ts}]
1 use in 1 file, 1 of them tests:
  web/src/tokens.test.ts
tests to run (1):
  web/src/tokens.test.ts  same name
run: vitest run web/src/tokens.test.ts
run the Rust tests: cargo test --test budget
run the Python tests: pytest py/tests/test_tokens.py"
        )
    );
    write(
        &repo,
        "py/app/tokens.py",
        "def tokens(s):\n    return len(s) + 1\n",
    );
    let got = changed(&ops, &repo);
    assert!(
        got.starts_with("1 file changed against HEAD: 1 symbol changed, 0 added, 0 removed\n"),
        "{got}"
    );
    assert!(
        got.ends_with("tests to run (1):\n  py/tests/test_tokens.py  same name\nrun the Python tests: pytest py/tests/test_tokens.py"),
        "{got}"
    );
}

/// A Python command takes the Python tests; another language's test goes on a line of its own.
#[test]
fn a_python_test_command_takes_the_python_tests() {
    let (_dir, repo, home) = setup("command", &src_layout());
    write(
        &home,
        "profiles/repo.toml",
        "[tests]\ncommand = \"uv run pytest -q\"\n",
    );
    let ops = Ops::open(&home).unwrap();
    let got = impact_of(&ops, &repo, "src/shop/cart.py");
    assert!(got.ends_with("\nrun: uv run pytest -q"), "{got}");
}

/// A `conftest.py` holds no tests: pytest is given its folder, whose tests it serves, on the
/// Python line and in a Python command alike.
#[test]
fn a_conftest_is_run_as_its_folder() {
    let (_dir, repo, home) = setup(
        "conftest",
        &[
            ("app/__init__.py", ""),
            ("app/db.py", "def connect():\n    return 1\n"),
            (
                "tests/conftest.py",
                "from app.db import connect\n\n\ndef db():\n    return connect()\n",
            ),
            (
                "tests/api/conftest.py",
                "from app.db import connect\n\n\ndef api_db():\n    return connect()\n",
            ),
            ("conftest.py", "import app.db\n"),
        ],
    );
    write(
        &home,
        "profiles/repo.toml",
        "[tests]\ncommand = \"vitest run {files}\"\n",
    );
    let ops = Ops::open(&home).unwrap();
    let got = impact_of(&ops, &repo, "app/db.py");
    assert!(
        got.ends_with(
            "tests to run (3):
  conftest.py  imports it
  tests/api/conftest.py  imports it
  tests/conftest.py  imports it
run the Python tests: pytest . tests/api tests"
        ),
        "{got}"
    );
    write(
        &home,
        "profiles/repo.toml",
        "[tests]\ncommand = \"python -m pytest {files}\"\n",
    );
    let ops = Ops::open(&home).unwrap();
    let got = impact_of(&ops, &repo, "app/db.py");
    assert!(
        got.ends_with("\nrun: python -m pytest . tests/api tests"),
        "{got}"
    );
}

// --- Sixth audit ---

/// P1: `from .foo import foo` in a package's `__init__.py` rebinds `pkg.foo` to the function, so
/// `from pkg import foo` and `pkg.foo()` reach the function, not the module file.
#[test]
fn a_name_the_package_binds_wins_over_its_submodule_p1() {
    let (_dir, repo, home) = setup(
        "p1",
        &[
            (
                "pkg/__init__.py",
                "from .foo import foo\nfrom .version import version\nfrom . import util\n",
            ),
            ("pkg/foo.py", "def foo():\n    return 1\n"),
            ("pkg/util.py", "def helper():\n    return 1\n"),
            (
                "tools.py",
                "from pkg import util\n\n\ndef use():\n    return util.helper()\n",
            ),
            ("pkg/version.py", "def version():\n    return '1'\n"),
            (
                "pkg/other.py",
                "from . import foo\n\n\ndef twice():\n    return foo() * 2\n",
            ),
            (
                "main.py",
                "from pkg import foo\nfrom pkg import version\n\n\ndef run():\n    return foo() + version()\n",
            ),
            (
                "tests/test_main.py",
                "import pkg\n\n\ndef test_it():\n    assert pkg.foo() == 1\n",
            ),
        ],
    );
    let mut store = open(&home);
    let (_c, _r, graph, sg) = refresh(&mut store, &home, &repo);
    // The package's own `from .foo import foo` still names the module.
    assert_eq!(
        graph.imports("pkg/__init__.py"),
        ["pkg/foo.py", "pkg/util.py", "pkg/version.py"]
    );
    // A name the package binds to its own submodule (`from . import util`) is the submodule.
    assert_eq!(graph.imports("tools.py"), ["pkg/util.py"]);
    assert_eq!(users(&sg, "pkg/util.py", None, "helper"), ["tools.py#use"]);
    assert_eq!(graph.imports("main.py"), ["pkg/__init__.py"]);
    assert_eq!(
        users(&sg, "pkg/foo.py", None, "foo"),
        [
            "main.py#run",
            "pkg/other.py#twice",
            "tests/test_main.py#test_it"
        ]
    );
    assert_eq!(
        users(&sg, "pkg/version.py", None, "version"),
        ["main.py#run"]
    );
}

/// P2: standard-library and installed names do not resolve to repo folders that are no import
/// root of the importing file: a namespace package's folder inside `src/`, the folder of a
/// package missing its top `__init__.py`, another project of a monorepo.
#[test]
fn standard_and_installed_names_do_not_resolve_to_other_roots_p2() {
    let (_dir, repo, home) = setup(
        "p2",
        &[
            ("pyproject.toml", "[project]\nname = \"acme\"\n"),
            (
                "src/acme/logging/__init__.py",
                "def setup():\n    return 1\n",
            ),
            ("src/acme/types/__init__.py", "class Kind:\n    pass\n"),
            ("src/acme/billing/__init__.py", ""),
            (
                "src/acme/billing/core.py",
                "import logging\nimport types\nfrom acme.logging import setup\n\n\ndef charge():\n    logging.info('x')\n    return setup()\n",
            ),
            ("server.py", "import logging\nimport types\n"),
            (
                "tests/test_core.py",
                "import logging\nfrom acme.billing.core import charge\n\n\ndef test_charge():\n    assert charge() == 1\n",
            ),
            ("app/main.py", "import email\n"),
            ("app/email/__init__.py", "def send():\n    pass\n"),
            (
                "worker.py",
                "import email\nfrom email.mime.text import MIMEText\n",
            ),
            ("services/api/pyproject.toml", "[project]\nname = \"api\"\n"),
            ("services/api/app/__init__.py", ""),
            (
                "services/api/app/jobs.py",
                "import queue\nimport config\n\n\ndef enqueue():\n    return config.load()\n",
            ),
            (
                "services/worker/pyproject.toml",
                "[project]\nname = \"worker\"\n",
            ),
            ("services/worker/queue.py", "def put():\n    pass\n"),
            ("services/worker/config.py", "def load():\n    return 1\n"),
            ("services/worker/run.py", "import queue\nimport config\n"),
        ],
    );
    let mut store = open(&home);
    let (_c, _r, graph, _sg) = refresh(&mut store, &home, &repo);
    assert_eq!(
        graph.importers("src/acme/logging/__init__.py"),
        ["src/acme/billing/core.py"]
    );
    assert!(graph.importers("src/acme/types/__init__.py").is_empty());
    assert_eq!(
        graph.imports("tests/test_core.py"),
        ["src/acme/billing/core.py"]
    );
    // A script's own folder is on the path: `app/main.py` has its `email`, `worker.py` the
    // standard library's.
    assert_eq!(graph.importers("app/email/__init__.py"), ["app/main.py"]);
    // Another project's modules are not this one's, but they are their own project's (a
    // script's folder shadows the standard library there too).
    assert_eq!(
        graph.importers("services/worker/queue.py"),
        ["services/worker/run.py"]
    );
    assert_eq!(
        graph.importers("services/worker/config.py"),
        ["services/worker/run.py"]
    );
}

/// P3: a Django app's `tests.py` is a test, and `manage.py test` is given dotted labels.
#[test]
fn django_tests_and_manage_py_labels_p3() {
    let (_dir, repo, home) = setup(
        "p3",
        &[
            ("manage.py", "import os\n"),
            ("polls/__init__.py", ""),
            ("polls/models.py", "class Question:\n    pass\n"),
            (
                "polls/views.py",
                "from .models import Question\n\n\ndef index():\n    return Question()\n",
            ),
            (
                "polls/tests.py",
                "from django.test import TestCase\n\nfrom .models import Question\n\n\nclass QTests(TestCase):\n    def test_q(self):\n        Question()\n",
            ),
            (
                "polls/tests/test_views.py",
                "from polls.views import index\n\n\ndef test_index():\n    index()\n",
            ),
        ],
    );
    write(
        &home,
        "profiles/repo.toml",
        "[tests]\ncommand = \"python manage.py test {files}\"\n",
    );
    let ops = Ops::open(&home).unwrap();
    let got = impact_of(&ops, &repo, "polls/models.py");
    assert!(
        got.ends_with(
            "tests to run (2):
  polls/tests.py  imports it
  polls/tests/test_views.py  imports an importer
run: python manage.py test polls.tests polls.tests.test_views"
        ),
        "{got}"
    );
}

/// P4 and P6: deeply nested comprehensions and many imports with their chains take linear
/// time (a comprehension's scope read through `Node::parent`, and each import and chain
/// scanning every module path, were quadratic). Since the depth limit (2026-11-24) the
/// comprehensions nest as deep as `beacon::index::MAX_DEPTH` allows (one level of the tree each);
/// deeper gives nothing (`tests/it/extractor_safety.rs`).
#[test]
fn nested_comprehensions_and_many_imports_take_linear_time_p4_p6() {
    let depth = beacon::index::MAX_DEPTH - 20;
    let nested = format!(
        "def f(xs):\n    return {}x{}\n\n\ndef after():\n    pass\n",
        "[".repeat(depth),
        " for x in xs]".repeat(depth)
    );
    let n = 30_000;
    let mut imports = String::new();
    for i in 0..n {
        imports.push_str(&format!("import m{i}\n"));
    }
    imports.push_str("\n\ndef f():\n");
    for i in 0..n {
        imports.push_str(&format!("    m{i}.g()\n"));
    }
    imports.push_str("\n\ndef after():\n    pass\n");
    for (name, src) in [("nested", nested), ("imports", imports)] {
        let start = std::time::Instant::now();
        let got = Extractor::default().extract("big.py", src.as_bytes());
        let took = start.elapsed();
        assert!(got.symbols.iter().any(|s| s.name == "after"), "{name}");
        assert!(took.as_secs() < 10, "{name}: {took:?}");
    }
}

/// P5: a chain's binding belongs to the function whose `import` bound its head, so two
/// functions with the same alias each reach their own module.
#[test]
fn a_chain_binding_belongs_to_the_function_that_imported_it_p5() {
    let got = Extractor::default().extract(
        "app/x.py",
        b"def f():\n    import one.util as u\n    return u.go()\n\n\ndef g():\n    import two.util as u\n    return u.go()\n",
    );
    let chains: Vec<Binding> = got
        .uses
        .bindings
        .iter()
        .filter(|b| b.local == "u.go")
        .cloned()
        .collect();
    assert_eq!(
        chains,
        [
            bind_in(0, "u.go", "go", "one.util.go"),
            bind_in(1, "u.go", "go", "two.util.go")
        ]
    );
    let (_dir, repo, home) = setup(
        "p5",
        &[
            ("one/util.py", "def go():\n    return 1\n"),
            ("two/util.py", "def go():\n    return 2\n"),
            (
                "app/x.py",
                "def f():\n    import one.util as u\n    return u.go()\n\n\ndef g():\n    import two.util as u\n    return u.go()\n",
            ),
        ],
    );
    let mut store = open(&home);
    let (_c, _r, _graph, sg) = refresh(&mut store, &home, &repo);
    assert_eq!(users(&sg, "one/util.py", None, "go"), ["app/x.py#f"]);
    assert_eq!(users(&sg, "two/util.py", None, "go"), ["app/x.py#g"]);
}

/// P8: `del x` is no use; a comprehension's first iterable is read in the enclosing scope; a
/// relative import does not climb out of the top package; a test in a suite folder
/// (`tests/unit/`) is found by name.
#[test]
fn smaller_python_gaps_p8() {
    let got = Extractor::default().extract(
        "app/x.py",
        b"from m import helper\n\n\ndef f():\n    return [helper for helper in helper()]\n\n\ndef g():\n    global helper\n    del helper\n",
    );
    assert_eq!(uses_of(&got, "f"), [named("helper", None)]);
    assert!(uses_of(&got, "g").is_empty());

    let (_dir, repo, home) = setup(
        "p8",
        &[
            ("proj/settings.py", "DEBUG = True\n"),
            ("proj/pkg/__init__.py", ""),
            ("proj/pkg/ok.py", "def ok():\n    return 1\n"),
            ("proj/pkg/a/__init__.py", ""),
            ("proj/pkg/a/b/__init__.py", ""),
            (
                "proj/pkg/a/b/deep.py",
                "from .... import settings\nfrom ... import ok\n",
            ),
            ("pyproject.toml", "[project]\nname = \"shop\"\n"),
            ("src/shop/__init__.py", ""),
            ("src/shop/money.py", "def cents(x):\n    return x * 100\n"),
            (
                "tests/unit/test_money.py",
                "def test_nothing():\n    pass\n",
            ),
        ],
    );
    write(&home, "profiles/repo.toml", PYTEST);
    let mut store = open(&home);
    let (c, r, graph, _sg) = refresh(&mut store, &home, &repo);
    assert_eq!(graph.imports("proj/pkg/a/b/deep.py"), ["proj/pkg/ok.py"]);
    let got = ask(&store, &c, &r, &graph, "src/shop/money.py");
    assert!(
        got.ends_with(
            "tests to run (1):\n  tests/unit/test_money.py  same name\nrun: pytest tests/unit/test_money.py"
        ),
        "{got}"
    );
}

// --- Sixth audit, second look ---

/// X2: a script in a folder with no `__init__.py` under `src/` imports the modules beside it
/// (Python puts the script's folder on the path), a test its helper beside it, and a script
/// deeper down the modules of a folder above it, up to the repo root.
#[test]
fn a_script_under_src_resolves_its_siblings_and_parent_folders_x2() {
    let (_dir, repo, home) = setup(
        "x2",
        &[
            ("src/emailservice/requirements.txt", "grpcio\n"),
            (
                "src/emailservice/email_server.py",
                "import demo_pb2\nfrom logger import get_logger\n\n\ndef serve():\n    get_logger()\n    return demo_pb2.Reply()\n",
            ),
            ("src/emailservice/demo_pb2.py", "class Reply:\n    pass\n"),
            (
                "src/emailservice/logger.py",
                "def get_logger():\n    return 1\n",
            ),
            ("src/pkg/__init__.py", ""),
            ("src/pkg/tests/helpers.py", "def make():\n    return 1\n"),
            (
                "src/pkg/tests/test_it.py",
                "from helpers import make\n\n\ndef test_it():\n    assert make() == 1\n",
            ),
            ("scripts/common.py", "def shared():\n    return 1\n"),
            (
                "scripts/jobs/nightly.py",
                "from common import shared\n\n\ndef run():\n    return shared()\n",
            ),
        ],
    );
    let mut store = open(&home);
    let (_c, _r, graph, sg) = refresh(&mut store, &home, &repo);
    assert_eq!(
        graph.imports("src/emailservice/email_server.py"),
        ["src/emailservice/demo_pb2.py", "src/emailservice/logger.py"]
    );
    assert_eq!(
        users(&sg, "src/emailservice/logger.py", None, "get_logger"),
        ["src/emailservice/email_server.py#serve"]
    );
    assert_eq!(
        users(&sg, "src/emailservice/demo_pb2.py", None, "Reply"),
        ["src/emailservice/email_server.py#serve"]
    );
    assert_eq!(
        graph.imports("src/pkg/tests/test_it.py"),
        ["src/pkg/tests/helpers.py"]
    );
    assert_eq!(
        users(&sg, "scripts/common.py", None, "shared"),
        ["scripts/jobs/nightly.py#run"]
    );
}

/// X3: a package two levels under `src/` with no build config (`src/<service>/<package>`, run
/// from `src/<service>`) resolves its own absolute imports.
#[test]
fn a_package_under_a_service_folder_in_src_resolves_its_imports_x3() {
    let (_dir, repo, home) = setup(
        "x3",
        &[
            ("src/backend/requirements.txt", "fastapi\n"),
            ("src/backend/app/__init__.py", ""),
            ("src/backend/app/models.py", "class User:\n    pass\n"),
            (
                "src/backend/app/main.py",
                "from app.models import User\n\n\ndef make():\n    return User()\n",
            ),
        ],
    );
    let mut store = open(&home);
    let (_c, _r, graph, sg) = refresh(&mut store, &home, &repo);
    assert_eq!(
        graph.imports("src/backend/app/main.py"),
        ["src/backend/app/models.py"]
    );
    assert_eq!(
        users(&sg, "src/backend/app/models.py", None, "User"),
        ["src/backend/app/main.py#make"]
    );
}

/// X5: one project of a monorepo imports another when a config links them: the members of a uv
/// workspace and of a Hatch environment's workspace, a poetry path dependency and a uv path
/// source. A project nothing links stays unresolved, its declared roots included (the second
/// look's input G), and a standard-library name never reaches a linked project.
#[test]
fn linked_projects_resolve_each_others_imports_x5() {
    let (_dir, repo, home) = setup(
        "x5",
        &[
            // A uv workspace of two hatchling members with `src/` layouts.
            (
                "pyproject.toml",
                "[project]\nname = \"root\"\n\n[tool.uv.workspace]\nmembers = [\"packages/*\"]\n",
            ),
            (
                "packages/a/pyproject.toml",
                "[project]\nname = \"a\"\n\n[build-system]\nrequires = [\"hatchling\"]\n",
            ),
            ("packages/a/src/alpha/__init__.py", ""),
            (
                "packages/a/src/alpha/run.py",
                "import queue\nfrom beta.core import thing\n\n\ndef go():\n    return thing()\n",
            ),
            (
                "packages/b/pyproject.toml",
                "[project]\nname = \"b\"\n\n[build-system]\nrequires = [\"hatchling\"]\n",
            ),
            ("packages/b/src/beta/__init__.py", ""),
            (
                "packages/b/src/beta/core.py",
                "def thing():\n    return 1\n",
            ),
            ("packages/b/queue.py", "def put():\n    pass\n"),
            // A Hatch environment workspace.
            (
                "hatch/app/pyproject.toml",
                "[project]\nname = \"app\"\n\n[tool.hatch.envs.default.workspace]\nmembers = [{ path = \"../lib\" }]\n",
            ),
            (
                "hatch/app/main.py",
                "from hlib.tools import tool\n\n\ndef main():\n    return tool()\n",
            ),
            ("hatch/lib/pyproject.toml", "[project]\nname = \"hlib\"\n"),
            ("hatch/lib/hlib/__init__.py", ""),
            ("hatch/lib/hlib/tools.py", "def tool():\n    return 1\n"),
            // A poetry path dependency and a uv path source.
            (
                "poetry/web/pyproject.toml",
                "[tool.poetry]\nname = \"web\"\n\n[tool.poetry.dependencies]\npython = \"^3.11\"\ncore = { path = \"../core\", develop = true }\n",
            ),
            (
                "poetry/web/views.py",
                "from pcore.models import Model\n\n\ndef index():\n    return Model()\n",
            ),
            (
                "poetry/core/pyproject.toml",
                "[tool.poetry]\nname = \"core\"\n",
            ),
            ("poetry/core/pcore/__init__.py", ""),
            ("poetry/core/pcore/models.py", "class Model:\n    pass\n"),
            (
                "uvsrc/cli/pyproject.toml",
                "[project]\nname = \"cli\"\n\n[tool.uv.sources]\nshared = { path = \"../shared\" }\n",
            ),
            (
                "uvsrc/cli/entry.py",
                "from shared_lib.text import shout\n\n\ndef entry():\n    return shout()\n",
            ),
            (
                "uvsrc/shared/pyproject.toml",
                "[project]\nname = \"shared\"\n",
            ),
            ("uvsrc/shared/src/shared_lib/__init__.py", ""),
            (
                "uvsrc/shared/src/shared_lib/text.py",
                "def shout():\n    return 1\n",
            ),
            // Input G: a sibling that declares a flat root, linked by nothing.
            ("services/api/pyproject.toml", "[project]\nname = \"api\"\n"),
            ("services/api/app/__init__.py", ""),
            (
                "services/api/app/jobs.py",
                "import config\n\n\ndef enqueue():\n    return config.load()\n",
            ),
            (
                "services/worker/pyproject.toml",
                "[project]\nname = \"worker\"\n\n[tool.setuptools.packages.find]\nwhere = [\".\"]\n",
            ),
            ("services/worker/config.py", "def load():\n    return 1\n"),
        ],
    );
    let mut store = open(&home);
    let (_c, _r, graph, sg) = refresh(&mut store, &home, &repo);
    assert_eq!(
        users(&sg, "packages/b/src/beta/core.py", None, "thing"),
        ["packages/a/src/alpha/run.py#go"]
    );
    assert!(graph.importers("packages/b/queue.py").is_empty());
    assert_eq!(
        users(&sg, "hatch/lib/hlib/tools.py", None, "tool"),
        ["hatch/app/main.py#main"]
    );
    assert_eq!(
        users(&sg, "poetry/core/pcore/models.py", None, "Model"),
        ["poetry/web/views.py#index"]
    );
    assert_eq!(
        users(&sg, "uvsrc/shared/src/shared_lib/text.py", None, "shout"),
        ["uvsrc/cli/entry.py#entry"]
    );
    // A path dependency links one way.
    assert!(graph.imports("poetry/core/pcore/models.py").is_empty());
    assert!(graph.importers("services/worker/config.py").is_empty());
    assert!(graph.imports("services/api/app/jobs.py").is_empty());
}

/// X6, X7: the edge of `import pkg.foo` stays on `pkg/foo.py` when `pkg/__init__.py` binds
/// `foo` (the statement loads the submodule), while `pkg.foo()` is the function; and a name a
/// glob import in `__init__.py` gives (`from .star import *`) wins over the submodule, as an
/// explicit one does (P1).
#[test]
fn import_statements_and_glob_re_exports_of_a_package_x6_x7() {
    let (_dir, repo, home) = setup(
        "x6",
        &[
            (
                "pkg/__init__.py",
                "from .foo import foo\nfrom .star import *\n",
            ),
            ("pkg/foo.py", "def foo():\n    return 1\n"),
            ("pkg/star.py", "def star():\n    return 1\n"),
            (
                "a3.py",
                "import pkg.foo\n\n\ndef r3():\n    return pkg.foo()\n",
            ),
            (
                "a4.py",
                "from pkg.foo import foo\n\n\ndef r4():\n    return foo()\n",
            ),
            (
                "a7.py",
                "from pkg import star\n\n\ndef r7():\n    return star()\n",
            ),
            (
                "a8.py",
                "import pkg.star\n\n\ndef r8():\n    return pkg.star()\n",
            ),
        ],
    );
    let mut store = open(&home);
    let (_c, _r, graph, sg) = refresh(&mut store, &home, &repo);
    assert_eq!(
        graph.importers("pkg/foo.py"),
        ["a3.py", "a4.py", "pkg/__init__.py"]
    );
    assert_eq!(
        users(&sg, "pkg/foo.py", None, "foo"),
        ["a3.py#r3", "a4.py#r4"]
    );
    assert_eq!(
        users(&sg, "pkg/star.py", None, "star"),
        ["a7.py#r7", "a8.py#r8"]
    );
    assert_eq!(graph.imports("a7.py"), ["pkg/__init__.py"]);
    assert_eq!(graph.imports("a8.py"), ["pkg/__init__.py", "pkg/star.py"]);
}

/// X4: a test in a folder of `tests/` that mirrors another package is not that package's
/// same-name test: Django's per-app `models.py`; a suite folder (`unit`) and a test directly in
/// `tests/` still are.
#[test]
fn mirrored_test_folders_match_only_their_own_package_x4() {
    let (_dir, repo, home) = setup(
        "x4",
        &[
            ("app/__init__.py", ""),
            ("app/users/__init__.py", ""),
            ("app/users/models.py", "class User:\n    pass\n"),
            ("app/orders/__init__.py", ""),
            ("app/orders/models.py", "class Order:\n    pass\n"),
            ("tests/users/test_models.py", "def test_u():\n    pass\n"),
            ("tests/orders/test_models.py", "def test_o():\n    pass\n"),
            (
                "tests/unit/users/test_models.py",
                "def test_uu():\n    pass\n",
            ),
            ("app/billing.py", "def bill():\n    pass\n"),
            ("tests/test_billing.py", "def test_b():\n    pass\n"),
        ],
    );
    write(&home, "profiles/repo.toml", PYTEST);
    let mut store = open(&home);
    let (c, r, graph, _sg) = refresh(&mut store, &home, &repo);
    let got = ask(&store, &c, &r, &graph, "app/users/models.py");
    assert!(
        got.ends_with(
            "tests to run (2):\n  tests/unit/users/test_models.py  same name\n  tests/users/test_models.py  same name\nrun: pytest tests/unit/users/test_models.py tests/users/test_models.py"
        ),
        "{got}"
    );
    let got = ask(&store, &c, &r, &graph, "app/billing.py");
    assert!(
        got.ends_with("tests to run (1):\n  tests/test_billing.py  same name\nrun: pytest tests/test_billing.py"),
        "{got}"
    );
}

/// X9: Django labels are relative to the folder holding `manage.py` when the command `cd`s to
/// it first.
#[test]
fn manage_py_labels_follow_a_cd_x9() {
    let (_dir, repo, home) = setup(
        "x9",
        &[
            ("backend/manage.py", "import os\n"),
            ("backend/polls/__init__.py", ""),
            ("backend/polls/models.py", "class Question:\n    pass\n"),
            (
                "backend/polls/tests.py",
                "from .models import Question\n\n\ndef test_q():\n    Question()\n",
            ),
        ],
    );
    for (command, label) in [
        ("cd backend && python manage.py test {files}", "polls.tests"),
        ("python backend/manage.py test {files}", "polls.tests"),
        (
            "cd backend/polls && python ../manage.py test {files}",
            "polls.tests",
        ),
    ] {
        write(
            &home,
            "profiles/repo.toml",
            &format!("[tests]\ncommand = \"{command}\"\n"),
        );
        let ops = Ops::open(&home).unwrap();
        let got = impact_of(&ops, &repo, "backend/polls/models.py");
        let want = command.replace("{files}", label);
        assert!(got.ends_with(&format!("\nrun: {want}")), "{got}");
    }
}

// --- Timing ---

/// Builds the import graph and the symbol graph of a generated Python repo of 10,000 files in
/// the sixth audit's shape: 100 packages of 95 modules, each with `import os`, an `import
/// pkg.mod`, a `from pkg import mod`, a relative `from .m import x as y`, an aliased import, a
/// glob in one of ten, five functions with chains, comprehensions and loops, and two classes;
/// 499 tests and a `conftest.py`. Run with `cargo test --release --test it
/// python_imports::python_graph_build_timing -- --ignored --nocapture`.
#[test]
#[ignore]
fn python_graph_build_timing() {
    let (_dir, repo, home) = setup("timing", &[("tests/conftest.py", "import os\n")]);
    for p in 0..100 {
        write(&repo, &format!("pkg{p}/__init__.py"), "");
        for m in 0..95 {
            let i = p * 95 + m;
            let (q, n) = ((i * 7 + 13) % 100, (i * 11 + 5) % 95);
            let (r, o) = ((i * 3 + 41) % 100, (i * 13 + 1) % 95);
            let mut text = format!(
                "\"\"\"Module {i}.\"\"\"\nimport os\nimport pkg{q}.mod{n}\nfrom pkg{r} import mod{o}\nfrom .mod{} import func1 as helper\nimport pkg{r}.mod{o} as alias\n",
                (m + 1) % 95
            );
            if i % 10 == 0 {
                text.push_str(&format!("from .mod{} import *\n", (m + 2) % 95));
            }
            for k in 0..5 {
                text.push_str(&format!(
                    "\n\ndef func{k}(x):\n    total = 0\n    for y in [v * 2 for v in range(x)]:\n        total += pkg{q}.mod{n}.func{k}(y) + mod{o}.func{k}(y)\n    return helper(total) + alias.func{k}(total) + len(os.sep)\n"
                ));
            }
            text.push_str(&format!(
                "\n\nclass Class0:\n    def run(self):\n        return func0(1)\n\n\nclass Class1(Class0):\n    def go(self):\n        return [helper(z) for z in range({m})]\n"
            ));
            write(&repo, &format!("pkg{p}/mod{m}.py"), &text);
        }
    }
    for t in 0..499 {
        write(
            &repo,
            &format!("tests/test_{t}.py"),
            &format!(
                "from pkg{}.mod{} import func0\n\n\ndef test_it():\n    assert func0(1) >= 0\n",
                t % 100,
                t % 95
            ),
        );
    }
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "many"]);
    graph_timings(&repo, &home);
}

/// Indexes the repo, then prints the median of five import graph builds and five symbol graph
/// builds.
fn graph_timings(repo: &Path, home: &Path) {
    let mut store = open(home);
    let c = git::discover(repo).unwrap();
    store::sync(&mut store, &c).unwrap();
    let start = std::time::Instant::now();
    let stats = beacon::index::index_worktree(&mut store, &c).unwrap();
    println!(
        "indexed {} contents, {} import edges in {:.0} ms",
        stats.indexed,
        stats.import_edges,
        start.elapsed().as_secs_f64() * 1000.0
    );
    let median = |f: &mut dyn FnMut()| {
        let mut times: Vec<f64> = (0..5)
            .map(|_| {
                let start = std::time::Instant::now();
                f();
                start.elapsed().as_secs_f64() * 1000.0
            })
            .collect();
        times.sort_by(f64::total_cmp);
        (times[2], times[0], times[4])
    };
    let (m, lo, hi) = median(&mut || {
        Graph::build(&store, &c).unwrap();
    });
    println!("import graph build: median {m:.1} ms over 5 (min {lo:.1}, max {hi:.1})");
    let graph = Graph::build(&store, &c).unwrap();
    let (m, lo, hi) = median(&mut || {
        SymbolGraph::build(&store, &c, &graph).unwrap();
    });
    println!("symbol graph build: median {m:.1} ms over 5 (min {lo:.1}, max {hi:.1})");
}

/// A package whose methods call each other through `self`, `cls`, `super()` and the class's
/// name (decision 0069): `Cart` and `Order` both have a `total` and a `count`, `Cart.Line`
/// another `count`; `Base` in its own module declares `base_only`, which `Cart` inherits.
fn self_package() -> Vec<(&'static str, &'static str)> {
    vec![
        ("shop/__init__.py", ""),
        (
            "shop/base.py",
            "class Base:
    def fee_of(self, x):
        return x

    def base_only(self):
        return 0
",
        ),
        (
            "shop/cart.py",
            "from shop.base import Base


class Cart(Base):
    def total(self):
        return self.count() + Cart.fee()

    def count(self):
        add = lambda x: self.fee_of(x)
        return add(1)

    @staticmethod
    def fee():
        return 1

    @classmethod
    def make(cls):
        return cls.fee()

    def fee_of(self, x):
        return super().fee_of(x) + self.base_only()

    class Line:
        def price(self):
            return self.count()

        def count(self):
            return 1


class Order:
    def total(self):
        return self.count()

    def count(self):
        return Cart.make()
",
        ),
        (
            "shop/checkout.py",
            "from shop.cart import Cart


def start():
    return Cart.make() + Cart().total()
",
        ),
    ]
}

/// Decision 0069: `self.m`, `cls.m`, `super().m` and `C.m` reach the method of that name of
/// the right class: of two classes with a `count`, the receiver's; a nested class's own; a
/// static method through `cls` and the class's name; through a lambda; the base's through
/// `super()` in another module; an imported class's through its name. An inherited method
/// through `self` is reached since decision 0070.
#[test]
fn self_uses_reach_the_methods_of_the_class() {
    let (_dir, repo, home) = setup("self_uses", &self_package());
    let mut store = open(&home);
    let (_c, _r, _graph, sg) = refresh(&mut store, &home, &repo);
    let c = "shop/cart.py";
    assert_eq!(
        used(&sg, c, Some("Cart"), "total"),
        [
            "shop/cart.py#Cart",
            "shop/cart.py#Cart.count",
            "shop/cart.py#Cart.fee"
        ]
    );
    assert_eq!(
        used(&sg, c, Some("Order"), "total"),
        ["shop/cart.py#Order.count"]
    );
    assert_eq!(
        used(&sg, c, Some("Cart"), "count"),
        ["shop/cart.py#Cart.fee_of"]
    );
    assert_eq!(
        used(&sg, c, Some("Cart"), "make"),
        ["shop/cart.py#Cart.fee"]
    );
    assert_eq!(
        used(&sg, c, Some("Cart"), "fee_of"),
        ["shop/base.py#Base.fee_of", "shop/base.py#Base.base_only"]
    );
    assert_eq!(
        users(&sg, "shop/base.py", Some("Base"), "base_only"),
        ["shop/cart.py#Cart.fee_of"]
    );
    assert_eq!(
        used(&sg, c, Some("Line"), "price"),
        ["shop/cart.py#Line.count"]
    );
    assert_eq!(
        users(&sg, c, Some("Cart"), "make"),
        ["shop/cart.py#Order.count", "shop/checkout.py#start"]
    );
    assert_eq!(
        users(&sg, c, Some("Cart"), "fee"),
        ["shop/cart.py#Cart.total", "shop/cart.py#Cart.make"]
    );
}

/// Decision 0069: `impact` of a Python method lists its callers through `self`, `cls` and the
/// class's name, and `impact --changed` names them as the changed method's users.
#[test]
fn impact_of_a_python_method_lists_its_callers_through_self() {
    let (_dir, repo, home) = setup("self_uses_impact", &self_package());
    let ops = Ops::open(&home).unwrap();
    let first = |name: &str| {
        format!(
            "approximate: users of its class that mention {name}, and its uses through self, cls, super() and the class's name, its subclasses' included; {PY_SEEN}"
        )
    };
    let h = &git(&repo, &["hash-object", "shop/cart.py"])[..7];
    assert_eq!(
        impact_of(&ops, &repo, "Cart.fee"),
        format!(
            "{}
shop/cart.py:12-14  def Cart.fee()  [{h}]
2 uses in 1 file:
  shop/cart.py:5-6  Cart.total
  shop/cart.py:16-18  Cart.make
no test uses it",
            first("fee")
        )
    );
    // `Order.total`'s `self.count()`, not `Cart`'s or `Line`'s.
    assert_eq!(
        impact_of(&ops, &repo, "Order.count"),
        format!(
            "{}
shop/cart.py:35-36  def Order.count(self)  [{h}]
1 use in 1 file:
  shop/cart.py:32-33  Order.total
no test uses it",
            first("count")
        )
    );
    let text = std::fs::read_to_string(repo.join("shop/cart.py")).unwrap();
    write(
        &repo,
        "shop/cart.py",
        &text.replace(
            "def fee():\n        return 1",
            "def fee():\n        return 3",
        ),
    );
    let h = &git(&repo, &["hash-object", "shop/cart.py"])[..7];
    assert_eq!(
        changed(&ops, &repo),
        format!(
            "1 file changed against HEAD: 1 symbol changed, 0 added, 0 removed
shop/cart.py:12-14  def Cart.fee()  [{h}]
changed, 2 uses in 1 file:
  shop/cart.py:5-6  Cart.total
  shop/cart.py:16-18  Cart.make
no test covers the change"
        )
    );
}

/// Decision 0070: a class with a base the file knows stores each base in order, a use whose
/// member is `^` and its position (a name, a dotted name, a subscript's value, `?` for any other
/// expression; not `object` nor a keyword argument); with one, a `self.m()`, `cls.m()` or
/// `C.m()` call of a member the class does not declare, and `super().m` as a use named `super`.
/// A class without a base, or whose only base the file does not know (`Exception`), stores
/// none of these; an attribute that is not called (`self.size`, `Cart.LIMIT`) and a member read
/// further along a chain (`self.helper.run()`) neither.
#[test]
fn python_uses_of_inherited_members() {
    let got = Extractor::default().extract("shop/cart.py", &fixture("inherited.py"));
    let names: Vec<(&str, Option<&str>)> = got
        .symbols
        .iter()
        .map(|s| (s.name.as_str(), s.parent.as_deref()))
        .collect();
    assert_eq!(
        names,
        [
            ("Plain", None),
            ("run", Some("Plain")),
            ("go", Some("Plain")),
            ("Error", None),
            ("show", Some("Error")),
            ("Cart", None),
            ("total", Some("Cart")),
            ("make", Some("Cart")),
            ("Order", None),
            ("count", Some("Order")),
        ]
    );
    assert_eq!(
        got.uses.uses,
        [
            // No base: `self.missing()` gives nothing.
            use_(Some(1), "Self", Some("go")),
            // `Cart(Mixin, Base, object, metaclass=type)`.
            use_(Some(5), "Base", None),
            use_(Some(5), "Base", Some("^1")),
            use_(Some(5), "Mixin", None),
            use_(Some(5), "Mixin", Some("^0")),
            use_(Some(6), "Self", Some("base_only")),
            use_(Some(6), "Self", Some("total")),
            use_(Some(7), "Self", Some("create")),
            use_(Some(7), "super", Some("make")),
            // `Order(models.Model, shop.extra.Extra, Repo[Item], make_base())`.
            use_(Some(8), "?", Some("^3")),
            use_(Some(8), "Item", None),
            use_(Some(8), "Repo", None),
            use_(Some(8), "Repo", Some("^2")),
            use_(Some(8), "models", None),
            use_(Some(8), "models", Some("Model")),
            use_(Some(8), "models.Model", Some("^0")),
            use_(Some(8), "shop.extra.Extra", None),
            use_(Some(8), "shop.extra.Extra", Some("^1")),
            // `Cart.create()`, which `Cart` may inherit; not `Cart.LIMIT`, nor `Plain.missing()`
            // of a class without a base.
            use_(Some(9), "Cart", None),
            use_(Some(9), "Cart", Some("create")),
            use_(Some(9), "Plain", None),
            use_(Some(9), "Self", Some("count_all")),
        ]
    );
}

/// Decision 0069: in a method, an attribute read through its first parameter (`self`, `cls`,
/// any name; none for a `@staticmethod`) is a use of the receiver's member when the class
/// declares that method; in a lambda or a nested function too, unless a parameter of its own
/// declares the name, never in a nested class's. `C.m`, `C` a class of the file declaring `m`, a
/// use of `C` with member `m` beside the use of `C`. Decision 0070: a class with a base the file
/// knows stores its bases in order, `super().m` as a use named `super`, and a `self.m()` or
/// `C.m()` call of a member it does not declare.
#[test]
fn python_uses_through_self() {
    let got = Extractor::default().extract("shop/cart.py", &fixture("self_uses.py"));
    let names: Vec<(&str, Option<&str>)> = got
        .symbols
        .iter()
        .map(|s| (s.name.as_str(), s.parent.as_deref()))
        .collect();
    assert_eq!(
        names,
        [
            ("Cart", None),
            ("__init__", Some("Cart")),
            ("total", Some("Cart")),
            ("count", Some("Cart")),
            ("fee", Some("Cart")),
            ("make", Some("Cart")),
            ("fee_of", Some("Cart")),
            ("size", Some("Cart")),
            ("other", Some("Cart")),
            ("Line", Some("Cart")),
            ("price", Some("Line")),
            ("amount", Some("Line")),
            ("Order", None),
            ("total", Some("Order")),
            ("count", Some("Order")),
            ("Child", None),
            ("total", Some("Child")),
            ("Shadow", None),
            ("run", Some("Shadow")),
            ("helper", None),
        ]
    );
    assert_eq!(
        got.uses.uses,
        [
            // `Cart(Base)`: its base (decision 0070).
            use_(Some(0), "Base", None),
            use_(Some(0), "Base", Some("^0")),
            use_(Some(1), "Self", Some("total")),
            // `self.count()`, `Cart.fee()`, and `self.missing()`, which `Cart` may inherit
            // (decision 0070); not `self.items`, `Cart.LIMIT`.
            use_(Some(2), "Cart", None),
            use_(Some(2), "Cart", Some("fee")),
            use_(Some(2), "Self", Some("count")),
            use_(Some(2), "Self", Some("missing")),
            // In a lambda; a method calling itself (no edge in the graph).
            use_(Some(3), "Self", Some("count")),
            use_(Some(3), "Self", Some("fee_of")),
            use_(Some(4), "Cart", None),
            // `cls.fee()`; not `cls(1).count()`.
            use_(Some(5), "Self", Some("fee")),
            // `super()`, whatever the member, looked up along the bases (decision 0070);
            // `outer()`'s `self.total()`, not `inner(self)`'s nor `Local.go`'s.
            use_(Some(6), "Self", Some("total")),
            use_(Some(6), "super", Some("absent")),
            use_(Some(6), "super", Some("fee_of")),
            use_(Some(7), "Self", Some("size")),
            // A first parameter named otherwise.
            use_(Some(8), "Self", Some("total")),
            // A nested class's method.
            use_(Some(10), "Self", Some("amount")),
            // `Order(models.Model)`: a dotted base.
            use_(Some(12), "models", None),
            use_(Some(12), "models", Some("Model")),
            use_(Some(12), "models.Model", Some("^0")),
            use_(Some(13), "Self", Some("count")),
            use_(Some(13), "super", Some("total")),
            // `Cart.make()`, and `Cart.absent()`, which `Cart` may inherit.
            use_(Some(14), "Cart", None),
            use_(Some(14), "Cart", Some("absent")),
            use_(Some(14), "Cart", Some("make")),
            // `Child(Cart)`, a class of the file.
            use_(Some(15), "Cart", None),
            use_(Some(15), "Cart", Some("^0")),
            use_(Some(16), "super", Some("fee")),
            use_(Some(16), "super", Some("total")),
            // A method binding its class's base itself: `super()` still reads the class's
            // bases, which the class's own lines name.
            use_(Some(17), "Base", None),
            use_(Some(17), "Base", Some("^0")),
            use_(Some(18), "super", Some("run")),
        ]
    );
}

/// A package whose classes inherit (decision 0070): `Cart(Base)` overrides `total`; `Order`, of
/// no base, has a `fee` of its own; `Both(Left, Right)` is a diamond over `Base`; `Ping` and
/// `Pong` are each other's base; `Far(Remote, Base)` has a base outside the repo first.
fn inherited_package() -> Vec<(&'static str, &'static str)> {
    vec![
        ("shop/__init__.py", ""),
        (
            "shop/base.py",
            "class Base:
    def fee(self):
        return 1

    def total(self):
        return 2

    def shared(self):
        return 0


class Left(Base):
    def side(self):
        return 1


class Right(Base):
    def side(self):
        return 2

    def total(self):
        return 3
",
        ),
        (
            "shop/cart.py",
            "from outside import Remote
from shop.base import Base, Left, Right


class Cart(Base):
    def total(self):
        return self.fee() + super().total()

    def count(self):
        return self.total()


class Order:
    def fee(self):
        return 5

    def run(self):
        return self.fee()


class Both(Left, Right):
    def run(self):
        return self.side() + self.total() + super().side()


class Ping(Pong):
    def go(self):
        return self.loop()


class Pong(Ping):
    def back(self):
        return self.loop()


class Far(Remote, Base):
    def go(self):
        return self.fee()


def make():
    return Cart.shared()
",
        ),
        (
            "shop/checkout.py",
            "from shop.cart import Cart


def start():
    return Cart.shared()
",
        ),
    ]
}

/// Decision 0070: a member a class does not declare reaches the nearest class declaring it in
/// Python's order of its bases, across modules: through `self`, `super()` (past the class),
/// the class's name and an imported class's name. The class's own method wins over its
/// base's; of two unrelated classes with a `fee`, only the receiver's chain is followed; in a
/// diamond, `Right.total` comes before `Base.total`; a cycle of bases ends with nothing; a base
/// outside the repo before the one declaring the member gives nothing.
#[test]
fn inherited_members_reach_the_nearest_base() {
    let (_dir, repo, home) = setup("inherited", &inherited_package());
    let mut store = open(&home);
    let (_c, _r, _graph, sg) = refresh(&mut store, &home, &repo);
    let (b, c) = ("shop/base.py", "shop/cart.py");
    assert_eq!(
        used(&sg, c, Some("Cart"), "total"),
        ["shop/base.py#Base.fee", "shop/base.py#Base.total"]
    );
    assert_eq!(
        used(&sg, c, Some("Cart"), "count"),
        ["shop/cart.py#Cart.total"]
    );
    assert_eq!(
        used(&sg, c, Some("Order"), "run"),
        ["shop/cart.py#Order.fee"]
    );
    assert_eq!(
        users(&sg, b, Some("Base"), "fee"),
        ["shop/cart.py#Cart.total"]
    );
    assert_eq!(
        used(&sg, c, Some("Both"), "run"),
        ["shop/base.py#Left.side", "shop/base.py#Right.total"]
    );
    assert!(used(&sg, c, Some("Ping"), "go").is_empty());
    assert!(used(&sg, c, Some("Pong"), "back").is_empty());
    assert!(used(&sg, c, Some("Far"), "go").is_empty());
    assert_eq!(
        used(&sg, c, None, "make"),
        ["shop/base.py#Base.shared", "shop/cart.py#Cart"]
    );
    assert_eq!(
        users(&sg, b, Some("Base"), "shared"),
        ["shop/cart.py#make", "shop/checkout.py#start"]
    );
}

/// Decision 0070: a base written as a dotted name reaches its class through a module binding
/// (`from shop import base` then `base.Base`) or an `import` chain (`import shop.base` then
/// `shop.base.Base`); a subscript's value (`Repo[int]`) is the base.
#[test]
fn a_dotted_or_subscripted_base_reaches_its_class() {
    let files = [
        ("shop/__init__.py", ""),
        (
            "shop/base.py",
            "class Base:\n    def fee(self):\n        return 1\n\n\nclass Repo:\n    def get(self):\n        return 0\n",
        ),
        (
            "shop/cart.py",
            "import shop.base\nfrom shop import base\n\n\nclass Cart(base.Base):\n    def total(self):\n        return self.fee()\n\n\nclass Order(shop.base.Base):\n    def total(self):\n        return self.fee()\n\n\nclass Store(base.Repo[int]):\n    def load(self):\n        return self.get()\n",
        ),
    ];
    let (_dir, repo, home) = setup("dotted_base", &files);
    let mut store = open(&home);
    let (_c, _r, _graph, sg) = refresh(&mut store, &home, &repo);
    let c = "shop/cart.py";
    assert_eq!(
        used(&sg, c, Some("Cart"), "total"),
        ["shop/base.py#Base.fee"]
    );
    assert_eq!(
        used(&sg, c, Some("Order"), "total"),
        ["shop/base.py#Base.fee"]
    );
    assert_eq!(
        used(&sg, c, Some("Store"), "load"),
        ["shop/base.py#Repo.get"]
    );
}

/// Audit 34 WO1 of decision 0070: a class reached twice whose bases include one outside the repo
/// is taken at its last place with its outside base, not stopped at its first place's: in
/// `D(L, R)` over `Root(Model)`, `R.r` and `Root.m` are reached (the order D, L, R, Root,
/// Model); in `Orders(Audited, Store)` over `Store(ABC)`, `Store.save` is.
#[test]
fn a_class_reached_twice_keeps_its_outside_base_at_its_last_place() {
    let files = [
        ("shop/__init__.py", ""),
        (
            "shop/tree.py",
            "from outside import Model


class Root(Model):
    def m(self):
        return 1


class L(Root):
    def l(self):
        return 2


class R(Root):
    def r(self):
        return 3


class D(L, R):
    def go(self):
        return self.m() + self.r()
",
        ),
        (
            "shop/store.py",
            "from abc import ABC


class Store(ABC):
    def save(self):
        return 1
",
        ),
        (
            "shop/orders.py",
            "from shop.store import Store


class Audited(Store):
    def audit(self):
        return 2


class Orders(Audited, Store):
    def place(self):
        return self.save() + self.audit()
",
        ),
    ];
    let (_dir, repo, home) = setup("outside_twice", &files);
    let mut store = open(&home);
    let (_c, _r, _graph, sg) = refresh(&mut store, &home, &repo);
    assert_eq!(
        used(&sg, "shop/tree.py", Some("D"), "go"),
        ["shop/tree.py#Root.m", "shop/tree.py#R.r"]
    );
    assert_eq!(
        used(&sg, "shop/orders.py", Some("Orders"), "place"),
        ["shop/orders.py#Audited.audit", "shop/store.py#Store.save"]
    );
}

/// Decision 0070: `impact` of a base's method lists the subclass's methods calling it through
/// `self`, and `impact --changed` names them as the changed method's users. `Far`, whose
/// `self.fee()` no edge reaches (a base outside the repo comes first), stays by the approximate
/// rule: a user of `Base` mentioning `fee`.
#[test]
fn impact_of_a_python_base_method_lists_its_subclass_callers() {
    let (_dir, repo, home) = setup("inherited_impact", &inherited_package());
    let ops = Ops::open(&home).unwrap();
    let h = &git(&repo, &["hash-object", "shop/base.py"])[..7];
    assert_eq!(
        impact_of(&ops, &repo, "Base.fee"),
        format!(
            "approximate: users of its class that mention fee, and its uses through self, cls, super() and the class's name, its subclasses' included; {PY_SEEN}
shop/base.py:2-3  def Base.fee(self)  [{h}]
2 uses in 1 file:
  shop/cart.py:6-7  Cart.total
  shop/cart.py:36-38  Far
no test uses it"
        )
    );
    let text = std::fs::read_to_string(repo.join("shop/base.py")).unwrap();
    write(
        &repo,
        "shop/base.py",
        &text.replacen("return 1\n", "return 9\n", 1),
    );
    let h = &git(&repo, &["hash-object", "shop/base.py"])[..7];
    assert_eq!(
        changed(&ops, &repo),
        format!(
            "1 file changed against HEAD: 1 symbol changed, 0 added, 0 removed
shop/base.py:2-3  def Base.fee(self)  [{h}]
changed, 2 uses in 1 file:
  shop/cart.py:6-7  Cart.total
  shop/cart.py:36-38  Far
no test covers the change"
        )
    );
}

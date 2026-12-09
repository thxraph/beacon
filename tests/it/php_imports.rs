//! PHP imports and uses (decision 0041): extraction of every `use`, name and include form;
//! resolution through Composer's PSR-4 and PSR-0 maps, the names the files declare and literal
//! include paths; the symbol graph; `impact` for a file, a class, a method and the uncommitted
//! change; the `graph.*` methods; and a repo of PHP and TypeScript together. Everything runs on
//! throwaway git repos with synthetic PHP.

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

/// A declaration: its name in the declared names (`Class`, `function f`, `const X`, fully
/// qualified) and its own name.
fn declares(name: &str, target: &str) -> Export {
    Export {
        name: name.into(),
        target: target.into(),
        spec: None,
    }
}

fn used(owner: Option<u32>, name: &str, member: Option<&str>) -> Use {
    Use {
        owner,
        name: name.into(),
        member: member.map(str::to_string),
    }
}

#[test]
fn php_imports_and_uses_of_every_form() {
    let got = Extractor::default().extract("src/Billing/Invoice.php", &fixture("uses.php"));
    let names: Vec<(&str, Option<&str>)> = got
        .symbols
        .iter()
        .map(|s| (s.name.as_str(), s.parent.as_deref()))
        .collect();
    assert_eq!(
        names,
        [
            ("Invoice", None),
            ("__construct", Some("Invoice")),
            ("total", Some("Invoice")),
            ("helper", None),
            ("Payable", None),
            ("Status", None),
            ("jsonSerialize", Some("Status")),
        ]
    );
    // Every specifier once, in the order first written: fully qualified class names, functions
    // and constants with their kind, an unqualified function or constant in a namespace with
    // its global fallback, and include paths (`__DIR__` and `dirname(__DIR__)` made relative).
    // Built-in functions and constants (`define`, `strlen`, `PHP_EOL`) give none (sixth audit
    // H3).
    assert_eq!(
        got.imports,
        [
            "App\\Models\\User",
            "App\\Models\\Order",
            "App\\Models\\Line",
            "App\\Contracts",
            "function App\\Support\\money",
            "const App\\Support\\CURRENCY",
            "App\\Support\\Clock",
            "function App\\Support\\stamp",
            "const App\\Support\\ZONE",
            "Psr\\Log\\LoggerInterface",
            "./helpers.php",
            "../bootstrap.php",
            "config/app.php",
            "App\\Billing\\Service",
            "App\\Billing\\Document",
            "App\\Contracts\\Payable",
            "JsonSerializable",
            "App\\Billing\\Traits\\HasLines",
            "App\\Billing\\Kind",
            "App\\Billing\\Factory",
            "App\\Billing\\Route",
            "App\\Billing\\Money",
            "const App\\Billing\\LIMIT|LIMIT",
            "App\\Billing\\Refund",
            "App\\Errors\\BillingError",
            "App\\Billing\\Status",
            "App\\Billing\\Gateway\\Timeout",
            "RuntimeException",
            "App\\Billing\\Line",
            "function App\\Support\\round",
            "App\\Billing\\Formatter",
            "function App\\Billing\\helper2|helper2",
            "App\\Contracts\\Billable",
            "App\\Billing\\Base",
        ]
    );
    let u = got.uses;
    assert_eq!(
        u.bindings,
        [
            // `use` statements, grouped ones and renames; `function` and `const` imports.
            bind("User", "User", "App\\Models\\User"),
            bind("Order", "Order", "App\\Models\\Order"),
            bind("OrderLine", "Line", "App\\Models\\Line"),
            bind("Contracts", "Contracts", "App\\Contracts"),
            bind("money", "money", "function App\\Support\\money"),
            bind("CURRENCY", "CURRENCY", "const App\\Support\\CURRENCY"),
            bind("Clock", "Clock", "App\\Support\\Clock"),
            bind("stamp", "stamp", "function App\\Support\\stamp"),
            bind("ZONE", "ZONE", "const App\\Support\\ZONE"),
            bind("Logger", "LoggerInterface", "Psr\\Log\\LoggerInterface"),
            // A name no `use` imports gets a binding named as written: in the file's namespace,
            // through an imported first segment, fully qualified, or `namespace\`.
            bind("Service", "Service", "App\\Billing\\Service"),
            bind("Document", "Document", "App\\Billing\\Document"),
            bind("Contracts\\Payable", "Payable", "App\\Contracts\\Payable"),
            bind("\\JsonSerializable", "JsonSerializable", "JsonSerializable"),
            bind(
                "Traits\\HasLines",
                "HasLines",
                "App\\Billing\\Traits\\HasLines"
            ),
            bind("Kind", "Kind", "App\\Billing\\Kind"),
            bind("Factory", "Factory", "App\\Billing\\Factory"),
            bind("Route", "Route", "App\\Billing\\Route"),
            bind("Money", "Money", "App\\Billing\\Money"),
            bind("LIMIT", "LIMIT", "const App\\Billing\\LIMIT|LIMIT"),
            bind("Refund", "Refund", "App\\Billing\\Refund"),
            bind(
                "\\App\\Errors\\BillingError",
                "BillingError",
                "App\\Errors\\BillingError"
            ),
            bind("Status", "Status", "App\\Billing\\Status"),
            bind(
                "Gateway\\Timeout",
                "Timeout",
                "App\\Billing\\Gateway\\Timeout"
            ),
            bind("\\RuntimeException", "RuntimeException", "RuntimeException"),
            bind("Line", "Line", "App\\Billing\\Line"),
            bind(
                "\\App\\Support\\round",
                "round",
                "function App\\Support\\round"
            ),
            bind("namespace\\Money", "Money", "App\\Billing\\Money"),
            bind("Formatter", "Formatter", "App\\Billing\\Formatter"),
            bind(
                "helper2",
                "helper2",
                "function App\\Billing\\helper2|helper2"
            ),
            bind(
                "Contracts\\Billable",
                "Billable",
                "App\\Contracts\\Billable"
            ),
            bind("Base", "Base", "App\\Billing\\Base"),
        ]
    );
    // What the file declares, fully qualified: constants (`const`, `define`), class-likes and
    // functions.
    assert_eq!(
        u.exports,
        [
            declares("const App\\Billing\\LIMIT", "LIMIT"),
            declares("const App\\Billing\\RATE", "RATE"),
            declares("App\\Billing\\Invoice", "Invoice"),
            declares("function App\\Billing\\helper", "helper"),
            declares("App\\Billing\\Payable", "Payable"),
            declares("App\\Billing\\Status", "Status"),
        ]
    );
    assert_eq!(
        u.uses,
        [
            // A class's attributes, `extends`, `implements`, traits, constants and property
            // types are the class's; its `extends` and its traits are also its bases, in the
            // order written (decision 0070), not an interface's `extends` nor an anonymous
            // class's.
            used(Some(0), "Contracts\\Payable", None),
            used(Some(0), "Document", None),
            used(Some(0), "Document", Some("^0")),
            used(Some(0), "Kind", None),
            used(Some(0), "Kind", Some("INVOICE")),
            used(Some(0), "Logger", None),
            used(Some(0), "Service", None),
            used(Some(0), "Traits\\HasLines", None),
            used(Some(0), "Traits\\HasLines", Some("^1")),
            used(Some(0), "\\JsonSerializable", None),
            // Promoted and variadic parameters' types; a static call keeps its member, beside
            // the class's use (decision 0069).
            used(Some(1), "Factory", None),
            used(Some(1), "Factory", Some("logger")),
            used(Some(1), "OrderLine", None),
            used(Some(1), "User", None),
            // Calls, constants, `instanceof`, `new`, `catch`, an arrow function's types, `X::Y`;
            // `self::class` and `static::KIND` are not uses; `parent::total()` is one of the
            // class's `extends` name with its member (decision 0069); `$this->send()`, which
            // `Invoice` does not declare, one it may inherit (decision 0070).
            used(Some(2), "CURRENCY", None),
            used(Some(2), "Clock", None),
            used(Some(2), "Document", Some("total")),
            used(Some(2), "Gateway\\Timeout", None),
            used(Some(2), "LIMIT", None),
            used(Some(2), "Line", None),
            used(Some(2), "Money", None),
            used(Some(2), "Money", Some("ZERO")),
            used(Some(2), "Order", None),
            used(Some(2), "Refund", None),
            used(Some(2), "Route", None),
            used(Some(2), "Self", Some("send")),
            used(Some(2), "Status", None),
            used(Some(2), "Status", Some("FAILED")),
            used(Some(2), "ZONE", None),
            used(Some(2), "\\App\\Errors\\BillingError", None),
            used(Some(2), "\\App\\Support\\round", None),
            used(Some(2), "\\RuntimeException", None),
            used(Some(2), "money", None),
            used(Some(2), "namespace\\Money", None),
            used(Some(2), "stamp", None),
            // A named argument's name and `$u::class` are not uses.
            used(Some(3), "Formatter", None),
            used(Some(3), "Formatter", Some("format")),
            used(Some(3), "User", None),
            used(Some(3), "helper2", None),
            used(Some(4), "Contracts\\Billable", None),
            used(Some(5), "\\JsonSerializable", None),
            // An anonymous class's parent.
            used(Some(6), "Base", None),
        ]
    );
    assert!(u.tests.is_empty());
}

#[test]
fn php_global_code_and_braced_namespaces() {
    let src = "<?php
namespace {
    require 'lib/boot.php';
    include_once(__DIR__ . '/../shared/util.php');
    require dirname(__DIR__, 2) . '/top.php';

    if (!function_exists('greet')) {
        function greet(Person $p): string
        {
            return label($p) . VERSION;
        }
    }
}

namespace Shop {
    use Shop\\Model\\Cart;

    class Basket extends Cart
    {
    }
}

namespace {
    $basket = new Shop\\Basket();
    greet($basket);
}
";
    let got = Extractor::default().extract("public/index.php", src.as_bytes());
    // In the global namespace a function or constant has no fallback.
    assert_eq!(
        got.imports,
        [
            "lib/boot.php",
            "../shared/util.php",
            "../../top.php",
            "Person",
            "function label",
            "const VERSION",
            "Shop\\Model\\Cart",
            "Shop\\Basket",
            "function greet",
        ]
    );
    assert_eq!(
        got.uses.exports,
        [
            declares("function greet", "greet"),
            declares("Shop\\Basket", "Basket"),
        ]
    );
    assert_eq!(
        got.uses.uses,
        [
            used(None, "Shop\\Basket", None),
            used(None, "greet", None),
            used(Some(0), "Person", None),
            used(Some(0), "VERSION", None),
            used(Some(0), "label", None),
            used(Some(1), "Cart", None),
            // `extends Cart`: its base (decision 0070).
            used(Some(1), "Cart", Some("^0")),
        ]
    );
}

// --- Repos ---

/// A fresh folder holding `repo/` (with `files` committed) and `home/`.
fn setup(name: &str, files: &[(&str, &str)]) -> (PathBuf, PathBuf, PathBuf) {
    let (dir, repo) = common::repo("php", name);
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

fn users(sg: &SymbolGraph, path: &str, name: &str) -> Vec<String> {
    let i = sg.file_of(path).expect(path);
    let k = sg.files()[i]
        .symbols()
        .position(|s| s.name == name && s.parent.is_none())
        .expect(name);
    sg.used_by(sg.symbol_node(i, k))
        .iter()
        .map(|&u| label(sg, u))
        .collect()
}

const COMPOSER: &str = r#"{
    "name": "acme/app",
    "autoload": {
        "psr-4": {
            "App\\": ["src/", "lib/"],
            "App\\Domain\\": "domain/"
        },
        "psr-0": {"Legacy_": "legacy/"},
        "files": ["src/Support/helpers.php"]
    },
    "autoload-dev": {
        "psr-4": {"App\\Tests\\": "tests/"}
    }
}
"#;

const INVOICE: &str = "<?php

namespace App\\Billing;

use Acme\\Lib\\Client;
use App\\Domain\\Money;
use App\\Models\\User;
use function App\\Support\\format;

/** An invoice. */
class Invoice
{
    public function total(User $user): Money
    {
        return new Money(format($user->cents));
    }

    public function lines(): array
    {
        return [new Line(), new Client()];
    }
}
";

const INVOICE_TEST: &str = "<?php

namespace App\\Tests\\Billing;

use App\\Billing\\Invoice;
use App\\Models\\User;
use App\\Tests\\TestCase;

final class InvoiceTest extends TestCase
{
    public function testTotal(): void
    {
        (new Invoice())->total(new User());
    }
}
";

/// An application with Composer's PSR-4 (two paths for one prefix, a longer prefix), PSR-0 and
/// `autoload-dev` maps, functions and a constant in an autoloaded file, a global function
/// reached by `require` and by the global fallback, a tracked vendor package, and PHPUnit tests.
fn app() -> Vec<(&'static str, &'static str)> {
    vec![
        ("composer.json", COMPOSER),
        ("src/Billing/Invoice.php", INVOICE),
        (
            "src/Billing/Line.php",
            "<?php\n\nnamespace App\\Billing;\n\nclass Line\n{\n}\n",
        ),
        (
            "src/Kernel.php",
            "<?php

namespace App;

use const App\\Support\\CURRENCY;

class Kernel
{
    public function boot(): Billing\\Line
    {
        return new Billing\\Line();
    }

    public function currency(): string
    {
        return CURRENCY;
    }
}
",
        ),
        (
            "lib/Models/User.php",
            "<?php\n\nnamespace App\\Models;\n\nclass User\n{\n    public int $cents = 0;\n}\n",
        ),
        (
            "domain/Money.php",
            "<?php\n\nnamespace App\\Domain;\n\nfinal class Money\n{\n    public function __construct(public string $text)\n    {\n    }\n}\n",
        ),
        (
            "src/Support/helpers.php",
            "<?php

namespace App\\Support;

const CURRENCY = 'EUR';

function format(int $cents): string
{
    return number_format($cents / 100, 2);
}
",
        ),
        (
            "src/global.php",
            "<?php\n\nfunction legacy_helper(): int\n{\n    return 1;\n}\n",
        ),
        (
            "legacy/Legacy/Report.php",
            "<?php\n\nclass Legacy_Report\n{\n}\n",
        ),
        (
            "src/Report/Builder.php",
            "<?php

namespace App\\Report;

require_once __DIR__ . '/../global.php';

class Builder
{
    public function run(): \\Legacy_Report
    {
        legacy_helper();
        return new \\Legacy_Report();
    }
}
",
        ),
        (
            "vendor/acme/lib/composer.json",
            "{\"autoload\": {\"psr-4\": {\"Acme\\\\Lib\\\\\": \"src/\"}}}\n",
        ),
        (
            "vendor/acme/lib/src/Client.php",
            "<?php\n\nnamespace Acme\\Lib;\n\nclass Client\n{\n}\n",
        ),
        (
            "tests/TestCase.php",
            "<?php\n\nnamespace App\\Tests;\n\nabstract class TestCase\n{\n}\n",
        ),
        ("tests/Billing/InvoiceTest.php", INVOICE_TEST),
        (
            "tests/Unit/Billing/LineTest.php",
            "<?php

namespace App\\Tests\\Unit\\Billing;

final class LineTest
{
    public function testNothing(): void
    {
    }
}
",
        ),
    ]
}

const PROFILE: &str = "[tests]\ncommand = \"vendor/bin/phpunit {files}\"\n";

const PHP_SEEN: &str = "from resolved use statements, namespaces, Composer autoload maps and includes; not seen: method calls on objects other than $this ($obj->m()), names in strings and docblocks, dynamic includes, vendor packages";

// --- Resolution ---

#[test]
fn names_resolve_through_composer_maps_declarations_and_includes() {
    let (_dir, repo, home) = setup("resolve", &app());
    let mut store = open(&home);
    let (_c, _r, graph, _sg) = refresh(&mut store, &home, &repo);
    // `App\Domain\` (the longer prefix) to `domain/`, `App\` to its second path `lib/`, a
    // namespace-relative class, a function of an autoloaded file; the vendor class is not
    // resolved.
    assert_eq!(
        graph.imports("src/Billing/Invoice.php"),
        [
            "domain/Money.php",
            "lib/Models/User.php",
            "src/Billing/Line.php",
            "src/Support/helpers.php"
        ]
    );
    // A partially qualified name (`Billing\Line` in `App`) and an imported constant.
    assert_eq!(
        graph.imports("src/Kernel.php"),
        ["src/Billing/Line.php", "src/Support/helpers.php"]
    );
    // PSR-0 (`Legacy_Report`), `require_once __DIR__ . '/../global.php'`, and the global
    // fallback of an unqualified function in a namespace.
    assert_eq!(
        graph.imports("src/Report/Builder.php"),
        ["legacy/Legacy/Report.php", "src/global.php"]
    );
    // `autoload-dev` maps the tests' own namespace.
    assert_eq!(
        graph.imports("tests/Billing/InvoiceTest.php"),
        [
            "lib/Models/User.php",
            "src/Billing/Invoice.php",
            "tests/TestCase.php"
        ]
    );
    // `vendor/` is never part of an answer, though its composer.json maps the class.
    assert!(graph.importers("vendor/acme/lib/src/Client.php").is_empty());
}

#[test]
fn a_monorepo_of_two_composer_packages() {
    let (_dir, repo, home) = setup(
        "monorepo",
        &[
            (
                "packages/billing/composer.json",
                r#"{"autoload": {"psr-4": {"Acme\\Billing\\": "src/"}}}"#,
            ),
            (
                "packages/billing/src/Invoice.php",
                "<?php\n\nnamespace Acme\\Billing;\n\nclass Invoice\n{\n}\n",
            ),
            (
                "packages/shop/composer.json",
                r#"{"autoload": {"psr-4": {"Acme\\Shop\\": ["src/", "src-legacy/"]}},
                    "autoload-dev": {"psr-4": {"Acme\\Shop\\Tests\\": "tests/"}}}"#,
            ),
            (
                "packages/shop/src/Checkout.php",
                "<?php\n\nnamespace Acme\\Shop;\n\nuse Acme\\Billing\\Invoice;\n\nclass Checkout\n{\n    public function pay(): Invoice\n    {\n        return new Invoice();\n    }\n}\n",
            ),
            (
                "packages/shop/src-legacy/Cart.php",
                "<?php\n\nnamespace Acme\\Shop;\n\nclass Cart\n{\n    public function checkout(): Checkout\n    {\n        return new Checkout();\n    }\n}\n",
            ),
            (
                "packages/shop/tests/CheckoutTest.php",
                "<?php\n\nnamespace Acme\\Shop\\Tests;\n\nuse Acme\\Shop\\Checkout;\n\nclass CheckoutTest\n{\n    public function testPay(): void\n    {\n        (new Checkout())->pay();\n    }\n}\n",
            ),
        ],
    );
    let mut store = open(&home);
    let (c, r, graph, sg) = refresh(&mut store, &home, &repo);
    assert_eq!(
        graph.imports("packages/shop/src/Checkout.php"),
        ["packages/billing/src/Invoice.php"]
    );
    assert_eq!(
        graph.imports("packages/shop/src-legacy/Cart.php"),
        ["packages/shop/src/Checkout.php"]
    );
    assert_eq!(
        users(&sg, "packages/billing/src/Invoice.php", "Invoice"),
        ["packages/shop/src/Checkout.php#Checkout.pay"]
    );
    // The package's test is found by name and as an importer.
    assert_eq!(
        ask(&store, &c, &r, &graph, "packages/shop/src/Checkout.php"),
        "packages/shop/src/Checkout.php
imported by 2 files, 1 of them tests:
  packages/shop/src-legacy/Cart.php
  packages/shop/tests/CheckoutTest.php
tests to run (1):
  packages/shop/tests/CheckoutTest.php  same name"
    );
}

// --- The symbol graph ---

#[test]
fn uses_resolve_through_imports_namespaces_and_fallbacks() {
    let (_dir, repo, home) = setup("symbols", &app());
    let mut store = open(&home);
    let (_c, _r, _graph, sg) = refresh(&mut store, &home, &repo);
    assert_eq!(
        users(&sg, "lib/Models/User.php", "User"),
        [
            "src/Billing/Invoice.php#Invoice.total",
            "tests/Billing/InvoiceTest.php#InvoiceTest.testTotal"
        ]
    );
    assert_eq!(
        users(&sg, "src/Support/helpers.php", "format"),
        ["src/Billing/Invoice.php#Invoice.total"]
    );
    assert_eq!(
        users(&sg, "src/Billing/Line.php", "Line"),
        [
            "src/Billing/Invoice.php#Invoice.lines",
            "src/Kernel.php#Kernel.boot"
        ]
    );
    assert_eq!(
        users(&sg, "domain/Money.php", "Money"),
        ["src/Billing/Invoice.php#Invoice.total"]
    );
    assert_eq!(
        users(&sg, "src/global.php", "legacy_helper"),
        ["src/Report/Builder.php#Builder.run"]
    );
    assert_eq!(
        users(&sg, "legacy/Legacy/Report.php", "Legacy_Report"),
        ["src/Report/Builder.php#Builder.run"]
    );
    assert_eq!(
        users(&sg, "tests/TestCase.php", "TestCase"),
        ["tests/Billing/InvoiceTest.php#InvoiceTest"]
    );
}

// --- impact ---

#[test]
fn impact_of_a_php_file_class_and_method_with_their_tests() {
    let (_dir, repo, home) = setup("impact", &app());
    write(&home, "profiles/repo.toml", PROFILE);
    let mut store = open(&home);
    let (c, r, graph, _sg) = refresh(&mut store, &home, &repo);
    assert_eq!(
        ask(&store, &c, &r, &graph, "src/Billing/Invoice.php"),
        "src/Billing/Invoice.php
imported by 1 file, 1 of them tests:
  tests/Billing/InvoiceTest.php
tests to run (1):
  tests/Billing/InvoiceTest.php  same name
run: vendor/bin/phpunit tests/Billing/InvoiceTest.php"
    );
    // `tests/Unit/Billing/LineTest.php` by name, a suite folder between `tests/` and the path.
    assert_eq!(
        ask(&store, &c, &r, &graph, "src/Billing/Line.php"),
        "src/Billing/Line.php
imported by 2 files:
  src/Billing/Invoice.php
  src/Kernel.php
tests to run (2):
  tests/Unit/Billing/LineTest.php  same name
  tests/Billing/InvoiceTest.php  imports an importer
run: vendor/bin/phpunit tests/Unit/Billing/LineTest.php tests/Billing/InvoiceTest.php"
    );
    let h = &git(&repo, &["hash-object", "src/Billing/Invoice.php"])[..7];
    assert_eq!(
        ask(&store, &c, &r, &graph, "Invoice"),
        format!(
            "{PHP_SEEN}
src/Billing/Invoice.php:11-22  class Invoice  # An invoice.  [{h}]
1 use in 1 file, 1 of them tests:
  tests/Billing/InvoiceTest.php:11-14  InvoiceTest.testTotal
tests to run (1):
  tests/Billing/InvoiceTest.php  same name
run: vendor/bin/phpunit tests/Billing/InvoiceTest.php"
        )
    );
    // A method: the users of its class that mention it (`$obj->total()` is not resolved).
    assert_eq!(
        ask(&store, &c, &r, &graph, "Invoice.total"),
        format!(
            "approximate: users of its class that mention total, and its uses through $this, self, static, parent and the class's name, its subclasses' and its trait's users' included; {PHP_SEEN}
src/Billing/Invoice.php:13-16  public function Invoice.total(User $user): Money  [{h}]
1 use in 1 file, 1 of them tests:
  tests/Billing/InvoiceTest.php:11-14  InvoiceTest.testTotal
tests to run (1):
  tests/Billing/InvoiceTest.php  same name
run: vendor/bin/phpunit tests/Billing/InvoiceTest.php"
        )
    );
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

#[test]
fn impact_of_a_php_edit_and_a_deleted_class() {
    let (_dir, repo, home) = setup("changed", &app());
    write(&home, "profiles/repo.toml", PROFILE);
    let ops = Ops::open(&home).unwrap();
    assert_eq!(
        impact_of(&ops, &repo, "--changed"),
        "nothing changed against HEAD"
    );
    write(
        &repo,
        "src/Support/helpers.php",
        "<?php

namespace App\\Support;

const CURRENCY = 'EUR';

function format(int $cents): string
{
    return number_format($cents / 100, 3);
}
",
    );
    git(&repo, &["rm", "-q", "src/Billing/Line.php"]);
    let h = &git(&repo, &["hash-object", "src/Support/helpers.php"])[..7];
    // The deleted class file still has the files that imported it, through PSR-4, and its
    // test by name.
    assert_eq!(
        impact_of(&ops, &repo, "--changed"),
        format!(
            "2 files changed against HEAD: 1 symbol changed, 0 added, 1 removed
src/Support/helpers.php:7-10  function format(int $cents): string  [{h}]
changed, 1 use in 1 file:
  src/Billing/Invoice.php:13-16  Invoice.total
src/Billing/Line.php
deleted, imported by 2 files:
  src/Billing/Invoice.php
  src/Kernel.php
removed: Line (src/Billing/Line.php)
tests to run (2):
  tests/Billing/InvoiceTest.php  imports a user
  tests/Unit/Billing/LineTest.php  same name
run: vendor/bin/phpunit tests/Billing/InvoiceTest.php tests/Unit/Billing/LineTest.php"
        )
    );
}

// --- The graph methods ---

fn method(ops: &Ops, root: &Path, name: &str, mut params: Value) -> Value {
    params["cwd"] = json!(root.to_string_lossy());
    ops.handle(name, params).unwrap()
}

#[test]
fn graph_methods_on_a_php_repo() {
    let (_dir, repo, home) = setup("graph", &app());
    write(&home, "profiles/repo.toml", PROFILE);
    let ops = Ops::open(&home).unwrap();
    let file = method(
        &ops,
        &repo,
        "graph.file",
        json!({"path": "src/Billing/Invoice.php"}),
    );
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
        paths(&file["imports"]),
        [
            "domain/Money.php",
            "lib/Models/User.php",
            "src/Billing/Line.php",
            "src/Support/helpers.php"
        ]
    );
    assert_eq!(paths(&file["importers"]), ["tests/Billing/InvoiceTest.php"]);
    let class = &file["symbols"][0];
    assert_eq!(class["name"], "Invoice");
    assert_eq!(class["used_by"], 1);

    let symbol = method(&ops, &repo, "graph.symbol", json!({"target": "format"}));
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
    assert_eq!(names(&symbol["used_by"]), ["src/Billing/Invoice.php:13-16"]);
}

// --- PHP beside TypeScript ---

/// PHP and TypeScript in one repo with a TypeScript test command: each resolves its own, a name
/// both define gets each language's first line, and the `run:` line never hands a `.php` file
/// to the TypeScript runner.
#[test]
fn php_and_typescript_in_one_repo_each_resolve_their_own() {
    let mut files = app();
    files.push((
        "web/src/format.ts",
        "export function format(x: number): string {\n  return String(x);\n}\n",
    ));
    files.push((
        "web/src/cart.ts",
        "import { format } from './format';\nexport function show(): string {\n  return format(1);\n}\n",
    ));
    files.push((
        "web/src/format.test.ts",
        "import { format } from './format';\ntest('f', () => format(2));\n",
    ));
    let (_dir, repo, home) = setup("mixed", &files);
    write(
        &home,
        "profiles/repo.toml",
        "[tests]\ncommand = \"vitest run {files}\"\n",
    );
    {
        let mut store = open(&home);
        let (_c, _r, graph, sg) = refresh(&mut store, &home, &repo);
        assert_eq!(graph.imports("web/src/cart.ts"), ["web/src/format.ts"]);
        assert_eq!(
            users(&sg, "web/src/format.ts", "format"),
            ["web/src/cart.ts#show", "web/src/format.test.ts"]
        );
        assert_eq!(
            users(&sg, "src/Support/helpers.php", "format"),
            ["src/Billing/Invoice.php#Invoice.total"]
        );
    }
    let ops = Ops::open(&home).unwrap();
    const TS_SEEN: &str = "from resolved imports and re-exports; not seen: uses through an object other than a namespace import (a method's through an instance are looked for only in the files that use its class), aliases not in a tsconfig or jsconfig, external packages";
    let ts = &git(&repo, &["hash-object", "web/src/format.ts"])[..7];
    let php = &git(&repo, &["hash-object", "src/Support/helpers.php"])[..7];
    assert_eq!(
        impact_of(&ops, &repo, "format"),
        format!(
            "{PHP_SEEN}
{TS_SEEN}
src/Support/helpers.php:7-10  function format(int $cents): string  [{php}]
1 use in 1 file:
  src/Billing/Invoice.php:13-16  Invoice.total
tests to run (1):
  tests/Billing/InvoiceTest.php  imports a user
web/src/format.ts:1-3  function format(x: number): string  [{ts}]
2 uses in 2 files, 1 of them tests:
  web/src/cart.ts:2-4  show
  web/src/format.test.ts
tests to run (1):
  web/src/format.test.ts  same name
run: vitest run web/src/format.test.ts
run the PHP tests: vendor/bin/phpunit tests/Billing/InvoiceTest.php"
        )
    );
    // Only PHP tests: no TypeScript command at all.
    assert!(
        impact_of(&ops, &repo, "src/Billing/Line.php").ends_with(
            "\nrun the PHP tests: vendor/bin/phpunit tests/Unit/Billing/LineTest.php tests/Billing/InvoiceTest.php"
        )
    );
}

/// A PHP test command takes the PHP tests; a Cargo command never does; a command without
/// `{files}` that is not Cargo's may run them and is kept before the PHPUnit line.
#[test]
fn the_run_line_hands_php_tests_only_to_a_php_command() {
    let (_dir, repo, home) = setup("run_line", &app());
    let ops = Ops::open(&home).unwrap();
    let ends = |command: &str| {
        write(
            &home,
            "profiles/repo.toml",
            &format!("[tests]\ncommand = \"{command}\"\n"),
        );
        let got = impact_of(&ops, &repo, "src/Billing/Invoice.php");
        got[got.find("\nrun").expect(&got)..].to_string()
    };
    assert_eq!(
        ends("vendor/bin/phpunit {files}"),
        "\nrun: vendor/bin/phpunit tests/Billing/InvoiceTest.php"
    );
    assert_eq!(ends("composer test"), "\nrun: composer test");
    assert_eq!(
        ends("cargo test"),
        "\nrun the PHP tests: vendor/bin/phpunit tests/Billing/InvoiceTest.php"
    );
    assert_eq!(
        ends("just test"),
        "\nrun: just test\nrun the PHP tests: vendor/bin/phpunit tests/Billing/InvoiceTest.php"
    );
    assert_eq!(
        ends("vitest run {files}"),
        "\nrun the PHP tests: vendor/bin/phpunit tests/Billing/InvoiceTest.php"
    );
}

// --- Sixth audit ---

/// H1: an include path nested deeper than the stack is read with a loop, and one climbing more
/// than 32 folders gives nothing; the usual forms still resolve. Since the depth limit
/// (2026-11-24) each nests as deep as `beacon::index::MAX_DEPTH` allows (one level of the tree
/// per parenthesis, three per `dirname(`), and 20,000 levels give nothing.
#[test]
fn a_deeply_nested_include_path_does_not_overflow_the_stack_h1() {
    let parens = |n: usize| {
        format!(
            "<?php\nrequire {}__DIR__{} . '/x.php';\nfunction after() {{}}\n",
            "(".repeat(n),
            ")".repeat(n)
        )
    };
    let dirnames = |n: usize| {
        format!(
            "<?php\nrequire {}__DIR__{} . '/x.php';\nfunction after() {{}}\n",
            "dirname(".repeat(n),
            ")".repeat(n)
        )
    };
    for src in [parens(20_000), dirnames(20_000)] {
        let got = Extractor::default().extract("app/a.php", src.as_bytes());
        assert_eq!(got, beacon::index::Extracted::default());
    }
    let limit = beacon::index::MAX_DEPTH;
    let got = Extractor::default().extract("app/a.php", parens(limit - 20).as_bytes());
    assert!(got.symbols.iter().any(|s| s.name == "after"));
    assert_eq!(got.imports, ["./x.php"]);
    let got = Extractor::default().extract("app/a.php", dirnames(limit / 3 - 10).as_bytes());
    assert!(got.symbols.iter().any(|s| s.name == "after"));
    assert!(got.imports.is_empty(), "{:?}", got.imports);
    let src = "<?php\nrequire dirname(__DIR__, 2) . '/x.php';\nrequire ((dirname(dirname(__FILE__)))) . '/y.php';\nrequire dirname(__DIR__, 9223372036854775807) . '/z.php';\nrequire dirname(__DIR__, 33) . '/w.php';\n";
    let got = Extractor::default().extract("app/a.php", src.as_bytes());
    assert_eq!(got.imports, ["../../x.php", "../y.php"]);
}

/// H3: a built-in function or constant (`strlen`, `\in_array`, `PHP_EOL`) is no use and gives
/// no import edge, unless the file declares a function of that name; other names still do.
#[test]
fn php_built_ins_give_no_edges_h3() {
    let src = "<?php
namespace App\\Util;

function count(array $a): int
{
    return 0;
}

class C
{
    public function m(array $a)
    {
        return count($a) + strlen('x') + \\strlen('y') + PHP_EOL + helper() + \\in_array(1, $a) + MY_CONST + E_ALL;
    }
}
";
    let got = Extractor::default().extract("src/Util/C.php", src.as_bytes());
    assert_eq!(
        got.imports,
        [
            "function App\\Util\\count|count",
            "function App\\Util\\helper|helper",
            "const App\\Util\\MY_CONST|MY_CONST",
        ]
    );
    assert_eq!(
        got.uses.uses,
        [
            used(Some(2), "MY_CONST", None),
            used(Some(2), "count", None),
            used(Some(2), "helper", None),
        ]
    );
}

/// H4: Laravel's flat `tests/Feature/<Name>Test.php` and a Symfony bundle's `Tests/` folder are
/// found by name.
#[test]
fn laravel_flat_and_symfony_tests_are_found_by_name_h4() {
    let (_dir, repo, home) = setup(
        "h4",
        &[
            (
                "composer.json",
                r#"{"autoload": {"psr-4": {"App\\": "app/", "Acme\\": "src/Acme/"}}}"#,
            ),
            (
                "app/Http/Controllers/UserController.php",
                "<?php\n\nnamespace App\\Http\\Controllers;\n\nclass UserController\n{\n}\n",
            ),
            (
                "tests/Feature/UserControllerTest.php",
                "<?php\n\nnamespace Tests\\Feature;\n\nclass UserControllerTest\n{\n}\n",
            ),
            (
                "src/Acme/BlogBundle/Controller/PostController.php",
                "<?php\n\nnamespace Acme\\BlogBundle\\Controller;\n\nclass PostController\n{\n}\n",
            ),
            (
                "src/Acme/BlogBundle/Tests/Controller/PostControllerTest.php",
                "<?php\n\nnamespace Acme\\BlogBundle\\Tests\\Controller;\n\nclass PostControllerTest\n{\n}\n",
            ),
            // A bundle without `src/` (its `Tests/` beside `Controller/`).
            (
                "bundles/Legacy/Controller/HomeController.php",
                "<?php\n\nnamespace Legacy\\Controller;\n\nclass HomeController\n{\n}\n",
            ),
            (
                "bundles/Legacy/Tests/Controller/HomeControllerTest.php",
                "<?php\n\nnamespace Legacy\\Tests\\Controller;\n\nclass HomeControllerTest\n{\n}\n",
            ),
        ],
    );
    let mut store = open(&home);
    let (c, r, graph, _sg) = refresh(&mut store, &home, &repo);
    for (path, test) in [
        (
            "app/Http/Controllers/UserController.php",
            "tests/Feature/UserControllerTest.php",
        ),
        (
            "src/Acme/BlogBundle/Controller/PostController.php",
            "src/Acme/BlogBundle/Tests/Controller/PostControllerTest.php",
        ),
        (
            "bundles/Legacy/Controller/HomeController.php",
            "bundles/Legacy/Tests/Controller/HomeControllerTest.php",
        ),
    ] {
        let got = ask(&store, &c, &r, &graph, path);
        assert!(
            got.contains(&format!("tests to run (1):\n  {test}  same name")),
            "{got}"
        );
    }
}

/// X4: a test in a folder of `tests/` that mirrors another namespace is not that namespace's
/// same-name test (Symfony's `Entity\User` and `Security\User`); a suite folder and a test
/// directly in `tests/` still are.
#[test]
fn mirrored_test_folders_match_only_their_own_namespace_x4() {
    let class =
        |ns: &str, name: &str| format!("<?php\n\nnamespace {ns};\n\nclass {name}\n{{\n}}\n");
    let files = [
        ("src/Entity/User.php", class("App\\Entity", "User")),
        ("src/Security/User.php", class("App\\Security", "User")),
        (
            "tests/Entity/UserTest.php",
            class("App\\Tests\\Entity", "UserTest"),
        ),
        ("src/Support/Clock.php", class("App\\Support", "Clock")),
        ("tests/ClockTest.php", class("App\\Tests", "ClockTest")),
        (
            "tests/Unit/Support/ClockTest.php",
            class("App\\Tests\\Unit\\Support", "ClockTest"),
        ),
    ];
    let mut all: Vec<(&str, &str)> = files.iter().map(|(p, t)| (*p, t.as_str())).collect();
    all.push((
        "composer.json",
        r#"{"autoload": {"psr-4": {"App\\": "src/"}}, "autoload-dev": {"psr-4": {"App\\Tests\\": "tests/"}}}"#,
    ));
    let (_dir, repo, home) = setup("x4", &all);
    let mut store = open(&home);
    let (c, r, graph, _sg) = refresh(&mut store, &home, &repo);
    let got = ask(&store, &c, &r, &graph, "src/Security/User.php");
    assert!(!got.contains("tests to run"), "{got}");
    let got = ask(&store, &c, &r, &graph, "src/Entity/User.php");
    assert!(
        got.contains("tests to run (1):\n  tests/Entity/UserTest.php  same name"),
        "{got}"
    );
    let got = ask(&store, &c, &r, &graph, "src/Support/Clock.php");
    assert!(
        got.contains(
            "tests to run (2):\n  tests/ClockTest.php  same name\n  tests/Unit/Support/ClockTest.php  same name"
        ),
        "{got}"
    );
}

/// H5: in a class body the grammar turns into a syntax error (a typed constant with a keyword
/// name), a name before `::` is still a use of a class-like, the class's (its method is lost
/// with the error; `make`, split from `Foo::` into the next error node, is not read).
#[test]
fn names_before_a_double_colon_in_a_syntax_error_are_uses_h5() {
    let src = "<?php\nnamespace App;\nuse App\\Lib\\Foo;\nclass E3 { public const string DEFAULT = Foo::class; public function m(): mixed { return Foo::make(); } }\n";
    let got = Extractor::default().extract("src/E3.php", src.as_bytes());
    assert_eq!(got.imports, ["App\\Lib\\Foo"]);
    assert_eq!(got.uses.uses, [used(Some(0), "Foo", None)]);
}

/// H6: PHP runners after environment assignments, Laravel Sail and `artisan test` take the PHP
/// tests; the PHP tests' own line names Pest in a repo that has it.
#[test]
fn php_runners_sail_artisan_and_pest_h6() {
    let (_dir, repo, home) = setup("h6", &app());
    let ops = Ops::open(&home).unwrap();
    let ends = |command: &str| {
        write(
            &home,
            "profiles/repo.toml",
            &format!("[tests]\ncommand = \"{command}\"\n"),
        );
        let got = impact_of(&ops, &repo, "src/Billing/Invoice.php");
        got[got.find("\nrun").expect(&got)..].to_string()
    };
    assert_eq!(
        ends("XDEBUG_MODE=coverage vendor/bin/phpunit {files}"),
        "\nrun: XDEBUG_MODE=coverage vendor/bin/phpunit tests/Billing/InvoiceTest.php"
    );
    assert_eq!(ends("sail test"), "\nrun: sail test");
    assert_eq!(
        ends("./vendor/bin/sail artisan test"),
        "\nrun: ./vendor/bin/sail artisan test"
    );
    assert_eq!(
        ends("docker compose exec app php artisan test"),
        "\nrun: docker compose exec app php artisan test"
    );
    // Without Pest, PHPUnit.
    assert_eq!(
        ends("npx vitest run {files}"),
        "\nrun the PHP tests: vendor/bin/phpunit tests/Billing/InvoiceTest.php"
    );
    let mut files = app();
    let composer = COMPOSER.replace(
        "\"name\": \"acme/app\",",
        "\"name\": \"acme/app\",\n    \"require-dev\": {\"pestphp/pest\": \"^2.0\"},",
    );
    files[0] = ("composer.json", composer.as_str());
    let (_dir, repo, home) = setup("h6_pest", &files);
    write(
        &home,
        "profiles/repo.toml",
        "[tests]\ncommand = \"npx vitest run {files}\"\n",
    );
    let ops = Ops::open(&home).unwrap();
    let got = impact_of(&ops, &repo, "src/Billing/Invoice.php");
    assert!(
        got.ends_with("\nrun the PHP tests: vendor/bin/pest tests/Billing/InvoiceTest.php"),
        "{got}"
    );
}

// --- Timing ---

/// Builds the import graph and the symbol graph of a generated PHP repo of 10,000 class files
/// in 100 namespaces under one PSR-4 prefix, each importing three classes, calling a function of
/// an autoloaded file and two built-in functions. Run with `cargo test --release --test
/// php_imports php_graph_build_timing -- --ignored --nocapture`.
#[test]
#[ignore]
fn php_graph_build_timing() {
    let (_dir, repo, home) = setup(
        "timing",
        &[(
            "composer.json",
            r#"{"autoload": {"psr-4": {"App\\": "src/"}, "files": ["src/functions.php"]}}"#,
        )],
    );
    write(
        &repo,
        "src/functions.php",
        "<?php\n\nnamespace App;\n\nfunction helper(int $x): int\n{\n    return $x;\n}\n",
    );
    for i in 0..10_000 {
        let mut text = format!("<?php\n\nnamespace App\\D{};\n\n", i / 100);
        for k in 1..=3 {
            let j = (i * 7 + k * 131) % 10_000;
            text.push_str(&format!("use App\\D{}\\C{j} as A{k};\n", j / 100));
        }
        text.push_str(&format!(
            "use function App\\helper;\n\nclass C{i}\n{{\n    public function run(A1 $a): A2\n    {{\n        $n = helper(count([1]) + strlen('x'));\n        return new A2(A3::make($n));\n    }}\n}}\n"
        ));
        write(&repo, &format!("src/D{}/C{i}.php", i / 100), &text);
    }
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "many"]);
    let mut store = open(&home);
    let c = git::discover(&repo).unwrap();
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
    assert_eq!(graph.importers("src/functions.php").len(), 10_000);
    let (m, lo, hi) = median(&mut || {
        SymbolGraph::build(&store, &c, &graph).unwrap();
    });
    println!("symbol graph build: median {m:.1} ms over 5 (min {lo:.1}, max {hi:.1})");
}

/// The sixth audit's H3 shape: 10,000 class files in 100 namespaces under PSR-4, each with ten
/// `use` lines and six methods with typed parameters, a global helper and constant, `PHP_EOL`,
/// `E_ALL`, `instanceof`, `throw new \RuntimeException`, static calls, and five built-in calls
/// per method (30 distinct per file). Run with `cargo test --release --test it
/// php_imports::php_realistic_graph_build_timing -- --ignored --nocapture`.
#[test]
#[ignore]
fn php_realistic_graph_build_timing() {
    const BUILTINS: [&str; 30] = [
        "count",
        "strlen",
        "array_map",
        "array_filter",
        "array_keys",
        "array_values",
        "in_array",
        "implode",
        "explode",
        "str_replace",
        "sprintf",
        "trim",
        "strtolower",
        "strtoupper",
        "substr",
        "strpos",
        "json_encode",
        "json_decode",
        "is_array",
        "is_string",
        "is_null",
        "array_merge",
        "array_key_exists",
        "max",
        "min",
        "intval",
        "round",
        "sort",
        "usort",
        "ucfirst",
    ];
    let (_dir, repo, home) = setup(
        "timing_real",
        &[(
            "composer.json",
            r#"{"autoload": {"psr-4": {"App\\": "src/"}, "files": ["src/helpers.php"]}}"#,
        )],
    );
    write(
        &repo,
        "src/helpers.php",
        "<?php\n\ndefine('APP_LIMIT', 10);\n\nfunction money(int $x): int\n{\n    return $x;\n}\n",
    );
    write(
        &repo,
        "src/Support/Collection.php",
        "<?php\n\nnamespace App\\Support;\n\nclass Collection\n{\n    public static function make(array $a): self\n    {\n        return new self();\n    }\n}\n",
    );
    for i in 0..10_000 {
        let mut text = format!("<?php\n\nnamespace App\\D{};\n\n", i / 100);
        for k in 1..=9 {
            let j = (i * 7 + k * 131) % 10_000;
            text.push_str(&format!("use App\\D{}\\C{j} as A{k};\n", j / 100));
        }
        text.push_str(&format!(
            "use App\\Support\\Collection;\n\nclass C{i}\n{{\n"
        ));
        for m in 0..6 {
            let calls: Vec<String> = BUILTINS[m * 5..m * 5 + 5]
                .iter()
                .map(|f| format!("{f}($a)"))
                .collect();
            text.push_str(&format!(
                "    public function m{m}(A1 $a, ?A2 $b, int $n): A3\n    {{\n        if ($b instanceof A4) {{\n            throw new \\RuntimeException('x' . PHP_EOL);\n        }}\n        error_reporting(E_ALL);\n        $x = money($n) + APP_LIMIT;\n        $y = [{}];\n        return A5::make(A6::KIND, new A7(), Collection::make([]));\n    }}\n\n",
                calls.join(", ")
            ));
        }
        text.push_str("}\n");
        write(&repo, &format!("src/D{}/C{i}.php", i / 100), &text);
    }
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "many"]);
    let mut store = open(&home);
    let c = git::discover(&repo).unwrap();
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
    assert_eq!(graph.importers("src/helpers.php").len(), 10_000);
    let (m, lo, hi) = median(&mut || {
        SymbolGraph::build(&store, &c, &graph).unwrap();
    });
    println!("symbol graph build: median {m:.1} ms over 5 (min {lo:.1}, max {hi:.1})");
}

// --- Uses through `$this`, `self`, `static` and `parent` (decision 0069) ---

/// A Composer package whose methods call each other through `$this`, `self`, `static`,
/// `parent` and the class's name: `Cart` and `Order` both have a `total` and a `count`; `Order`
/// uses the trait `Counts`; `Cart` extends `Base\Model`, which declares `baseOnly`.
fn self_app() -> Vec<(&'static str, &'static str)> {
    vec![
        (
            "composer.json",
            r#"{"autoload": {"psr-4": {"Shop\\": "src/"}}}"#,
        ),
        (
            "src/Base/Model.php",
            "<?php
namespace Shop\\Base;

class Model
{
    public function feeOf($x)
    {
        return $x;
    }

    public function baseOnly()
    {
        return 0;
    }
}
",
        ),
        (
            "src/Cart.php",
            "<?php
namespace Shop;

use Shop\\Base\\Model;

class Cart extends Model
{
    public function total()
    {
        return $this->count() + self::fee();
    }

    public function count()
    {
        $add = function ($x) {
            return $this->feeOf($x);
        };
        return $add(1);
    }

    public static function fee()
    {
        return 1;
    }

    public static function make()
    {
        return static::fee();
    }

    public function feeOf($x)
    {
        return parent::feeOf($x) + $this->baseOnly();
    }
}
",
        ),
        (
            "src/Counts.php",
            "<?php
namespace Shop;

trait Counts
{
    public function tally()
    {
        return $this->step();
    }

    public function step()
    {
        return 1;
    }
}
",
        ),
        (
            "src/Order.php",
            "<?php
namespace Shop;

class Order
{
    use Counts;

    public function total()
    {
        return $this->count() + $this->tally();
    }

    public function count()
    {
        return Cart::make();
    }
}
",
        ),
        (
            "src/Checkout.php",
            "<?php
namespace Shop;

class Checkout
{
    public static function run()
    {
        return Cart::make() + (new Cart())->total();
    }
}
",
        ),
    ]
}

/// The node of the method `name` of `class` in `path`.
fn method_node(sg: &SymbolGraph, path: &str, class: &str, name: &str) -> u32 {
    let i = sg.file_of(path).expect(path);
    let k = sg.files()[i]
        .symbols()
        .position(|s| s.name == name && s.parent.as_deref() == Some(class))
        .expect(name);
    sg.symbol_node(i, k)
}

fn method_uses(sg: &SymbolGraph, path: &str, class: &str, name: &str) -> Vec<String> {
    let id = method_node(sg, path, class, name);
    sg.uses(id).iter().map(|&u| label(sg, u)).collect()
}

fn method_users(sg: &SymbolGraph, path: &str, class: &str, name: &str) -> Vec<String> {
    let id = method_node(sg, path, class, name);
    sg.used_by(id).iter().map(|&u| label(sg, u)).collect()
}

/// Decision 0069: `$this->m()`, `self::m()` and `static::m()` reach the method of that name of
/// the method's own class-like (a trait's too), of two classes with a `count` only the
/// receiver's, through a closure too; `parent::m()` the base's in another file; `C::m()` the
/// class's, beside the class. A method of a used trait or of the base through `$this` is reached
/// since decision 0070; a call on another object is not.
#[test]
fn self_uses_reach_the_methods_of_the_class_like() {
    let (_dir, repo, home) = setup("self_uses", &self_app());
    let mut store = open(&home);
    let (_c, _r, _graph, sg) = refresh(&mut store, &home, &repo);
    let cart = "src/Cart.php";
    assert_eq!(
        method_uses(&sg, cart, "Cart", "total"),
        ["src/Cart.php#Cart.count", "src/Cart.php#Cart.fee"]
    );
    assert_eq!(
        method_uses(&sg, "src/Order.php", "Order", "total"),
        ["src/Counts.php#Counts.tally", "src/Order.php#Order.count"]
    );
    assert_eq!(
        method_uses(&sg, cart, "Cart", "count"),
        ["src/Cart.php#Cart.feeOf"]
    );
    assert_eq!(
        method_uses(&sg, cart, "Cart", "make"),
        ["src/Cart.php#Cart.fee"]
    );
    assert_eq!(
        method_uses(&sg, cart, "Cart", "feeOf"),
        [
            "src/Base/Model.php#Model.feeOf",
            "src/Base/Model.php#Model.baseOnly"
        ]
    );
    assert_eq!(
        method_users(&sg, "src/Base/Model.php", "Model", "baseOnly"),
        ["src/Cart.php#Cart.feeOf"]
    );
    assert_eq!(
        method_uses(&sg, "src/Counts.php", "Counts", "tally"),
        ["src/Counts.php#Counts.step"]
    );
    assert_eq!(
        method_users(&sg, cart, "Cart", "make"),
        ["src/Checkout.php#Checkout.run", "src/Order.php#Order.count"]
    );
    assert_eq!(
        method_uses(&sg, "src/Checkout.php", "Checkout", "run"),
        ["src/Cart.php#Cart", "src/Cart.php#Cart.make"]
    );
}

/// Decision 0069: `impact` of a PHP method lists its callers through `self`, `static` and the
/// class's name; `impact --changed` names them as the changed method's users.
#[test]
fn impact_of_a_php_method_lists_its_callers_through_this() {
    let (_dir, repo, home) = setup("self_uses_impact", &self_app());
    let ops = Ops::open(&home).unwrap();
    let first = |name: &str| {
        format!(
            "approximate: users of its class that mention {name}, and its uses through $this, self, static, parent and the class's name, its subclasses' and its trait's users' included; {PHP_SEEN}"
        )
    };
    let cart = &git(&repo, &["hash-object", "src/Cart.php"])[..7];
    let order = &git(&repo, &["hash-object", "src/Order.php"])[..7];
    assert_eq!(
        impact_of(&ops, &repo, "Cart.fee"),
        format!(
            "{}
src/Cart.php:21-24  public static function Cart.fee()  [{cart}]
2 uses in 1 file:
  src/Cart.php:8-11  Cart.total
  src/Cart.php:26-29  Cart.make
no test uses it",
            first("fee")
        )
    );
    // `Order.total`'s `$this->count()`, not `Cart`'s.
    assert_eq!(
        impact_of(&ops, &repo, "Order.count"),
        format!(
            "{}
src/Order.php:13-16  public function Order.count()  [{order}]
1 use in 1 file:
  src/Order.php:8-11  Order.total
no test uses it",
            first("count")
        )
    );
    let text = std::fs::read_to_string(repo.join("src/Cart.php")).unwrap();
    write(
        &repo,
        "src/Cart.php",
        &text.replace("return 1;", "return 3;"),
    );
    let h = &git(&repo, &["hash-object", "src/Cart.php"])[..7];
    assert_eq!(
        impact_of(&ops, &repo, "--changed"),
        format!(
            "1 file changed against HEAD: 1 symbol changed, 0 added, 0 removed
src/Cart.php:21-24  public static function Cart.fee()  [{h}]
changed, 2 uses in 1 file:
  src/Cart.php:8-11  Cart.total
  src/Cart.php:26-29  Cart.make
no test covers the change"
        )
    );
}

/// Decision 0070: a class's `extends` and the traits a class-like's body uses are its bases, uses
/// whose member is `^` and the base's position, in the order written; with one, a call through
/// its receiver of a method it does not declare is stored. An interface's `extends`, an
/// anonymous class's, and a class-like without a base (`Lone`, the trait `Plain`) give none. A
/// name a trait use gives a trait's method (`name as label`, not a visibility alone) is a use
/// owned by the class-like whose member is `=` (audit 34 WO3).
#[test]
fn php_uses_of_inherited_members() {
    let got = Extractor::default().extract("src/Cart.php", &fixture("inherited.php"));
    let names: Vec<(&str, Option<&str>)> = got
        .symbols
        .iter()
        .map(|s| (s.name.as_str(), s.parent.as_deref()))
        .collect();
    assert_eq!(
        names,
        [
            ("Priced", None),
            ("price", Some("Priced")),
            ("Totals", None),
            ("total", Some("Totals")),
            ("Plain", None),
            ("run", Some("Plain")),
            ("Cart", None),
            ("price", Some("Cart")),
            ("Lone", None),
            ("go", Some("Lone")),
            ("Kind", None),
            ("label", Some("Kind")),
            ("Named", None),
            ("name", Some("Named")),
            ("Labelled", None),
            ("go", Some("Labelled")),
        ]
    );
    assert_eq!(
        got.uses.uses,
        [
            used(Some(0), "Base\\Pricing", None),
            // A trait using a trait.
            used(Some(2), "Counts", None),
            used(Some(2), "Counts", Some("^0")),
            used(Some(3), "Self", Some("missing")),
            used(Some(3), "Self", Some("tally")),
            // `extends Model`, `use Totals, Plain;`, `use \Shop\Traits\Logs;`.
            used(Some(6), "Model", None),
            used(Some(6), "Model", Some("^0")),
            used(Some(6), "Plain", None),
            used(Some(6), "Plain", Some("^2")),
            used(Some(6), "Priced", None),
            used(Some(6), "Totals", None),
            used(Some(6), "Totals", Some("^1")),
            used(Some(6), "\\Shop\\Traits\\Logs", None),
            used(Some(6), "\\Shop\\Traits\\Logs", Some("^3")),
            // Not `$this->items`.
            used(Some(7), "Model", Some("make")),
            used(Some(7), "Self", Some("fee")),
            used(Some(7), "Self", Some("make")),
            used(Some(7), "Self", Some("total")),
            used(Some(9), "Model", None),
            // An enum using a trait.
            used(Some(10), "Plain", None),
            used(Some(10), "Plain", Some("^0")),
            used(Some(11), "Self", Some("run")),
            // `use Named { name as label; name as protected; Named::name as title; }`: the
            // trait's class in `Named::name` is read as before.
            used(Some(14), "Model", None),
            used(Some(14), "Model", Some("^0")),
            used(Some(14), "Named", None),
            used(Some(14), "Named", Some("^1")),
            used(Some(14), "Named", Some("name")),
            // The names the trait use gives `Named::name`, which end the lookup along the bases
            // for `$this->label()` and `$this->title()` (audit 34 WO3).
            used(Some(14), "label", Some("=")),
            used(Some(14), "title", Some("=")),
            used(Some(15), "Self", Some("label")),
            used(Some(15), "Self", Some("name")),
            used(Some(15), "Self", Some("other")),
            used(Some(15), "Self", Some("title")),
        ]
    );
}

/// Decision 0069: in a method (and its closures and arrow functions, not an anonymous class
/// inside it), `$this->m()`, `$this?->m()`, `self::m()` and `static::m()` are uses of the
/// receiver's member when its class-like (a trait too) declares a method `m`; `parent::m()` a
/// use of the class's `extends` name with member `m`, alone; `X::m()` and `X::CONST` a use of
/// `X` with the member beside the use of `X`. A property, a member the class-like does not
/// declare unless it has a base or a used trait (decision 0070), `parent::` without `extends`,
/// `$obj->m()` and anything in a class declared inside a method give nothing.
#[test]
fn php_uses_through_this() {
    let got = Extractor::default().extract("src/Cart.php", &fixture("self_uses.php"));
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
            ("count", Some("Cart")),
            ("fee", Some("Cart")),
            ("make", Some("Cart")),
            ("feeOf", Some("Cart")),
            ("size", Some("Cart")),
            ("Counts", None),
            ("tally", Some("Counts")),
            ("step", Some("Counts")),
            ("Order", None),
            ("total", Some("Order")),
            ("count", Some("Order")),
            ("helper", None),
            ("Builder", None),
            ("total", Some("Builder")),
            ("build", Some("Builder")),
        ]
    );
    assert_eq!(
        got.uses.uses,
        [
            // `extends Model`: its base (decision 0070).
            used(Some(0), "Model", None),
            used(Some(0), "Model", Some("^0")),
            // `$this->count()`, `self::fee()`, `static::fee()`, and `$this->missing()`, which
            // `Cart` may inherit from its base (decision 0070); not `$this->items`.
            used(Some(1), "Self", Some("count")),
            used(Some(1), "Self", Some("fee")),
            used(Some(1), "Self", Some("missing")),
            // In a closure and an arrow function; a method calling itself (no edge).
            used(Some(2), "Self", Some("count")),
            used(Some(2), "Self", Some("feeOf")),
            used(Some(3), "Cart", None),
            used(Some(3), "Cart", Some("LIMIT")),
            used(Some(3), "Cart", Some("make")),
            used(Some(3), "Fees", None),
            used(Some(3), "Fees", Some("rate")),
            // `parent::` through `extends Model`, whatever the member; `$this?->size()`; not
            // the anonymous class's `$this->total()`.
            used(Some(5), "Model", Some("absent")),
            used(Some(5), "Model", Some("feeOf")),
            used(Some(5), "Self", Some("size")),
            used(Some(6), "Self", Some("size")),
            // A trait's own method; not `count`, which it does not declare and, without a base
            // or a used trait of its own, cannot inherit.
            used(Some(8), "Self", Some("step")),
            // `use Counts;`: a base of `Order`.
            used(Some(10), "Counts", None),
            used(Some(10), "Counts", Some("^0")),
            // The trait's `tally` (decision 0070); not `parent::` without `extends`.
            used(Some(11), "Self", Some("count")),
            used(Some(11), "Self", Some("tally")),
            used(Some(12), "Cart", None),
            used(Some(12), "Cart", Some("make")),
            // Nothing from `Builder.build`: `$this` in the class `Helper` it declares is a
            // `Helper` (audit 33).
        ]
    );
}

/// A Composer package whose class-likes inherit (decision 0070): `Cart extends Base\Model`
/// (which extends `Root`) and uses `Counts`, which declares a `fee` as `Model` does; `Order`,
/// of no base, has a `fee` of its own; `Both` uses `Counts` and `Steps` (which uses `Logs`),
/// two traits with a `tally`; `Twice` uses `Counts` and `Tallies`, which uses `Counts` too;
/// `Ping` and `Pong` extend each other; `Far` extends a class outside the repo.
fn inherited_app() -> Vec<(&'static str, &'static str)> {
    vec![
        (
            "composer.json",
            r#"{"autoload": {"psr-4": {"Shop\\": "src/"}}}"#,
        ),
        (
            "src/Base/Model.php",
            "<?php
namespace Shop\\Base;

class Model extends Root
{
    public function fee()
    {
        return 1;
    }

    public function total()
    {
        return 2;
    }

    public static function make()
    {
        return 3;
    }

    public function label()
    {
        return 4;
    }
}
",
        ),
        (
            "src/Base/Root.php",
            "<?php
namespace Shop\\Base;

class Root
{
    public function deep()
    {
        return 0;
    }
}
",
        ),
        (
            "src/Cart.php",
            "<?php
namespace Shop;

use Shop\\Base\\Model;
use Shop\\Traits\\Counts;

class Cart extends Model
{
    use Counts;

    public function total()
    {
        return $this->fee() + parent::total() + parent::deep() + static::make();
    }

    public function count()
    {
        return $this->total();
    }
}
",
        ),
        (
            "src/Alias/Base.php",
            "<?php
namespace Shop\\Alias;

class Base
{
    public function label()
    {
        return 1;
    }

    public function title()
    {
        return 2;
    }

    public function caps()
    {
        return 3;
    }
}
",
        ),
        (
            "src/Alias/Named.php",
            "<?php
namespace Shop\\Alias;

trait Named
{
    public function name()
    {
        return 'n';
    }
}
",
        ),
        (
            "src/Alias/Wrapper.php",
            "<?php
namespace Shop\\Alias;

trait Wrapper
{
    use Named {
        name as title;
    }
}
",
        ),
        (
            "src/Alias/Cart.php",
            "<?php
namespace Shop\\Alias;

class Cart extends Base
{
    use Named {
        name as label;
        name as Caps;
    }
    use Wrapper;

    public function go()
    {
        return $this->label() + $this->title() + $this->caps();
    }
}
",
        ),
        (
            "src/Alias/Shop.php",
            "<?php
namespace Shop\\Alias;

function sell()
{
    return Cart::label();
}
",
        ),
        (
            "src/Labelled.php",
            "<?php
namespace Shop;

use Shop\\Base\\Model;
use Shop\\Traits\\Named;

class Labelled extends Model
{
    use Named {
        name as label;
    }

    public function go()
    {
        return $this->label() + $this->name();
    }
}
",
        ),
        (
            "src/Traits/Named.php",
            "<?php
namespace Shop\\Traits;

trait Named
{
    public function name()
    {
        return 'n';
    }
}
",
        ),
        (
            "src/Order.php",
            "<?php
namespace Shop;

class Order
{
    public function fee()
    {
        return 9;
    }

    public function run()
    {
        return $this->fee();
    }
}
",
        ),
        (
            "src/Mixed.php",
            "<?php
namespace Shop;

use Shop\\Traits\\Counts;
use Shop\\Traits\\Steps;
use Shop\\Traits\\Tallies;

class Both
{
    use Counts, Steps;

    public function go()
    {
        return $this->tally() + $this->log();
    }
}

class Twice
{
    use Counts, Tallies;

    public function go()
    {
        return $this->tally();
    }
}

class Ping extends Pong
{
    public function go()
    {
        return $this->loop();
    }
}

class Pong extends Ping
{
    public function back()
    {
        return $this->loop();
    }
}

class Far extends \\Vendor\\Remote
{
    public function go()
    {
        return $this->fee();
    }
}
",
        ),
        (
            "src/Traits/Counts.php",
            "<?php
namespace Shop\\Traits;

trait Counts
{
    public function tally()
    {
        return 1;
    }

    public function fee()
    {
        return 5;
    }
}
",
        ),
        (
            "src/Traits/Logs.php",
            "<?php
namespace Shop\\Traits;

trait Logs
{
    public function log()
    {
        return 1;
    }

    public function tally()
    {
        return 2;
    }
}
",
        ),
        (
            "src/Traits/Steps.php",
            "<?php
namespace Shop\\Traits;

trait Steps
{
    use Logs;
}
",
        ),
        (
            "src/Traits/Tallies.php",
            "<?php
namespace Shop\\Traits;

trait Tallies
{
    use Counts;
}
",
        ),
    ]
}

/// Decision 0070: a method a class-like does not declare reaches, through `$this`, `self`,
/// `static` and `parent`, the nearest declaring one: its traits first (a trait's own traits
/// too), then its base class and on up. The class's own method wins; a used trait's wins over
/// the base's; of two unrelated classes with a `fee`, only the receiver's chain is followed;
/// `parent::deep()` reaches the base's base; two traits that both have the member give
/// nothing, one trait reached twice gives its own; a cycle of bases ends with nothing; a base
/// outside the repo gives nothing.
#[test]
fn inherited_methods_reach_the_nearest_class_like() {
    let (_dir, repo, home) = setup("inherited", &inherited_app());
    let mut store = open(&home);
    let (_c, _r, _graph, sg) = refresh(&mut store, &home, &repo);
    let (cart, mixed) = ("src/Cart.php", "src/Mixed.php");
    assert_eq!(
        method_uses(&sg, cart, "Cart", "total"),
        [
            "src/Base/Model.php#Model.total",
            "src/Base/Model.php#Model.make",
            "src/Base/Root.php#Root.deep",
            "src/Traits/Counts.php#Counts.fee"
        ]
    );
    assert_eq!(
        method_uses(&sg, cart, "Cart", "count"),
        ["src/Cart.php#Cart.total"]
    );
    assert_eq!(
        method_uses(&sg, "src/Order.php", "Order", "run"),
        ["src/Order.php#Order.fee"]
    );
    assert!(method_users(&sg, "src/Base/Model.php", "Model", "fee").is_empty());
    assert_eq!(
        method_uses(&sg, mixed, "Both", "go"),
        ["src/Traits/Logs.php#Logs.log"]
    );
    assert_eq!(
        method_uses(&sg, mixed, "Twice", "go"),
        ["src/Traits/Counts.php#Counts.tally"]
    );
    assert!(method_uses(&sg, mixed, "Ping", "go").is_empty());
    assert!(method_uses(&sg, mixed, "Pong", "back").is_empty());
    assert!(method_uses(&sg, mixed, "Far", "go").is_empty());
    // `use Named { name as label; }`: `$this->label()` is `Named::name`, not the base's
    // `label` (audit 34 WO2); `$this->name()` reaches the trait's.
    assert!(method_users(&sg, "src/Base/Model.php", "Model", "label").is_empty());
    assert_eq!(
        method_uses(&sg, "src/Labelled.php", "Labelled", "go"),
        ["src/Traits/Named.php#Named.name"]
    );
    // Audit 34 WO3: an alias in the class (`name as label`), in another case (`name as Caps`
    // for `caps`) and in a used trait (`Wrapper`'s `name as title`) ends the lookup, through
    // `$this` and through the class's name (`Cart::label()` in another file).
    let base = "src/Alias/Base.php";
    for name in ["label", "title", "caps"] {
        assert!(method_users(&sg, base, "Base", name).is_empty(), "{name}");
    }
    assert!(method_uses(&sg, "src/Alias/Cart.php", "Cart", "go").is_empty());
    let i = sg.file_of("src/Alias/Shop.php").unwrap();
    let k = sg.files()[i]
        .symbols()
        .position(|s| s.name == "sell")
        .unwrap();
    let sell: Vec<String> = sg
        .uses(sg.symbol_node(i, k))
        .iter()
        .map(|&u| label(&sg, u))
        .collect();
    assert_eq!(sell, ["src/Alias/Cart.php#Cart"]);
}

/// Decision 0070: `impact` of a trait's method lists the methods of the classes using it that
/// call it through `$this`; `impact --changed` names them as the changed method's users.
#[test]
fn impact_of_a_php_trait_method_lists_its_callers_in_the_classes_using_it() {
    let (_dir, repo, home) = setup("inherited_impact", &inherited_app());
    let ops = Ops::open(&home).unwrap();
    let path = "src/Traits/Counts.php";
    let h = &git(&repo, &["hash-object", path])[..7];
    assert_eq!(
        impact_of(&ops, &repo, "Counts.fee"),
        format!(
            "approximate: users of its class that mention fee, and its uses through $this, self, static, parent and the class's name, its subclasses' and its trait's users' included; {PHP_SEEN}
src/Traits/Counts.php:11-14  public function Counts.fee()  [{h}]
1 use in 1 file:
  src/Cart.php:11-14  Cart.total
no test uses it"
        )
    );
    let text = std::fs::read_to_string(repo.join(path)).unwrap();
    write(&repo, path, &text.replace("return 5;", "return 6;"));
    let h = &git(&repo, &["hash-object", path])[..7];
    assert_eq!(
        impact_of(&ops, &repo, "--changed"),
        format!(
            "1 file changed against HEAD: 1 symbol changed, 0 added, 0 removed
src/Traits/Counts.php:11-14  public function Counts.fee()  [{h}]
changed, 1 use in 1 file:
  src/Cart.php:11-14  Cart.total
no test covers the change"
        )
    );
}

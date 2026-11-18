//! PHP imports and uses (decision 0041): extraction of every `use`, name and include form;
//! resolution through Composer's PSR-4 and PSR-0 maps, the names the files declare and literal
//! include paths; the symbol graph; `impact` for a file, a class, a method and the uncommitted
//! change; the `graph.*` methods; and a repo of PHP and TypeScript together. Everything runs on
//! throwaway git repos with synthetic PHP.

mod common;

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
            "function App\\Billing\\define|define",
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
            "function App\\Billing\\strlen|strlen",
            "App\\Billing\\Refund",
            "App\\Errors\\BillingError",
            "App\\Billing\\Status",
            "App\\Billing\\Gateway\\Timeout",
            "RuntimeException",
            "App\\Billing\\Line",
            "function App\\Support\\round",
            "App\\Billing\\Formatter",
            "const App\\Billing\\PHP_EOL|PHP_EOL",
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
            bind("define", "define", "function App\\Billing\\define|define"),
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
            bind("strlen", "strlen", "function App\\Billing\\strlen|strlen"),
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
            bind("PHP_EOL", "PHP_EOL", "const App\\Billing\\PHP_EOL|PHP_EOL"),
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
            used(None, "define", None),
            // A class's attributes, `extends`, `implements`, traits, constants and property
            // types are the class's.
            used(Some(0), "Contracts\\Payable", None),
            used(Some(0), "Document", None),
            used(Some(0), "Kind", Some("INVOICE")),
            used(Some(0), "Logger", None),
            used(Some(0), "Service", None),
            used(Some(0), "Traits\\HasLines", None),
            used(Some(0), "\\JsonSerializable", None),
            // Promoted and variadic parameters' types; a static call keeps its member.
            used(Some(1), "Factory", Some("logger")),
            used(Some(1), "OrderLine", None),
            used(Some(1), "User", None),
            // Calls, constants, `instanceof`, `new`, `catch`, an arrow function's types, `X::Y`;
            // `$this->m()`, `self::`, `static::` and `parent::` are not uses.
            used(Some(2), "CURRENCY", None),
            used(Some(2), "Clock", None),
            used(Some(2), "Gateway\\Timeout", None),
            used(Some(2), "LIMIT", None),
            used(Some(2), "Line", None),
            used(Some(2), "Money", None),
            used(Some(2), "Money", Some("ZERO")),
            used(Some(2), "Order", None),
            used(Some(2), "Refund", None),
            used(Some(2), "Route", None),
            used(Some(2), "Status", Some("FAILED")),
            used(Some(2), "ZONE", None),
            used(Some(2), "\\App\\Errors\\BillingError", None),
            used(Some(2), "\\App\\Support\\round", None),
            used(Some(2), "\\RuntimeException", None),
            used(Some(2), "money", None),
            used(Some(2), "namespace\\Money", None),
            used(Some(2), "stamp", None),
            used(Some(2), "strlen", None),
            // A named argument's name and `$u::class` are not uses.
            used(Some(3), "Formatter", Some("format")),
            used(Some(3), "PHP_EOL", None),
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
            "function function_exists",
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
            used(None, "function_exists", None),
            used(None, "greet", None),
            used(Some(0), "Person", None),
            used(Some(0), "VERSION", None),
            used(Some(0), "label", None),
            used(Some(1), "Cart", None),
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

const PHP_SEEN: &str = "from resolved use statements, namespaces, Composer autoload maps and includes; not seen: method calls on objects ($this->m(), $obj->m()), names in strings and docblocks, dynamic includes, vendor packages";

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
            "approximate: users of its class that mention total; {PHP_SEEN}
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
    const TS_SEEN: &str = "from resolved imports and re-exports; not seen: uses through an instance or object, aliases not in a tsconfig or jsconfig, external packages";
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
/// per method (30 distinct per file). Run with `cargo test --release --test php_imports
/// php_realistic_graph_build_timing -- --ignored --nocapture`.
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
        text.push_str(&format!("use App\\Support\\Collection;\n\nclass C{i}\n{{\n"));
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

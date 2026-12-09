use crate::common;

use beacon::git::{self, Hash};
use beacon::index::uses::{Binding, Export, Use};
use beacon::index::{self, Extractor, IndexStats};
use beacon::store::{self, Store};
use common::git;
use rusqlite::Connection;
use std::path::{Path, PathBuf};

type Row = (
    &'static str,
    String,
    Option<String>,
    String,
    usize,
    usize,
    bool,
    Option<String>,
);

fn symbols(path: &str, src: &[u8]) -> Vec<Row> {
    Extractor::default()
        .extract(path, src)
        .symbols
        .into_iter()
        .map(|s| {
            (
                s.kind,
                s.name,
                s.parent,
                s.signature,
                s.start_line,
                s.end_line,
                s.exported,
                s.doc,
            )
        })
        .collect()
}

fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures")
            .join(name),
    )
    .unwrap()
}

fn row(
    kind: &'static str,
    name: &str,
    parent: Option<&str>,
    signature: &str,
    lines: (usize, usize),
    exported: bool,
    doc: Option<&str>,
) -> Row {
    (
        kind,
        name.to_string(),
        parent.map(str::to_string),
        signature.to_string(),
        lines.0,
        lines.1,
        exported,
        doc.map(str::to_string),
    )
}

#[test]
fn typescript_symbols() {
    let long = "export function veryLongFunctionNameThatGoesOnAndOn(firstParameterWithLongName: \
                string, secondParameterWithLongName: number, thirdParameterWithLongName: boolean, \
                fourthParameterWithLongName: Record<st";
    assert_eq!(long.chars().count(), 200);
    let r = Some("Repository");
    let want = vec![
        row(
            "function",
            "loadSettings",
            None,
            "export async function loadSettings(path: string): Promise<Config>",
            (8, 10),
            true,
            Some("Loads the settings file."),
        ),
        row(
            "function",
            "counter",
            None,
            "function* counter(start = 0)",
            (13, 15),
            false,
            Some("Counts upward forever."),
        ),
        row(
            "function",
            "plain",
            None,
            "function plain(a: number, b: number)",
            (17, 19),
            false,
            None,
        ),
        row(
            "function",
            "double",
            None,
            "export const double = (n: number): number => n * 2;",
            (21, 21),
            true,
            None,
        ),
        row(
            "function",
            "legacy",
            None,
            "const legacy = function (x: string) {",
            (23, 25),
            false,
            None,
        ),
        row(
            "function",
            "fetchAll",
            None,
            "export const fetchAll = async (urls: string[]) => {",
            (27, 29),
            true,
            None,
        ),
        row(
            "const",
            "MAX_RETRIES",
            None,
            "export const MAX_RETRIES = 3;",
            (32, 32),
            true,
            Some("Maximum retry count."),
        ),
        row(
            "const",
            "mutableCounter",
            None,
            "let mutableCounter = 0, second = \"two\";",
            (33, 33),
            false,
            None,
        ),
        row(
            "const",
            "second",
            None,
            "let mutableCounter = 0, second = \"two\";",
            (33, 33),
            false,
            None,
        ),
        row(
            "const",
            "oldStyle",
            None,
            "var oldStyle = true;",
            (34, 34),
            false,
            None,
        ),
        row(
            "class",
            "Repository",
            None,
            "export class Repository<T> extends Base implements Store",
            (37, 60),
            true,
            None,
        ),
        row(
            "method",
            "constructor",
            r,
            "constructor(private readonly name: string)",
            (40, 42),
            true,
            None,
        ),
        row(
            "method",
            "size",
            r,
            "get size(): number",
            (45, 47),
            true,
            Some("Returns the size."),
        ),
        row(
            "method",
            "label",
            r,
            "set label(value: string)",
            (49, 51),
            true,
            None,
        ),
        row(
            "method",
            "add",
            r,
            "async add(item: T): Promise<void>",
            (53, 55),
            true,
            None,
        ),
        row(
            "method",
            "create",
            r,
            "static create<T>(): Repository<T>",
            (57, 59),
            true,
            None,
        ),
        row(
            "interface",
            "Settings",
            None,
            "export interface Settings",
            (62, 65),
            true,
            None,
        ),
        row(
            "type",
            "Handler",
            None,
            "type Handler = (event: string, payload: unknown) => void;",
            (67, 67),
            false,
            None,
        ),
        row(
            "enum",
            "Color",
            None,
            "export enum Color",
            (69, 72),
            true,
            None,
        ),
        row(
            "function",
            "veryLongFunctionNameThatGoesOnAndOn",
            None,
            long,
            (74, 76),
            true,
            None,
        ),
        row(
            "function",
            "default",
            None,
            "export default function ()",
            (78, 80),
            true,
            None,
        ),
    ];
    assert_eq!(symbols("src/sample.ts", &fixture("sample.ts")), want);
}

#[test]
fn tsx_symbols() {
    let s = Some("Store");
    let want = vec![
        row(
            "type",
            "Props",
            None,
            "type Props = { title: string; count?: number };",
            (3, 3),
            false,
            None,
        ),
        row(
            "function",
            "Header",
            None,
            "export const Header = ({ title, count = 0 }: Props) => {",
            (6, 9),
            true,
            Some("Shows a title and a counter."),
        ),
        row(
            "class",
            "Store",
            None,
            "export class Store",
            (11, 32),
            true,
            None,
        ),
        row(
            "method",
            "constructor",
            s,
            "constructor(initial: string[])",
            (14, 16),
            true,
            None,
        ),
        row("method", "count", s, "get count()", (18, 20), true, None),
        row(
            "method",
            "first",
            s,
            "set first(value: string)",
            (22, 24),
            true,
            None,
        ),
        row(
            "method",
            "add",
            s,
            "add(item: string)",
            (29, 31),
            true,
            Some("Appends one item."),
        ),
        row(
            "class",
            "default",
            None,
            "export default class",
            (34, 38),
            true,
            None,
        ),
        row(
            "method",
            "render",
            Some("default"),
            "render()",
            (35, 37),
            true,
            None,
        ),
    ];
    assert_eq!(symbols("web/Header.tsx", &fixture("sample.tsx")), want);
}

#[test]
fn postgres_symbols() {
    let want = vec![
        row(
            "table",
            "public.users",
            None,
            "CREATE TABLE IF NOT EXISTS public.users (",
            (2, 6),
            true,
            None,
        ),
        row(
            "table",
            "Order Items",
            None,
            "CREATE TABLE \"Order Items\" (id int, user_id bigint REFERENCES public.users (id))",
            (8, 8),
            true,
            None,
        ),
        row(
            "function",
            "app.touch_updated",
            None,
            "CREATE OR REPLACE FUNCTION app.touch_updated() RETURNS trigger",
            (10, 19),
            true,
            None,
        ),
        row(
            "function",
            "add_numbers",
            None,
            "CREATE FUNCTION add_numbers(a int, b int) RETURNS int AS $$ SELECT a + b $$ LANGUAGE sql",
            (21, 21),
            true,
            None,
        ),
        row(
            "function",
            "app.archive",
            None,
            "CREATE OR REPLACE PROCEDURE app.archive(days int)",
            (23, 28),
            true,
            None,
        ),
        row(
            "view",
            "active_users",
            None,
            "CREATE VIEW active_users AS SELECT * FROM public.users",
            (30, 30),
            true,
            None,
        ),
        row(
            "view",
            "app.user_stats",
            None,
            "CREATE MATERIALIZED VIEW IF NOT EXISTS app.user_stats AS",
            (32, 33),
            true,
            None,
        ),
        row(
            "index",
            "users_name_idx",
            None,
            "CREATE UNIQUE INDEX IF NOT EXISTS users_name_idx ON public.users (lower(\"Display Name\"))",
            (35, 35),
            true,
            None,
        ),
        row(
            "index",
            "order_items_user_idx",
            None,
            "CREATE INDEX order_items_user_idx ON \"Order Items\" (user_id)",
            (37, 37),
            true,
            None,
        ),
        row(
            "type",
            "mood",
            None,
            "CREATE TYPE mood AS ENUM ('sad', 'ok', 'happy')",
            (39, 39),
            true,
            None,
        ),
        row(
            "type",
            "app.pair",
            None,
            "CREATE TYPE app.pair AS (a int, b text)",
            (41, 41),
            true,
            None,
        ),
    ];
    assert_eq!(symbols("db/schema.sql", &fixture("sample.sql")), want);
}

#[test]
fn python_symbols() {
    let r = Some("Repository");
    let want = vec![
        row(
            "function",
            "load_settings",
            None,
            "def load_settings(path: str) -> dict",
            (7, 9),
            true,
            Some("Loads the settings file."),
        ),
        // The nested `helper` is not a symbol.
        row(
            "function",
            "fetch_all",
            None,
            "async def fetch_all(urls: list[str], retries: int = 3) -> list[bytes]",
            (12, 23),
            true,
            Some("Fetches every url."),
        ),
        row(
            "function",
            "_private_helper",
            None,
            "def _private_helper()",
            (26, 27),
            false,
            None,
        ),
        row(
            "class",
            "Repository",
            None,
            "class Repository(Base, metaclass=Meta)",
            (30, 52),
            true,
            Some("Keeps items in memory."),
        ),
        row(
            "method",
            "__init__",
            r,
            "def __init__(self, name)",
            (33, 34),
            true,
            None,
        ),
        row(
            "method",
            "add",
            r,
            "def add(self, item)",
            (36, 38),
            true,
            Some("Appends one item."),
        ),
        row(
            "method",
            "_check",
            r,
            "def _check(self)",
            (40, 41),
            false,
            None,
        ),
        row(
            "method",
            "__len__",
            r,
            "def __len__(self)",
            (43, 44),
            false,
            None,
        ),
        row("class", "Entry", r, "class Entry", (46, 48), true, None),
        row(
            "method",
            "key",
            Some("Entry"),
            "def key(self)",
            (47, 48),
            true,
            None,
        ),
        // A decorated definition's lines start at its first decorator.
        row(
            "method",
            "size",
            r,
            "def size(self) -> int",
            (50, 52),
            true,
            None,
        ),
        row(
            "function",
            "cached",
            None,
            "def cached(n)",
            (55, 57),
            true,
            None,
        ),
        row("class", "Point", None, "class Point", (60, 62), true, None),
        row(
            "class",
            "_Hidden",
            None,
            "class _Hidden",
            (65, 67),
            false,
            None,
        ),
        row(
            "method",
            "visible",
            Some("_Hidden"),
            "def visible(self)",
            (66, 67),
            false,
            None,
        ),
        row(
            "function",
            "typed_only",
            None,
            "def typed_only() -> None",
            (71, 71),
            true,
            None,
        ),
        row(
            "function",
            "fast",
            None,
            "def fast()",
            (76, 77),
            true,
            Some("Falls back to pure Python."),
        ),
    ];
    assert_eq!(symbols("tools/sample.py", &fixture("sample.py")), want);
}

#[test]
fn python_stub_symbols() {
    let long = format!("def {}(a: int) -> int", "n".repeat(300));
    let src = format!(
        "from typing import overload\n\nclass Client:\n    @overload\n    def get(self, key: int) -> int: ...\n    async def close(self) -> None: ...\n\nVERSION: str\n{long}: ...\n"
    );
    let cut: String = long.chars().take(200).collect();
    let c = Some("Client");
    let want = vec![
        row("class", "Client", None, "class Client", (3, 6), true, None),
        row(
            "method",
            "get",
            c,
            "def get(self, key: int) -> int",
            (4, 5),
            true,
            None,
        ),
        row(
            "method",
            "close",
            c,
            "async def close(self) -> None",
            (6, 6),
            true,
            None,
        ),
        row("function", &"n".repeat(300), None, &cut, (9, 9), true, None),
    ];
    assert_eq!(symbols("stubs/client.PYI", src.as_bytes()), want);
}

#[test]
fn php_symbols() {
    let invoice = Some("Invoice");
    // The namespace is neither a symbol nor a parent; the closure in `format_amount`, the
    // anonymous class in `legacy`, constants, properties and enum cases are not symbols.
    let want = vec![
        row(
            "function",
            "format_amount",
            None,
            "function format_amount(int $cents): string",
            (14, 20),
            true,
            Some("Formats an amount for display."),
        ),
        // Inside a top-level `if`.
        row(
            "function",
            "legacy_total",
            None,
            "function legacy_total(array $items): int",
            (23, 26),
            true,
            None,
        ),
        row(
            "interface",
            "Payable",
            None,
            "interface Payable",
            (29, 33),
            true,
            None,
        ),
        row(
            "method",
            "amountDue",
            Some("Payable"),
            "public function amountDue(): int",
            (32, 32),
            true,
            Some("The amount due, in cents."),
        ),
        row("trait", "Logs", None, "trait Logs", (35, 41), true, None),
        row(
            "method",
            "log",
            Some("Logs"),
            "protected function log(string $line): void",
            (37, 40),
            false,
            None,
        ),
        // Its lines start at its attribute, its signature after it; a `/* */` is no doc.
        row(
            "class",
            "Invoice",
            None,
            "abstract class Invoice implements Payable",
            (44, 87),
            true,
            None,
        ),
        row(
            "method",
            "__construct",
            invoice,
            "public function __construct(private string $number)",
            (52, 54),
            true,
            None,
        ),
        row(
            "method",
            "addLine",
            invoice,
            "public function addLine(int $cents): void",
            (59, 62),
            true,
            Some("Adds one line to the invoice."),
        ),
        row(
            "method",
            "check",
            invoice,
            "protected function check(): bool",
            (64, 67),
            false,
            None,
        ),
        row(
            "method",
            "reset",
            invoice,
            "private function reset(): void",
            (69, 72),
            false,
            None,
        ),
        row(
            "method",
            "draft",
            invoice,
            "public static function draft(): static",
            (74, 77),
            true,
            None,
        ),
        // No modifier: public.
        row(
            "method",
            "legacy",
            invoice,
            "function legacy()",
            (79, 84),
            true,
            None,
        ),
        row(
            "method",
            "amountDue",
            invoice,
            "abstract public function amountDue(): int",
            (86, 86),
            true,
            None,
        ),
        // After inline HTML.
        row(
            "enum",
            "Status",
            None,
            "enum Status: string",
            (92, 101),
            true,
            None,
        ),
        row(
            "method",
            "label",
            Some("Status"),
            "public function label(): string",
            (97, 100),
            true,
            None,
        ),
        // A syntax error: the parser closes the parameters at the `{`, and what follows stands.
        row(
            "function",
            "broken",
            None,
            "function broken($a",
            (103, 105),
            true,
            None,
        ),
        row(
            "class",
            "Receipt",
            None,
            "final class Receipt",
            (107, 113),
            true,
            None,
        ),
        row(
            "method",
            "print",
            Some("Receipt"),
            "public function print(): string",
            (109, 112),
            true,
            None,
        ),
    ];
    assert_eq!(
        symbols("src/Billing/sample.php", &fixture("sample.php")),
        want
    );
}

#[test]
fn php_template_symbols() {
    // A template: HTML first, PHP blocks inside it.
    let src = "<!DOCTYPE html>\n<html>\n<?php function title(): string { return 'Shop'; } ?>\n<head><title><?= title() ?></title></head>\n<?php\nclass View\n{\n    public function render(): void {}\n}\n?>\n</html>\n";
    let want = vec![
        row(
            "function",
            "title",
            None,
            "function title(): string",
            (3, 3),
            true,
            None,
        ),
        row("class", "View", None, "class View", (6, 9), true, None),
        row(
            "method",
            "render",
            Some("View"),
            "public function render(): void",
            (8, 8),
            true,
            None,
        ),
    ];
    assert_eq!(symbols("templates/page.PHP", src.as_bytes()), want);

    // Braced namespaces: walked, and still not a parent.
    let src =
        "<?php\nnamespace App\\One {\n    function one() {}\n}\nnamespace {\n    class Two {}\n}\n";
    let want = vec![
        row(
            "function",
            "one",
            None,
            "function one()",
            (3, 3),
            true,
            None,
        ),
        row("class", "Two", None, "class Two", (6, 6), true, None),
    ];
    assert_eq!(symbols("src/ns.php", src.as_bytes()), want);
}

/// Fourth audit L2: a comment between the attributes and the declaration is not part of the
/// signature, and a `/** */` block there is the doc, as one above the attributes is.
#[test]
fn php_comments_between_attributes_and_the_declaration() {
    let src = "<?php
#[Attribute]
/**
 * Doc between attribute and class.
 */
final class Invoice
{
    #[Route('/x')]
    /**
     * Doc after attribute.
     */
    public function action() {}

    /** Doc above attribute. */
    #[Route('/y')]
    public function other() {}
}

#[A]
// plain comment
function fb() {}
";
    let want = vec![
        row(
            "class",
            "Invoice",
            None,
            "final class Invoice",
            (2, 17),
            true,
            Some("Doc between attribute and class."),
        ),
        row(
            "method",
            "action",
            Some("Invoice"),
            "public function action()",
            (8, 12),
            true,
            Some("Doc after attribute."),
        ),
        row(
            "method",
            "other",
            Some("Invoice"),
            "public function other()",
            (15, 16),
            true,
            Some("Doc above attribute."),
        ),
        row(
            "function",
            "fb",
            None,
            "function fb()",
            (19, 21),
            true,
            None,
        ),
    ];
    assert_eq!(symbols("src/Invoice.php", src.as_bytes()), want);
}

#[test]
fn rust_symbols() {
    let (jar, st, tests) = (Some("Jar"), Some("Storable"), Some("tests"));
    let want = vec![
        row("module", "shelf", None, "mod shelf", (5, 5), false, None),
        row(
            "const",
            "SHELF_SIZE",
            None,
            "pub const SHELF_SIZE: usize = 12",
            (8, 8),
            true,
            Some("How many jars fit on one shelf."),
        ),
        row(
            "static",
            "LABEL_PREFIX",
            None,
            "pub(crate) static LABEL_PREFIX: &str = \"jar-\"",
            (10, 10),
            false,
            None,
        ),
        // The doc above the attributes; the lines start at the first attribute.
        row(
            "struct",
            "Jar",
            None,
            "pub struct Jar<T> where T: Clone,",
            (15, 23),
            true,
            Some("A jar with a lid."),
        ),
        row(
            "struct",
            "Weight",
            None,
            "pub struct Weight(pub u32)",
            (25, 25),
            true,
            None,
        ),
        row(
            "enum",
            "Seal",
            None,
            "pub enum Seal",
            (28, 31),
            true,
            Some("The state of a jar's seal."),
        ),
        row("struct", "Bits", None, "union Bits", (33, 36), false, None),
        row(
            "trait",
            "Storable",
            None,
            "pub trait Storable",
            (39, 51),
            true,
            Some("Something that can be stored."),
        ),
        row(
            "type",
            "Label",
            st,
            "type Label",
            (41, 41),
            true,
            Some("The kind of label it takes."),
        ),
        row(
            "const",
            "SHELF",
            st,
            "const SHELF: usize",
            (43, 43),
            true,
            None,
        ),
        row(
            "method",
            "store",
            st,
            "fn store(&self) -> bool",
            (46, 46),
            true,
            Some("Stores it."),
        ),
        row(
            "method",
            "describe",
            st,
            "fn describe(&self) -> String",
            (48, 50),
            true,
            None,
        ),
        row(
            "type",
            "Pantry",
            None,
            "pub(crate) type Pantry = Vec<Jar<String>>",
            (53, 53),
            false,
            None,
        ),
        // `impl<T> crate::pantry::Jar<T>`; `helper` and the closure in its body are not symbols.
        row(
            "method",
            "new",
            jar,
            "pub fn new() -> Self",
            (60, 69),
            true,
            Some("Makes an empty jar."),
        ),
        row(
            "const",
            "EMPTY",
            jar,
            "pub(crate) const EMPTY: usize = 0",
            (71, 71),
            false,
            None,
        ),
        row(
            "method",
            "fill",
            jar,
            "async fn fill(&mut self, item: T)",
            (73, 77),
            false,
            None,
        ),
        // A trait's method implemented for a type is exported.
        row(
            "method",
            "fmt",
            Some("Weight"),
            "fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result",
            (81, 83),
            true,
            None,
        ),
        row(
            "macro",
            "jar",
            None,
            "macro_rules! jar",
            (86, 91),
            true,
            None,
        ),
        row(
            "function",
            "raw_count",
            None,
            "pub unsafe extern \"C\" fn raw_count( ptr: *const u8, len: usize, ) -> usize",
            (93, 98),
            true,
            None,
        ),
        row(
            "module",
            "tests",
            None,
            "mod tests",
            (100, 112),
            false,
            None,
        ),
        row(
            "function",
            "a_new_jar_has_a_lid",
            tests,
            "fn a_new_jar_has_a_lid()",
            (104, 107),
            false,
            None,
        ),
        row(
            "module",
            "deeper",
            tests,
            "mod deeper",
            (109, 111),
            false,
            None,
        ),
        row(
            "function",
            "probe",
            Some("deeper"),
            "pub fn probe()",
            (110, 110),
            true,
            None,
        ),
    ];
    assert_eq!(symbols("src/pantry.rs", &fixture("sample.rs")), want);
}

#[test]
fn rust_docs_are_outer_doc_comments_only() {
    let src = "//! The file's doc.
fn inner() {}

// A plain comment.
fn plain() {}

/// Spaced.

fn spaced() {}

#[inline]
/// After the attribute.
fn after() {}
";
    let docs: Vec<(String, Option<String>)> = symbols("a.rs", src.as_bytes())
        .into_iter()
        .map(|r| (r.1, r.7))
        .collect();
    assert_eq!(
        docs,
        [
            ("inner".to_string(), None),
            ("plain".to_string(), None),
            ("spaced".to_string(), None),
            (
                "after".to_string(),
                Some("After the attribute.".to_string())
            ),
        ]
    );
}

/// Fourth audit L7: an item's lines start at its first attribute, whatever the order of its
/// attributes and doc comments; a doc comment above the first attribute is left out, one between
/// the attributes and the item is inside the range (the range is one run of lines).
#[test]
fn rust_lines_start_at_the_first_attribute_whatever_the_doc_s_place() {
    let src = "/// Doc first.
#[derive(Debug)]
struct Before;

#[derive(Debug)]
/// Doc after.
struct After;

/// Doc only.
struct Plain;
";
    let rows = symbols("a.rs", src.as_bytes());
    let lines: Vec<(&str, usize, usize, Option<&str>)> = rows
        .iter()
        .map(|r| (r.1.as_str(), r.4, r.5, r.7.as_deref()))
        .collect();
    assert_eq!(
        lines,
        [
            ("Before", 2, 3, Some("Doc first.")),
            ("After", 5, 7, Some("Doc after.")),
            ("Plain", 10, 10, Some("Doc only.")),
        ]
    );
}

/// Fourth audit L5: `#[macro_export]` with arguments exports the macro too.
#[test]
fn rust_macro_export_with_arguments_is_exported() {
    let src = "#[macro_export(local_inner_macros)]
macro_rules! with_args { () => {} }

#[doc(hidden)]
#[macro_export]
macro_rules! plain { () => {} }

#[macro_exported]
macro_rules! other { () => {} }

macro_rules! private { () => {} }
";
    let exported: Vec<(String, bool)> = symbols("m.rs", src.as_bytes())
        .into_iter()
        .map(|r| (r.1, r.6))
        .collect();
    assert_eq!(
        exported,
        [
            ("with_args".to_string(), true),
            ("plain".to_string(), true),
            ("other".to_string(), false),
            ("private".to_string(), false),
        ]
    );
}

/// Fourth audit L3: the attributes and doc comments above each item are found without walking
/// back from the root per item, so 4,000 nested modules (10.6 s in a release build before) take
/// milliseconds. The bound is loose: a debug build on a busy machine. Since the depth limit
/// (2026-11-24) the modules nest as deep as `index::MAX_DEPTH` allows (two levels of the tree
/// each); 4,000 of them give nothing.
#[test]
fn deeply_nested_rust_modules_are_extracted_in_linear_time() {
    let nested = |depth: usize| {
        let mut src = String::new();
        for _ in 0..depth {
            src.push_str("/// A level.\n#[cfg(all())]\nmod a {\n");
        }
        for _ in 0..depth {
            src.push_str("}\n");
        }
        src
    };
    let depth = index::MAX_DEPTH / 2 - 10;
    let started = std::time::Instant::now();
    let rows = symbols("deep.rs", nested(depth).as_bytes());
    let took = started.elapsed();
    assert_eq!(rows.len(), depth);
    assert!(rows.iter().all(|r| r.7.as_deref() == Some("A level.")));
    assert_eq!((rows[1].4, rows[1].3.as_str()), (5, "mod a"));
    assert!(took.as_secs() < 2, "{depth} nested modules took {took:?}");
    assert!(symbols("deep.rs", nested(4_000).as_bytes()).is_empty());
}

#[test]
fn shell_symbols() {
    let f = |name: &str, signature: &str, lines, doc| {
        row("function", name, None, signature, lines, true, doc)
    };
    let want = vec![
        f("setup_paths", "setup_paths()", (2, 4), None),
        f(
            "build_archive",
            "build_archive()",
            (8, 10),
            Some("Builds the release archive."),
        ),
        f("publish", "function publish", (12, 14), None),
        f(
            "show_help",
            "function show_help()",
            (18, 24),
            Some("Prints the usage text."),
        ),
        f("check_env", "check_env()", (27, 33), None),
        f("ci_cache", "ci_cache()", (37, 39), Some("Only on CI.")),
        f("outer", "outer()", (42, 47), None),
        f("quick", "quick()", (50, 50), None),
        f("after_blank", "after_blank()", (55, 55), None),
    ];
    assert_eq!(symbols("scripts/release.sh", &fixture("sample.sh")), want);
}

#[test]
fn bash_symbols() {
    let src = b"# Greets.\nfunction greet() {\n  echo hi\n}\n";
    assert_eq!(
        symbols("tools/greet.BASH", src),
        vec![row(
            "function",
            "greet",
            None,
            "function greet()",
            (2, 4),
            true,
            Some("Greets.")
        )]
    );
}

#[test]
fn syntax_error_keeps_symbols_around_it() {
    let src = "export function before() {\n  return 1;\n}\n\nfunction broken( {\n  return 2;\n\nexport const after = 3;\n\nclass Later {\n  run() {}\n}\n";
    let names: Vec<(&str, String)> = symbols("a.ts", src.as_bytes())
        .into_iter()
        .map(|r| (r.0, r.1))
        .collect();
    for want in [
        ("function", "before"),
        ("const", "after"),
        ("class", "Later"),
        ("method", "run"),
    ] {
        assert!(
            names.contains(&(want.0, want.1.to_string())),
            "{want:?} missing from {names:?}"
        );
    }
}

#[test]
fn import_edges_for_each_form() {
    let src = r#"import { a } from "./named";
import './side-effect.css';
export { b } from "../reexport";
export * from "pkg/all";
const lazy = () => import("./lazy");
const fs = require('node:fs');
const notLiteral = require(name);
"#;
    for path in ["m.ts", "m.jsx"] {
        let got = Extractor::default().extract(path, src.as_bytes()).imports;
        assert_eq!(
            got,
            [
                "./named",
                "./side-effect.css",
                "../reexport",
                "pkg/all",
                "./lazy",
                "node:fs"
            ],
            "{path}"
        );
    }
}

/// Found by `index::check` (2026-11-24): a specifier written twice is one import edge, where
/// first written, as decision 0041 asks of every language.
#[test]
fn a_specifier_written_twice_is_one_import_edge() {
    let src = r#"import { a } from "./a";
const cjs = require('./cjs');
const { fromCjs } = require('./cjs');
export { b } from "./a";
const lazy = () => import("./cjs");
"#;
    let got = Extractor::default().extract("m.ts", src.as_bytes()).imports;
    assert_eq!(got, ["./a", "./cjs"]);
}

// --- Uses: import bindings, exports, and what each symbol refers to ---

fn bind(local: &str, imported: &str, spec: &str) -> Binding {
    Binding {
        local: local.into(),
        imported: imported.into(),
        spec: spec.into(),
        owner: None,
    }
}

/// A binding declared inside the symbol at `owner`.
fn bind_in(owner: u32, local: &str, imported: &str, spec: &str) -> Binding {
    Binding {
        owner: Some(owner),
        ..bind(local, imported, spec)
    }
}

fn export(name: &str, target: &str, spec: Option<&str>) -> Export {
    Export {
        name: name.into(),
        target: target.into(),
        spec: spec.map(str::to_string),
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
fn uses_of_every_binding_and_export_form() {
    let got = Extractor::default().extract("uses.ts", &fixture("uses.ts"));
    let names: Vec<(&str, Option<&str>)> = got
        .symbols
        .iter()
        .map(|s| (s.name.as_str(), s.parent.as_deref()))
        .collect();
    assert_eq!(
        names,
        [
            ("lazy", None),
            ("local", None),
            ("helper", None),
            ("shadow", None),
            ("Box", None),
            ("open", Some("Box")),
            ("make", Some("Box")),
        ]
    );
    let u = got.uses;
    // `import fs = require(…)` gives no binding; `const lazy = require(…)` is a namespace one.
    assert_eq!(
        u.bindings,
        [
            bind("def", "default", "./def"),
            bind("a", "a", "./ab"),
            bind("c", "b", "./ab"),
            bind("ns", "*", "./ns"),
            bind("Shape", "Shape", "./types"),
            bind("lazy", "*", "./lazy"),
        ]
    );
    assert_eq!(
        u.exports,
        [
            export("aa", "a", Some("./re")),
            export("*", "*", Some("./star")),
            export("nsx", "*", Some("./nsx")),
            // A local name that is an import binding stands for what it imports.
            export("cc", "b", Some("./ab")),
            export("localOut", "local", None),
            export("default", "Box", None),
        ]
    );
    assert_eq!(
        u.uses,
        [
            // Outside every symbol: the file's own.
            used(None, "a", None),
            used(Some(1), "def", None),
            // Type position, a renamed import, a top-level symbol, namespace members in type
            // and value position.
            used(Some(2), "Shape", None),
            used(Some(2), "c", None),
            used(Some(2), "local", None),
            used(Some(2), "ns", Some("Kind")),
            used(Some(2), "ns", Some("make")),
            // A parameter, a local, a loop variable and a catch parameter hide the imports;
            // a namespace used bare is the binding alone.
            used(Some(3), "ns", None),
            // The class: its heritage and its field, not its methods' uses.
            used(Some(4), "local", None),
            used(Some(4), "ns", Some("Sized")),
            // A method's uses are its own; shorthand properties count, each name once.
            used(Some(5), "Shape", None),
            used(Some(5), "a", None),
            used(Some(5), "helper", None),
            // `new X` of its own class: not itself.
            used(Some(6), "Box", None),
        ]
    );
}

#[test]
fn uses_in_jsx() {
    let u = Extractor::default()
        .extract("uses.tsx", &fixture("uses.tsx"))
        .uses;
    assert_eq!(
        u.bindings,
        [
            bind("React", "default", "react"),
            bind("useState", "useState", "react"),
            bind("ui", "*", "./ui"),
            bind("Card", "default", "./card"),
        ]
    );
    assert_eq!(u.exports, [export("default", "App", None)]);
    assert_eq!(
        u.uses,
        [
            used(Some(0), "Badge", None),
            used(Some(0), "Card", None),
            used(Some(0), "ui", Some("Frame")),
            used(Some(0), "useState", None),
            // A default binding read with a dot is not a namespace: no member.
            used(Some(1), "React", None),
            used(Some(2), "Panel", None),
        ]
    );
}

/// Decision 0051: `this.m`, `super.m` and `C.m` are uses of the class's name with the member,
/// for members the class declares as methods; what `this` is follows the language. Decision
/// 0078: a class whose base the file knows stores it (`^0`) and the calls of members it may
/// inherit, and `super.m` is a use named `super` (`ts_uses_of_inherited_members`).
#[test]
fn uses_through_this_and_super() {
    let got = Extractor::default().extract("this_uses.ts", &fixture("this_uses.ts"));
    let names: Vec<(&str, Option<&str>)> = got
        .symbols
        .iter()
        .map(|s| (s.name.as_str(), s.parent.as_deref()))
        .collect();
    assert_eq!(
        names,
        [
            ("restartReason", None),
            ("Turns", None),
            ("handle", Some("Turns")),
            ("restartReason", Some("Turns")),
            ("describe", Some("Turns")),
            ("optional", Some("Turns")),
            ("quoted", Some("Turns")),
            ("later", Some("Turns")),
            ("#secret", Some("Turns")),
            ("size", Some("Turns")),
            ("size", Some("Turns")),
            ("create", Some("Turns")),
            ("make", Some("Turns")),
            ("Local", None),
            ("shared", Some("Local")),
            ("Child", None),
            ("run", Some("Child")),
            ("FromNamespace", None),
            ("run", Some("FromNamespace")),
            ("default", None),
            ("first", Some("default")),
            ("second", Some("default")),
            ("Shadow", None),
            ("a", Some("Shadow")),
            ("b", Some("Shadow")),
            ("c", Some("Shadow")),
            ("Kinds", None),
            ("s", Some("Kinds")),
            ("inst", Some("Kinds")),
            ("other", Some("Kinds")),
            ("stat", Some("Kinds")),
            ("Decorated", None),
            ("b", Some("Decorated")),
            ("a", Some("Decorated")),
            ("[this.a]", Some("Decorated")),
            ("m", Some("Decorated")),
        ]
    );
    assert_eq!(
        got.uses.uses,
        [
            // The class: its heritage and its base, and `this.m` in a field initializer.
            used(Some(1), "Base", None),
            used(Some(1), "Base", Some("^0")),
            used(Some(1), "Turns", Some("describe")),
            // `this.m` called, read, optional, through `['m']`, private, and in an arrow
            // function; a call of a member it does not declare (`missing`), which it may inherit;
            // not `this[x]`, the field `label` read, nor in a nested function, class or object
            // method. `super.m` (resolved, or not, by the graph). `restartReason()` is the
            // function.
            used(Some(2), "Turns", Some("#secret")),
            used(Some(2), "Turns", Some("describe")),
            used(Some(2), "Turns", Some("later")),
            used(Some(2), "Turns", Some("missing")),
            used(Some(2), "Turns", Some("optional")),
            used(Some(2), "Turns", Some("quoted")),
            used(Some(2), "Turns", Some("restartReason")),
            used(Some(2), "restartReason", None),
            used(Some(2), "super", Some("start")),
            // A method calling itself: recorded, no edge in the graph.
            used(Some(3), "Turns", Some("restartReason")),
            // A getter, a setter, a static method through `this`.
            used(Some(9), "Turns", Some("describe")),
            used(Some(10), "Turns", Some("optional")),
            used(Some(11), "Turns", Some("make")),
            // `Turns.create()` is also a use of the class; `Turns.absent()`, which it may inherit,
            // too.
            used(Some(12), "Turns", None),
            used(Some(12), "Turns", Some("absent")),
            used(Some(12), "Turns", Some("create")),
            used(Some(15), "Local", None),
            used(Some(15), "Local", Some("^0")),
            // `super.m` of a class of the file without a base: only a member it declares.
            used(Some(16), "ns", Some("make")),
            used(Some(16), "super", Some("shared")),
            // `extends ns.Thing`: its heritage is a namespace member, its base the chain;
            // `super.run()` is read from it.
            used(Some(17), "ns", Some("Thing")),
            used(Some(17), "ns.Thing", Some("^0")),
            used(Some(18), "super", Some("run")),
            // An anonymous default class.
            used(Some(20), "default", Some("second")),
            // Twelfth audit T1: a method binding the class's name keeps the binding's use, and
            // its `this.a()` gives nothing, as the graph would resolve it through that binding;
            // `super.shared()` is read from the class's base, whatever the method binds
            // (decision 0078).
            used(Some(22), "Local", None),
            used(Some(22), "Local", Some("^0")),
            used(Some(24), "Shadow", None),
            used(Some(25), "Local", None),
            used(Some(25), "super", Some("shared")),
            // T2: a static field initializer and a static block reach static methods, an
            // instance field initializer instance ones.
            used(Some(26), "Kinds", Some("other")),
            used(Some(26), "Kinds", Some("stat")),
            used(Some(26), "Local", None),
            used(Some(26), "Local", Some("^0")),
            // A static method: not the instance method `inst`, nor `super.shared()` (an
            // instance method of `Local`).
            used(Some(27), "Kinds", Some("stat")),
            // An instance method: not the static `stat`; `Kinds.inst()` only the class.
            used(Some(28), "Kinds", None),
            used(Some(28), "Kinds", Some("other")),
            // `Kinds.stat()`: a static method through the class's name.
            used(Some(29), "Kinds", None),
            used(Some(29), "Kinds", Some("stat")),
            // T3: nothing from decorators (of a method, a field, a parameter) nor from a computed
            // member key; an object literal's computed key inside a method sees the instance.
            used(Some(35), "Decorated", Some("a")),
        ]
    );
}

/// Decision 0078: a stored class whose `extends` the file knows (a binding that is no namespace,
/// a top-level name of the file, or a chain whose first name is a binding) stores its base, a
/// use whose member is `^0`; with one, a call through `this` (or the class's name) of a member
/// the class does not declare as a method, field (a constructor's parameter property too) or
/// abstract method, and `super.m` as a use named `super` (of a class of the file: a method of
/// the needed kind, or any member when that class has such a base itself). A class without a base, or with a global (`Error`), a call
/// (`mixin(Base)`) or a class expression for one, stores none of these; neither do a member
/// only read, a `#private` one or one the symbol's own binding of the class's name would take.
#[test]
fn ts_uses_of_inherited_members() {
    let got = Extractor::default().extract("inherited.ts", &fixture("inherited.ts"));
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
            ("Cart", None),
            ("total", Some("Cart")),
            ("load", Some("Cart")),
            ("#own", Some("Cart")),
            ("stat", Some("Cart")),
            ("build", Some("Cart")),
            ("constructor", Some("Cart")),
            ("Sized", None),
            ("run", Some("Sized")),
            ("Component", None),
            ("mount", Some("Component")),
            ("Panel", None),
            ("open", Some("Panel")),
            ("Failure", None),
            ("show", Some("Failure")),
            ("Mixed", None),
            ("go", Some("Mixed")),
            ("Shape", None),
            ("describe", Some("Shape")),
            ("Local", None),
            ("shared", Some("Local")),
            ("kind", Some("Local")),
            ("Child", None),
            ("run", Some("Child")),
            ("make", Some("Child")),
            ("Grand", None),
            ("go", Some("Grand")),
            ("Expression", None),
            ("default", None),
            ("go", Some("default")),
        ]
    );
    assert_eq!(
        got.uses.uses,
        [
            // No base: `this.missing()` gives nothing.
            used(Some(1), "Plain", Some("go")),
            // `Cart extends Base<number> implements Priced`: the base, and in a field initializer
            // an inherited call.
            used(Some(3), "Base", None),
            used(Some(3), "Base", Some("^0")),
            used(Some(3), "Cart", Some("fee")),
            used(Some(3), "Priced", None),
            // Called, optional, through `['m']`, with a non-null assertion (`this.ship!()`); not
            // an empty name (`this['']()`, `super['']`, `Cart['']()`, audit 44 WO2), nor the field
            // `handler` called, nor the field
            // `count` or the undeclared `size` read; `this.stat()` of the static `stat` from an
            // instance method gives nothing, `Cart.stat()` does; `Cart.make()` of a static `make`
            // it may inherit; `super.total()` and the read `super.fee`.
            used(Some(4), "Cart", None),
            used(Some(4), "Cart", Some("#own")),
            used(Some(4), "Cart", Some("fee")),
            used(Some(4), "Cart", Some("make")),
            used(Some(4), "Cart", Some("quoted")),
            used(Some(4), "Cart", Some("rate")),
            used(Some(4), "Cart", Some("ship")),
            used(Some(4), "Cart", Some("stat")),
            used(Some(4), "Cart", Some("tax")),
            used(Some(4), "Cart", Some("total")),
            used(Some(4), "super", Some("fee")),
            used(Some(4), "super", Some("total")),
            // A method binding the class's name keeps the binding's use and no `this.fee()`.
            used(Some(5), "Cart", None),
            // A static method's `this.make()`.
            used(Some(8), "Cart", Some("make")),
            // A constructor's call of a member it may inherit; not of its parameter property.
            used(Some(9), "Cart", Some("plain")),
            // `extends shop.Base`, `shop` a namespace binding.
            used(Some(10), "shop", Some("Base")),
            used(Some(10), "shop.Base", Some("^0")),
            used(Some(11), "Sized", Some("fee")),
            used(Some(11), "super", Some("run")),
            // A base imported from a package: stored, left to the graph.
            used(Some(12), "Widget", None),
            used(Some(12), "Widget", Some("^0")),
            used(Some(13), "Component", Some("setState")),
            // `extends Kit.Panel`, `Kit` a default binding.
            used(Some(14), "Kit", None),
            used(Some(14), "Kit.Panel", Some("^0")),
            used(Some(15), "Panel", Some("show")),
            // `extends Error` and `extends mixin(Base)`: no base; `Shape`'s abstract `area`
            // is its own.
            used(Some(18), "Base", None),
            used(Some(20), "Base", None),
            used(Some(20), "Base", Some("^0")),
            used(Some(21), "Shape", Some("fee")),
            // `Child extends Local`, a class of the file: `super.absent()` of a member `Local`
            // neither declares nor may inherit gives nothing, nor a static `super.shared()` of
            // its instance method.
            used(Some(25), "Local", None),
            used(Some(25), "Local", Some("^0")),
            used(Some(26), "Child", Some("absent")),
            used(Some(26), "Child", Some("shared")),
            used(Some(26), "super", Some("shared")),
            used(Some(27), "super", Some("kind")),
            // `Grand extends Child`, which has a base: any member through `super`.
            used(Some(28), "Child", None),
            used(Some(28), "Child", Some("^0")),
            used(Some(29), "super", Some("absent")),
            used(Some(29), "super", Some("run")),
            used(Some(29), "super", Some("shared")),
            // A class expression is not stored; an anonymous default class is.
            used(Some(30), "Base", None),
            used(Some(31), "Base", None),
            used(Some(31), "Base", Some("^0")),
            used(Some(32), "default", Some("fee")),
        ]
    );
}

/// Decision 0078 in JavaScript: a base through an ES import or a `require` destructuring, an
/// inherited call through `this` in a method and in a field initializer (not the field called),
/// `super.m`; a class without a base stores nothing more.
#[test]
fn js_uses_of_inherited_members() {
    let got = Extractor::default().extract("inherited.js", &fixture("inherited.js"));
    assert_eq!(
        got.uses.uses,
        [
            used(None, "Alone", None),
            used(None, "Tool", None),
            used(Some(0), "Base", None),
            used(Some(0), "Base", Some("^0")),
            used(Some(0), "Cart", Some("fee")),
            used(Some(1), "Cart", Some("fee")),
            used(Some(1), "super", Some("total")),
            used(Some(2), "Helper", None),
            used(Some(2), "Helper", Some("^0")),
            used(Some(3), "Tool", Some("run")),
        ]
    );
}

#[test]
fn dynamic_imports_and_require_give_bindings() {
    let got = Extractor::default().extract("dynamic.ts", &fixture("dynamic.ts"));
    let names: Vec<&str> = got.symbols.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, ["mod", "cjs", "lazy", "useThem"]);
    let u = got.uses;
    assert_eq!(
        u.bindings,
        [
            bind("kept", "kept", "./static"),
            // A plain name is a namespace binding.
            bind("mod", "*", "./mod.js"),
            // One per property: shorthand, renamed, with a default; a nested pattern and a
            // rest element give nothing.
            bind("runThing", "runThing", "./thing.js"),
            bind("renamed", "otherThing", "./thing.js"),
            bind("withDefault", "withDefault", "./thing.js"),
            // `require` the same way.
            bind("cjs", "*", "./cjs"),
            bind("fromCjs", "fromCjs", "./cjs"),
            // Inside a stored function: for that function only.
            bind_in(3, "inner", "inner", "./inner"),
            // Inside a test callback, outside every symbol: for the file; `import().then()`
            // gives none.
            // A static import of `kept` wins, and the first `runThing` wins over the second.
            bind("again", "again", "./later"),
        ]
    );
    assert_eq!(
        u.uses,
        [
            used(None, "again", None),
            used(None, "fromCjs", None),
            used(None, "renamed", None),
            used(None, "withDefault", None),
            // A namespace binding from a dynamic import records the member.
            used(Some(3), "cjs", Some("call")),
            // A name bound inside the function is a binding of the file, not a local.
            used(Some(3), "inner", None),
            used(Some(3), "mod", Some("member")),
            used(Some(3), "runThing", None),
        ]
    );
}

#[test]
fn a_dynamic_binding_inside_a_symbol_applies_to_it_alone() {
    let src = "function handler() {}
export { handler };
export async function f() {
  const { handler, config } = await import('./other');
  return handler(config);
}
export function g() {
  return handler();
}
";
    let u = Extractor::default().extract("h.ts", src.as_bytes()).uses;
    assert_eq!(
        u.bindings,
        [
            bind_in(1, "handler", "handler", "./other"),
            bind_in(1, "config", "config", "./other")
        ]
    );
    assert_eq!(u.exports, [export("handler", "handler", None)]);
    assert_eq!(
        u.uses,
        [
            used(Some(1), "config", None),
            used(Some(1), "handler", None),
            used(Some(2), "handler", None)
        ]
    );
}

#[test]
fn names_a_dynamic_import_gives_no_binding_are_locals() {
    // A nested pattern and a rest element declare names that hide the static import.
    let src = "import { rest, deep } from './x';
export async function f() {
  const { a, n: { deep }, ...rest } = await import('./y');
  return [rest, deep, a];
}
";
    let u = Extractor::default().extract("f.ts", src.as_bytes()).uses;
    assert_eq!(
        u.bindings,
        [
            bind("rest", "rest", "./x"),
            bind("deep", "deep", "./x"),
            bind_in(0, "a", "a", "./y")
        ]
    );
    assert_eq!(u.uses, [used(Some(0), "a", None)]);
}

/// Decision 0082: a name declared in a scope hides an import of that name in that scope only,
/// not in the rest of the symbol it is in; a `var` in its whole function.
#[test]
fn a_local_hides_an_import_only_in_its_own_scope() {
    let src = "import { query } from './db';
export function routes() {
  const first = () => query();
  const filters = (query: unknown) => query;
  function inner() {
    let query = 1;
    return query;
  }
  return [first, filters, inner];
}
export function loop() {
  for (const query of [1]) {
    query;
  }
  return query();
}
export function only() {
  return (query: number) => query;
}
export function hoisted(on: boolean) {
  if (on) {
    var query = 1;
  }
  return query;
}
export function block() {
  {
    const query = 1;
    query;
  }
  return query();
}
";
    let u = Extractor::default().extract("r.ts", src.as_bytes()).uses;
    assert_eq!(
        u.uses,
        [
            used(Some(0), "query", None),
            used(Some(1), "query", None),
            used(Some(4), "query", None)
        ]
    );
}

/// Audit 51 (1a): a `var` inside a namespace, `declare module` or `declare global` is declared
/// there, not in the file; a `let` or `const` there hides only inside it, and a `var` in a
/// function inside it only in that function.
#[test]
fn a_var_in_a_namespace_or_module_body_stays_there() {
    let uses = |src: &str| {
        Extractor::default()
            .extract("g.ts", src.as_bytes())
            .uses
            .uses
    };
    let run = [used(Some(0), "query", None)];
    assert_eq!(
        uses(
            "import { logger } from './logger';
declare global {
  var logger: unknown;
}
export function boot() {
  return logger.info();
}
"
        ),
        [used(Some(0), "logger", None)]
    );
    assert_eq!(
        uses(
            "import { query } from './db';
namespace Legacy {
  var query = 1;
}
export function run() {
  return query();
}
"
        ),
        run
    );
    assert_eq!(
        uses(
            "import { query } from './db';
declare module 'shop' {
  var query: number;
}
export function run() {
  return query();
}
"
        ),
        run
    );
    // A global declared beside the top-level `const` that sets it.
    assert_eq!(
        uses(
            "declare global {
  var store: Client | undefined;
}
export const store = make();
export function disconnect() {
  return store.end();
}
"
        ),
        [used(Some(1), "store", None)]
    );
    assert_eq!(
        uses(
            "import { query } from './db';
namespace Legacy {
  const query = 1;
  export const x = query;
}
export function run() {
  return query();
}
"
        ),
        run
    );
    assert_eq!(
        uses(
            "import { query } from './db';
namespace Legacy {
  function inner(on: boolean) {
    if (on) {
      var query = 1;
    }
    return query;
  }
  export const y = query();
}
"
        ),
        [used(None, "query", None)]
    );
}

/// Audit 51 (1b, 1c, 1d): an index signature's key hides its name in the signature only, a
/// mapped type's key in its type; `infer U` in its conditional type, past the object or function
/// type holding it; `for (var x in …)` in its function, `for (const x of …)` in the loop.
#[test]
fn keys_infer_names_and_loop_vars_are_declared_where_they_apply() {
    let uses = |src: &str| {
        Extractor::default()
            .extract("k.ts", src.as_bytes())
            .uses
            .uses
    };
    assert_eq!(
        uses(
            "import { key } from './k';
export class Bag {
  [key: string]: unknown;
  get() {
    return key();
  }
}
"
        ),
        [used(Some(1), "key", None)]
    );
    assert_eq!(
        uses(
            "import type { K } from './k';
export type Copy<T> = { [K in keyof T]: T[K] };
"
        ),
        []
    );
    assert_eq!(
        uses(
            "import type { User } from './user';
export type Unwrap<T> = T extends { user: infer User } ? User : never;
export type Ret<T> = T extends (...a: unknown[]) => infer User ? User : never;
"
        ),
        []
    );
    assert_eq!(
        uses(
            "import { query } from './db';
export function f() {
  for (var query in {}) {
  }
  return query;
}
export function g() {
  for (const query of [1]) {
    query;
  }
  return query();
}
"
        ),
        [used(Some(1), "query", None)]
    );
}

/// Audit 51 (1e): a pattern destructured from a name a local hides there (a parameter named as
/// the namespace) binds nothing; the same pattern elsewhere in the file still does.
#[test]
fn a_pattern_from_a_shadowed_namespace_name_binds_nothing() {
    let src = "import * as config from './config';
export function load(config: { port: number }) {
  const { port } = config;
  return port;
}
export function read() {
  const { port } = config;
  return port;
}
";
    let u = Extractor::default().extract("c.ts", src.as_bytes()).uses;
    assert_eq!(
        u.bindings,
        [
            bind("config", "*", "./config"),
            bind_in(1, "port", "port", "./config")
        ]
    );
    assert_eq!(
        u.uses,
        [used(Some(1), "config", None), used(Some(1), "port", None)]
    );
    // Audit 51 (2-1): dropping that pattern exposes one destructured from the name it declared,
    // which a local hides as well.
    let src = "import * as config from './config';
import * as ns2 from './ns2';
export function load(config: any) { const { ns2 } = config; const { b } = ns2; return b; }
";
    let u = Extractor::default().extract("c.ts", src.as_bytes()).uses;
    assert_eq!(
        u.bindings,
        [bind("config", "*", "./config"), bind("ns2", "*", "./ns2")]
    );
    assert!(!u.uses.iter().any(|x| x.name == "b"), "{:?}", u.uses);
}

/// Decision 0082: an object pattern destructured from a namespace binding (`import * as ns`, a
/// whole dynamic import) binds each name as a named import, where the pattern is; from a name
/// that is no namespace binding, nothing.
#[test]
fn a_pattern_destructured_from_a_namespace_binds_its_names() {
    let src = "import * as cartApi from './cart';
import { plain } from './plain';
const { total, add: put } = cartApi;
export async function f() {
  const shop = await import('./shop');
  const { open } = shop;
  const { size } = notNamespace;
  const { other } = plain;
  return [total(), put(), open(), size, other];
}
";
    let u = Extractor::default().extract("n.ts", src.as_bytes()).uses;
    assert_eq!(
        u.bindings,
        [
            bind("cartApi", "*", "./cart"),
            bind("plain", "plain", "./plain"),
            bind_in(0, "shop", "*", "./shop"),
            bind("total", "total", "./cart"),
            bind("put", "add", "./cart"),
            bind_in(0, "open", "open", "./shop"),
        ]
    );
    assert_eq!(
        u.uses,
        [
            used(None, "cartApi", None),
            used(Some(0), "open", None),
            used(Some(0), "plain", None),
            used(Some(0), "put", None),
            used(Some(0), "shop", None),
            used(Some(0), "total", None),
        ]
    );
}

/// Decision 0082: a name a destructuring binds and nothing uses is a use of its own, by the
/// symbol it is in (else the file); an unused `import` statement's name is not.
#[test]
fn an_unused_destructured_name_is_a_use_of_its_own() {
    let src = "import { kept } from './static';
const { loaded, used } = await import('./lazy');
export async function f() {
  const { inner } = await import('./inner');
  return used();
}
";
    let u = Extractor::default().extract("u.ts", src.as_bytes()).uses;
    assert_eq!(
        u.uses,
        [
            used(None, "loaded", None),
            used(Some(0), "inner", None),
            used(Some(0), "used", None),
        ]
    );
}

#[test]
fn an_import_not_awaited_gives_no_binding() {
    let src = "const p = import('./lazy');
export function g() {
  return p.then();
}
";
    let got = Extractor::default().extract("g.ts", src.as_bytes());
    assert_eq!(got.imports, ["./lazy"]);
    assert_eq!(got.uses.bindings, []);
    assert_eq!(got.uses.uses, [used(Some(1), "p", None)]);
}

#[test]
fn declaration_names_and_html_tags_are_not_uses() {
    let src = "import { Entity, key, K, U } from './t';
export function pick(a: string): string;
export function pick(a: any) { return a; }
declare function ambient(): void;
export function foo() {}
namespace foo { export const a = 1; }
export interface Dict { [key: string]: number }
export type Mapped = { [K in Keys]: K };
export type Unwrap<T> = T extends Array<infer U> ? U : never;
export class Repo<Entity> {
  find(): Entity { return null as any; }
}
";
    let u = Extractor::default().extract("d.ts", src.as_bytes()).uses;
    assert_eq!(u.uses, []);
    let u = Extractor::default()
        .extract(
            "e.ts",
            b"function foo() {}
export = foo;
",
        )
        .uses;
    assert_eq!(u.uses, []);
    // A lowercase JSX tag is an HTML element, not the top-level `label`; `<Card/>` is a use.
    let src = "const label = 1;
const title = 2;
export function Card() {}
export function View() {
  return <form><label>x</label><title/><Card/></form>;
}
";
    let u = Extractor::default().extract("v.tsx", src.as_bytes()).uses;
    assert_eq!(u.uses, [used(Some(3), "Card", None)]);
}

#[test]
fn the_decorators_of_an_exported_class_are_the_class_s_uses() {
    let src = "import { Dep } from './dep';
@Component({ imports: [Dep] })
export class Svc {}
@Component({ imports: [Dep] })
class Inner {}
";
    let u = Extractor::default().extract("svc.ts", src.as_bytes()).uses;
    assert_eq!(
        u.uses,
        [used(Some(0), "Dep", None), used(Some(1), "Dep", None)]
    );
}

#[test]
fn a_symbol_using_another_of_the_same_name_is_not_using_itself() {
    let src = "import { z } from 'zod';
export const User = z.object({});
export type User = z.infer<typeof User>;
export function f() { return f(); }
";
    let u = Extractor::default().extract("u.ts", src.as_bytes()).uses;
    assert_eq!(
        u.uses,
        [
            used(Some(0), "z", None),
            used(Some(1), "User", None),
            used(Some(1), "z", None)
        ]
    );
}

#[test]
fn uses_of_a_file_with_a_syntax_error() {
    let src = "import { a } from './a';\nexport function ok() {\n  return a;\n}\n\nfunction broken( {\n  return a;\n\nexport const after = a;\n";
    let got = Extractor::default().extract("a.ts", src.as_bytes());
    assert_eq!(got.uses.bindings, [bind("a", "a", "./a")]);
    let ok = got.symbols.iter().position(|s| s.name == "ok").unwrap() as u32;
    assert!(
        got.uses.uses.contains(&used(Some(ok), "a", None)),
        "{:?}",
        got.uses.uses
    );
}

/// Second audit P1, and since the depth limit (2026-11-24): a pattern as deep as
/// `index::MAX_DEPTH` allows (two levels of the tree per object level, one per array level) is
/// extracted; 30,000 levels give nothing, and no overflow.
#[test]
fn a_pattern_nested_deeper_than_the_stack_does_not_overflow_it() {
    let object = |depth: usize| {
        format!(
            "export function f({}a{}) {{}}\nexport function after() {{}}\n",
            "{a:".repeat(depth),
            "}".repeat(depth)
        )
    };
    let array = |depth: usize| {
        format!(
            "const {}a{} = x;\nconst {}b{} = require('./b');\nexport function after() {{}}\n",
            "[".repeat(depth),
            "]".repeat(depth),
            "[".repeat(depth),
            "]".repeat(depth)
        )
    };
    for src in [
        object(index::MAX_DEPTH / 2 - 10),
        array(index::MAX_DEPTH - 20),
    ] {
        let got = Extractor::default().extract("deep.ts", src.as_bytes());
        assert!(got.symbols.iter().any(|s| s.name == "after"));
    }
    for src in [object(30_000), array(30_000)] {
        let got = Extractor::default().extract("deep.ts", src.as_bytes());
        assert_eq!(got, index::Extracted::default());
    }
}

// --- Rust imports and uses ---

#[test]
fn rust_imports_and_uses_of_every_form() {
    let got = Extractor::default().extract("src/pantry.rs", &fixture("uses.rs"));
    let names: Vec<(&str, Option<&str>)> = got
        .symbols
        .iter()
        .map(|s| (s.name.as_str(), s.parent.as_deref()))
        .collect();
    assert_eq!(
        names,
        [
            ("child", None),
            ("nested", None),
            ("run", None),
            ("MAX", None),
            ("helper", None),
            ("local_macro", None),
            ("Holder", None),
            ("Measure", None),
            ("size", Some("Measure")),
            ("size", Some("Holder")),
            ("inner", None),
            ("Helper", Some("inner")),
            ("call", Some("inner")),
            ("tests", None),
            ("runs", Some("tests")),
        ]
    );
    // Every specifier once, in the order first written; `std` paths have none, `_` imports
    // the file only.
    assert_eq!(
        got.imports,
        [
            "crate::store",
            "crate::store::Store",
            "crate::store::sync::Run",
            "super::budget::tokens",
            "self::inner::Helper",
            "crate::kinds::Kind",
            "crate::kinds::Other",
            "other_crate::Thing",
            "::alloc_crate::Pool",
            "crate::traits::Shape",
            "self::child",
            "self::nested",
            "crate::deep::Tool",
            "self::helper",
            "store::files",
            "crate::budget::cut",
            "beacon_core::api::call",
            "self::run",
        ]
    );
    let u = got.uses;
    assert_eq!(
        u.bindings,
        [
            // `self` in a group is the module; a rename binds the new name; a path is cut after
            // the item it names.
            bind("store", "store", "crate::store"),
            bind("Store", "Store", "crate::store::Store"),
            bind("Go", "Run", "crate::store::sync::Run"),
            bind("tokens", "tokens", "super::budget::tokens"),
            bind("Helper", "Helper", "self::inner::Helper"),
            bind("Kind", "Kind", "crate::kinds::Kind"),
            bind("Renamed", "Other", "crate::kinds::Other"),
            bind("Thing", "Thing", "other_crate::Thing"),
            // `extern crate alloc_crate as ac`: `ac::` is the crate's.
            bind("Pool", "Pool", "::alloc_crate::Pool"),
            // `mod child;` binds the module's file.
            bind("child", "child", "self::child"),
            bind("nested", "nested", "self::nested"),
            // A `use` in a function body binds for that function alone.
            bind_in(4, "Tool", "Tool", "crate::deep::Tool"),
            // `super::helper` written in `mod inner` is the file's own module.
            bind("helper", "helper", "self::helper"),
            // Paths written in items get a binding named by their specifier, also one whose head
            // is a bound lowercase name, which may be a crate's.
            bind("store::files", "files", "store::files"),
            bind("crate::budget::cut", "cut", "crate::budget::cut"),
            bind("beacon_core::api::call", "call", "beacon_core::api::call"),
            bind("self::run", "run", "self::run"),
        ]
    );
    // `pub use` re-exports; a plain `use` does not.
    assert_eq!(
        u.exports,
        [
            export("Kind", "Kind", Some("crate::kinds::Kind")),
            export("Renamed", "Other", Some("crate::kinds::Other")),
        ]
    );
    assert_eq!(
        u.uses,
        [
            // `Type::item` and `module::item` keep the member; a macro's arguments count, a
            // method call on a value (`s.run()`) and the standard library's names do not;
            // parameters and locals hide nothing here but are never uses.
            used(Some(2), "Go", Some("start")),
            used(Some(2), "Kind", Some("A")),
            used(Some(2), "Kind", Some("B")),
            used(Some(2), "MAX", None),
            used(Some(2), "Store", None),
            used(Some(2), "Store", Some("open")),
            used(Some(2), "beacon_core::api::call", None),
            used(Some(2), "crate::budget::cut", None),
            used(Some(2), "helper", None),
            used(Some(2), "local_macro", None),
            used(Some(2), "store", Some("files")),
            used(Some(2), "store::files", None),
            used(Some(2), "tokens", None),
            // A closure parameter's type.
            used(Some(4), "Renamed", None),
            used(Some(4), "Tool", Some("make")),
            // A struct's field types, and the trait of `impl Measure for Holder<T>`, whose header
            // is the struct's; its own name and type parameter are not uses.
            used(Some(6), "Measure", None),
            used(Some(6), "Pool", None),
            used(Some(6), "Thing", None),
            // A method uses its own type. The block's first item holds its trait as a base of
            // `Holder` (decision 0070).
            used(Some(9), "Holder", None),
            used(Some(9), "MAX", None),
            used(Some(9), "Measure", Some("^0")),
            used(Some(12), "helper", None),
            used(Some(12), "self::run", None),
            used(Some(14), "MAX", None),
            used(Some(14), "run", None),
        ]
    );
    // `#[cfg(test)] mod tests` is test code, and so is its `#[test]` function.
    assert_eq!(u.tests, [13, 14]);
}

/// Decision 0069: inside an item of an `impl` or `trait` block, `self.m()` (in a closure and a
/// macro's arguments too), `Self::m` and `<Self as Trait>::m` are uses of the receiver's member;
/// `<Type as Trait>::m` of `Type`'s; a path from a root keeps the member after its item; the
/// items of an `impl` of a path get a binding of that path named by the receiver. Not a field
/// read, a call of a field, nor inside a nested function or `impl`.
#[test]
fn rust_uses_through_self() {
    let got = Extractor::default().extract("src/shop.rs", &fixture("self_uses.rs"));
    let names: Vec<(&str, Option<&str>)> = got
        .symbols
        .iter()
        .map(|s| (s.name.as_str(), s.parent.as_deref()))
        .collect();
    assert_eq!(
        names,
        [
            ("Cart", None),
            ("Order", None),
            ("new", Some("Cart")),
            ("total", Some("Cart")),
            ("count", Some("Cart")),
            ("fee", Some("Cart")),
            ("fee_of", Some("Cart")),
            ("LIMIT", Some("Cart")),
            ("nested", Some("Cart")),
            ("new", Some("Order")),
            ("total", Some("Order")),
            ("Priced", None),
            ("BASE", Some("Priced")),
            ("price", Some("Priced")),
            ("twice", Some("Priced")),
            ("from", Some("User")),
            ("put", Some("Basket")),
            ("outside", None),
            ("inline", None),
            ("Crate", Some("inline")),
            ("open", Some("Crate")),
        ]
    );
    let u = &got.uses;
    // The items of `impl … for api::User` and `impl crate::shop::Basket`: their type's path,
    // through the file's binding of `api`.
    assert_eq!(
        u.bindings[u.bindings.len() - 2..],
        [
            bind_in(15, "Self", "User", "crate::api::User"),
            bind_in(16, "Self", "Basket", "crate::shop::Basket"),
        ]
    );
    assert_eq!(
        u.uses,
        [
            used(None, "User", None),
            used(None, "api", Some("User")),
            used(None, "api::User", None),
            used(None, "crate::shop::Basket", None),
            used(Some(2), "Cart", None),
            // `self.count()`, `Self::fee()`; not `self.items`, `(self.f)()`.
            used(Some(3), "Self", Some("count")),
            used(Some(3), "Self", Some("fee")),
            // In a closure; a method calling itself (no edge in the graph).
            used(Some(4), "Self", Some("count")),
            used(Some(4), "Self", Some("fee_of")),
            used(Some(5), "Self", Some("LIMIT")),
            // In `assert!`'s arguments; `self.label` in `format!`'s is a field.
            used(Some(6), "Self", Some("check")),
            used(Some(7), "Priced", None),
            used(Some(7), "Self", Some("BASE")),
            // `self.generic::<u8>()`; nothing from `inner` or `Local`'s `go`.
            used(Some(8), "Self", Some("generic")),
            used(Some(9), "Order", None),
            used(Some(10), "Cart", None),
            used(Some(10), "Cart", Some("new")),
            used(Some(10), "Cart", Some("price")),
            used(Some(10), "Priced", None),
            used(Some(10), "Self", Some("count")),
            // A trait's default method.
            used(Some(14), "Self", Some("price")),
            used(Some(15), "Self", Some("build")),
            used(Some(15), "User", None),
            // Paths from a root keep their member.
            used(Some(16), "crate::shop::Basket", Some("empty")),
            used(Some(17), "crate::order::Order", Some("new")),
            used(Some(17), "super::pay::Fee", Some("of")),
            used(Some(20), "Self", Some("close")),
        ]
    );
}

/// Decision 0070: the trait of an `impl Trait for Type` at item level is a base of the type, a
/// use whose member is `^` and its position, owned by the block's first item, else by the type
/// when the file defines it there under a plain name; a trait's bounds are its bases. A trait
/// the file binds or defines, by its name; a path, under a binding named by its specifier; one
/// from an inline module, by its last name. A standard or prelude trait (`Display`, `Clone`,
/// `From`), a lifetime, an empty `impl` of a path and an `impl` in a function give none.
#[test]
fn rust_traits_are_bases() {
    let got = Extractor::default().extract("src/shop.rs", &fixture("inherited.rs"));
    let names: Vec<(&str, Option<&str>)> = got
        .symbols
        .iter()
        .map(|s| (s.name.as_str(), s.parent.as_deref()))
        .collect();
    assert_eq!(
        names,
        [
            ("Cart", None),
            ("Order", None),
            ("Counted", None),
            ("count", Some("Counted")),
            ("Named", None),
            ("price", Some("Cart")),
            ("DAYS", Some("Order")),
            ("from", Some("Order")),
            ("fmt", Some("Cart")),
            ("clone", Some("Order")),
            ("inner", None),
            ("Labelled", Some("inner")),
            ("local", None),
        ]
    );
    let bases: Vec<&Use> = got
        .uses
        .uses
        .iter()
        .filter(|u| u.member.as_deref().is_some_and(|m| m.starts_with('^')))
        .collect();
    assert_eq!(
        bases,
        [
            // `impl Counted for Cart {}`: no item, so the type.
            &used(Some(0), "Counted", Some("^0")),
            // `impl crate::tags::Tagged for Order {}`.
            &used(Some(1), "crate::tags::Tagged", Some("^0")),
            // `trait Counted: Priced + Clone + 'static`.
            &used(Some(2), "Priced", Some("^0")),
            // `trait Named: inner::Labelled + crate::tags::Tagged`.
            &used(Some(4), "Labelled", Some("^0")),
            &used(Some(4), "crate::tags::Tagged", Some("^1")),
            // `impl Priced for Cart`, on `price`.
            &used(Some(5), "Priced", Some("^0")),
            // `impl ship::Shipped for Order`, through the file's binding of `ship`.
            &used(Some(6), "crate::ship::Shipped", Some("^0")),
        ]
    );
    assert!(got.uses.bindings.contains(&bind(
        "crate::ship::Shipped",
        "Shipped",
        "crate::ship::Shipped"
    )));
    // A call through `self` of a member the block does not declare is stored, as before.
    assert!(
        got.uses
            .uses
            .contains(&used(Some(5), "Self", Some("twice")))
    );
}

#[test]
fn rust_glob_imports_keep_the_names_they_may_give() {
    let src = "use super::*;
pub use self::parts::*;
use std::io::*;

pub fn pick(k: Kind) -> usize {
    helper(Some(1)) + Shape::new().area()
}
";
    let got = Extractor::default().extract("src/a.rs", src.as_bytes());
    assert_eq!(got.imports, ["super", "self::parts"]);
    assert_eq!(
        got.uses.bindings,
        [bind("*", "*", "super"), bind("*", "*", "self::parts")]
    );
    assert_eq!(got.uses.exports, [export("*", "*", Some("self::parts"))]);
    // With a glob any name may be imported: kept, but for the prelude's.
    assert_eq!(
        got.uses.uses,
        [
            used(Some(0), "Kind", None),
            used(Some(0), "Shape", Some("new")),
            used(Some(0), "helper", None),
        ]
    );
    // `use super::*` inside `mod tests` is the file's own module: no binding.
    let src = "fn a() {}\n#[cfg(test)]\nmod tests {\n    use super::*;\n    fn t() { a(); }\n}\n";
    let got = Extractor::default().extract("src/a.rs", src.as_bytes());
    assert!(got.uses.bindings.is_empty());
    assert_eq!(got.uses.uses, [used(Some(2), "a", None)]);
}

/// As deep as `index::MAX_DEPTH` allows (one level of the tree per level here) each form is
/// extracted; 30,000 levels give nothing (the depth limit, 2026-11-24), and no overflow.
#[test]
fn rust_nested_deeper_than_the_stack_does_not_overflow_it() {
    let sources = |depth: usize| {
        let path = format!("use {}x;\npub fn after() {{}}\n", "a::".repeat(depth));
        let parens = format!(
            "pub fn f() {{ {}x{} }}\npub fn after() {{}}\n",
            "(".repeat(depth),
            ")".repeat(depth)
        );
        let tokens = format!(
            "pub fn f() {{ m!({}x{}); }}\npub fn after() {{}}\n",
            "(".repeat(depth),
            ")".repeat(depth)
        );
        [path, parens, tokens]
    };
    for src in sources(30_000) {
        let got = Extractor::default().extract("deep.rs", src.as_bytes());
        assert_eq!(got, index::Extracted::default());
    }
    for src in sources(index::MAX_DEPTH - 20) {
        let got = Extractor::default().extract("deep.rs", src.as_bytes());
        assert!(got.symbols.iter().any(|s| s.name == "after"));
    }
}

/// The uses of the top-level symbol `name`, as (name, member).
fn uses_of(got: &index::Extracted, name: &str) -> Vec<(String, Option<String>)> {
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

/// Fifth audit U1: a local name hides only the plain uses written after it in its scope, and
/// never a path's first segment, which in Rust is never a local variable.
#[test]
fn rust_locals_hide_only_later_plain_names_in_their_scope_u1() {
    let src = "use crate::budget;
use crate::store;
use crate::budget::tokens;

pub struct Store;

fn helper() -> usize { 1 }

fn param(budget: usize) -> usize {
    budget::tokens(\"x\") + budget
}

fn let_same() {
    let tokens = tokens(\"a\");
}

fn later() {
    let a = helper();
    let helper = 3;
}

fn closure() {
    let g = |tokens: usize| tokens + 1;
    g(tokens(\"q\"));
}

fn local_shadows_module(store: &Store) {
    store::open();
}

fn inner_block() {
    {
        let helper = 1;
    }
    helper();
}

fn hidden() {
    let helper = 1;
    helper;
}

fn arm(x: Option<usize>) {
    match x {
        Some(tokens) => tokens,
        None => tokens(\"n\"),
    };
}

fn generic<T: Default>() -> T {
    T::default()
}

fn guard(x: Option<usize>) {
    match x {
        Some(n) if helper() > n => {}
        _ => {}
    }
}
";
    let got = Extractor::default().extract("src/a.rs", src.as_bytes());
    // The parameter `budget` hides the bare `budget`, not the path `budget::tokens`.
    assert_eq!(
        uses_of(&got, "param"),
        [
            named("budget", Some("tokens")),
            named("budget::tokens", None)
        ]
    );
    // `let tokens = tokens(…)`: the call is before the name is declared.
    assert_eq!(uses_of(&got, "let_same"), [named("tokens", None)]);
    assert_eq!(uses_of(&got, "later"), [named("helper", None)]);
    // The closure's parameter is seen inside the closure only.
    assert_eq!(uses_of(&got, "closure"), [named("tokens", None)]);
    assert_eq!(
        uses_of(&got, "local_shadows_module"),
        [
            named("Store", None),
            named("store", Some("open")),
            named("store::open", None)
        ]
    );
    // A `let` in an inner block is not seen after it.
    assert_eq!(uses_of(&got, "inner_block"), [named("helper", None)]);
    assert!(uses_of(&got, "hidden").is_empty());
    // A match arm's binding is seen in its arm only.
    assert_eq!(uses_of(&got, "arm"), [named("tokens", None)]);
    // A type parameter still hides a path headed by it.
    assert!(uses_of(&got, "generic").is_empty());
    // A match arm's guard is an expression, not a pattern.
    assert_eq!(uses_of(&got, "guard"), [named("helper", None)]);
}

/// Fifth audit V4, V5, V10: an `if let` binds for its block and the later conditions of its
/// chain, not its `else`; a match arm's bindings are seen in its guard; an item of an `impl`
/// inside a body hides no plain name around it.
#[test]
fn rust_if_let_else_guards_and_local_impls_scope_v4_v5_v10() {
    let src = "fn tokens(s: &str) -> usize { s.len() }

fn helper(n: usize) -> usize { n }

fn else_branch(x: Option<usize>) -> usize {
    if let Some(tokens) = x { tokens } else { tokens(\"else\") }
}

fn else_if(x: Option<usize>, y: Option<usize>) -> usize {
    if let Some(helper) = x { helper } else if let Some(v) = y { v } else { helper(9) }
}

fn chain(x: Option<usize>, y: Option<usize>) -> usize {
    if let Some(a) = x && let Some(tokens) = y { a + tokens } else { tokens(\"z\") }
}

fn chain_hidden(x: Option<usize>, y: Option<usize>) -> usize {
    if let Some(helper) = x && let Some(b) = y.map(|v| v + helper) { b } else { 0 }
}

fn guard(x: Option<usize>) -> usize {
    match x {
        Some(helper) if helper > 0 => 1,
        _ => 0,
    }
}

fn local_impl() -> usize {
    struct L;
    impl L {
        fn helper(&self) -> usize { 2 }
    }
    L.helper() + helper(1)
}
";
    let got = Extractor::default().extract("src/a.rs", src.as_bytes());
    assert_eq!(uses_of(&got, "else_branch"), [named("tokens", None)]);
    assert_eq!(uses_of(&got, "else_if"), [named("helper", None)]);
    assert_eq!(uses_of(&got, "chain"), [named("tokens", None)]);
    // A binding is seen by the later conditions of its chain.
    assert!(uses_of(&got, "chain_hidden").is_empty());
    assert!(uses_of(&got, "guard").is_empty());
    assert_eq!(uses_of(&got, "local_impl"), [named("helper", None)]);
}

/// Fifth audit V11: `#[rstest]` and `#[test_case(…)]` functions are test code, and a file
/// whose top holds `#![cfg(test)]` is all test code (`WHOLE_FILE`).
#[test]
fn rust_rstest_test_case_and_a_cfg_test_file_v11() {
    let src = "#[rstest]
fn with_fixture() {}

#[test_case(1)]
#[test_case(2)]
fn cases(n: usize) {}

#[rstest::rstest]
fn qualified() {}

fn plain() {}
";
    let got = Extractor::default().extract("src/a.rs", src.as_bytes());
    assert_eq!(got.uses.tests, [0, 1, 2]);
    let src = "#![cfg(test)]\n\nuse super::*;\n\nfn helper() {}\n";
    let got = Extractor::default().extract("src/a/tests.rs", src.as_bytes());
    assert_eq!(got.uses.tests, [index::uses::WHOLE_FILE]);
    let src = "#![cfg(not(test))]\n\nfn helper() {}\n";
    let got = Extractor::default().extract("src/a.rs", src.as_bytes());
    assert!(got.uses.tests.is_empty());
}

/// Fifth audit U2: degenerate `use` trees (2015-edition or mid-edit) are ignored, not a panic.
#[test]
fn rust_degenerate_use_trees_are_ignored_u2() {
    for src in [
        "use ::{*};\npub fn after() {}\n",
        "use ::{self as x};\npub fn after() {}\n",
        "use ::{self};\npub fn after() {}\n",
        "use ::{{*}, {self as y}};\npub fn after() {}\n",
        "use {self as z};\npub fn after() {}\n",
        "pub fn after() { use ::{*}; }\n",
    ] {
        let got = Extractor::default().extract("src/a.rs", src.as_bytes());
        assert!(got.symbols.iter().any(|s| s.name == "after"), "{src}");
    }
}

/// Fifth audit U4: test code is told by the attribute's meaning, wherever it is written.
#[test]
fn rust_test_code_is_read_from_the_attribute_u4() {
    let src = "#[cfg( test )]
mod spaced {}

#[cfg(all(test, feature = \"x\"))]
mod all_of {}

#[cfg(any(test, feature = \"y\"))]
mod any_of {}

#[cfg(test)] mod same_line {}

#[cfg(test)]

mod after_blank {}

#[cfg(test)]
// a comment
mod after_comment {}

pub struct Thing;

#[cfg(test)]
impl Thing {
    pub fn test_helper() {}
}

#[test]
fn bare_test() {}

#[tokio::test(flavor = \"multi_thread\")]
async fn async_test() {}

#[cfg(not(test))]
mod not_test {}

#[cfg(feature = \"test\")]
mod feature_named_test {}

pub fn plain() {}
";
    let got = Extractor::default().extract("src/a.rs", src.as_bytes());
    let tests: Vec<&str> = got
        .uses
        .tests
        .iter()
        .map(|&k| got.symbols[k as usize].name.as_str())
        .collect();
    assert_eq!(
        tests,
        [
            "spaced",
            "all_of",
            "any_of",
            "same_line",
            "after_blank",
            "after_comment",
            "test_helper",
            "bare_test",
            "async_test",
        ]
    );
}

/// Fifth audit U5: paths in an attribute's arguments are uses; a lint's are not.
#[test]
fn rust_paths_in_attributes_are_uses_u5() {
    let src = "use crate::kinds::Kind;

#[derive(Kind)]
pub struct Cli {
    #[arg(long, default_value_t = crate::budget::DEFAULT_BUDGET)]
    pub budget: usize,
}

#[allow(clippy::too_many_lines)]
pub fn f() {}
";
    let got = Extractor::default().extract("src/cli.rs", src.as_bytes());
    assert_eq!(
        got.imports,
        ["crate::kinds::Kind", "crate::budget::DEFAULT_BUDGET"]
    );
    // The attribute's uses are the item's it is on, not the file's (fifth audit V6).
    assert!(got.uses.uses.iter().all(|u| u.owner.is_some()));
    assert_eq!(
        uses_of(&got, "Cli"),
        [
            named("Kind", None),
            named("crate::budget::DEFAULT_BUDGET", None)
        ]
    );
}

/// Fifth audit V6: an attribute's paths are uses of the item it is on; a single word in its
/// arguments is a use only through an explicit `use`, never through a glob or as an item.
#[test]
fn rust_attributes_belong_to_their_item_and_words_are_no_uses_v6() {
    let src = "use crate::*;
use crate::kinds::Kind;

fn long() {}

#[my_attr(value = crate::parse_n)]
pub fn attributed() {}

#[cfg_attr(test, derive(Debug))]
#[derive(Kind)]
pub struct Opts {
    #[serde(skip)]
    #[arg(long, value_parser = crate::parse_n)]
    pub n: usize,
}
";
    let got = Extractor::default().extract("src/attrs.rs", src.as_bytes());
    assert!(
        got.uses.uses.iter().all(|u| u.owner.is_some()),
        "{:?}",
        got.uses.uses
    );
    assert_eq!(uses_of(&got, "attributed"), [named("crate::parse_n", None)]);
    assert_eq!(
        uses_of(&got, "Opts"),
        [named("Kind", None), named("crate::parse_n", None)]
    );
}

/// Fifth audit U7: a deep `use` tree, a deep path and deep inline modules cost time and storage
/// bounded by the depth, not its square. Since the depth limit (2026-11-24) each nests as deep
/// as `index::MAX_DEPTH` allows (two levels of the tree per level of the `use` tree and the
/// modules, one per segment of the path), and 8,000 levels give nothing.
#[test]
fn rust_deep_use_trees_and_paths_are_bounded_u7() {
    let tree = |depth: usize| {
        format!(
            "use crate::a::{{{}c{}}};\npub fn after() {{}}\n",
            "b, a::{".repeat(depth),
            "}".repeat(depth)
        )
    };
    let path = |depth: usize| {
        format!(
            "pub fn f() {{ crate::{}x(); }}\npub fn after() {{}}\n",
            "a::".repeat(depth)
        )
    };
    let mods = |depth: usize| {
        format!(
            "{}pub fn inner() {{ self::x(); }}{}\npub fn after() {{}}\n",
            "mod a { ".repeat(depth),
            " }".repeat(depth)
        )
    };
    for src in [tree(8_000), path(8_000), mods(8_000)] {
        let got = Extractor::default().extract("src/deep.rs", src.as_bytes());
        assert_eq!(got, index::Extracted::default());
    }
    let (two, one) = (index::MAX_DEPTH / 2 - 10, index::MAX_DEPTH - 20);
    for src in [tree(two), path(one), mods(two)] {
        let start = std::time::Instant::now();
        let got = Extractor::default().extract("src/deep.rs", src.as_bytes());
        assert!(got.symbols.iter().any(|s| s.name == "after"));
        let stored: usize = got.imports.iter().map(String::len).sum::<usize>()
            + got
                .uses
                .bindings
                .iter()
                .map(|b| b.spec.len() + b.local.len())
                .sum::<usize>();
        assert!(stored < 100_000, "{stored} bytes of specifiers");
        assert!(start.elapsed().as_secs() < 20, "{:?}", start.elapsed());
    }
}

// --- Indexing throwaway repositories ---

fn hash_object(dir: &Path, file: &str) -> Hash {
    let s = git(dir, &["hash-object", file]);
    let mut h = [0u8; 20];
    for (i, b) in h.iter_mut().enumerate() {
        *b = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).unwrap();
    }
    h
}

fn setup(name: &str, files: &[(&str, &[u8])]) -> (PathBuf, PathBuf) {
    let (dir, repo) = common::repo("index", name);
    for (path, content) in files {
        write(&repo, path, content);
    }
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "one"]);
    (dir, repo)
}

fn write(root: &Path, path: &str, content: &[u8]) {
    let full = root.join(path);
    std::fs::create_dir_all(full.parent().unwrap()).unwrap();
    std::fs::write(full, content).unwrap();
}

fn db_path(dir: &Path) -> PathBuf {
    dir.join("home/index.db")
}

/// Syncs then indexes the worktree at `root`.
fn sync_index(store: &mut Store, root: &Path) -> IndexStats {
    let c = git::discover(root).unwrap();
    store::sync(store, &c).unwrap();
    index::index_worktree(store, &c).unwrap()
}

fn count(db: &Connection, sql: &str, id: i64) -> i64 {
    db.query_row(sql, [id], |r| r.get(0)).unwrap()
}

/// `(state, symbols, import edges, text rows)` of the blob with this hash.
fn blob_rows(db: &Connection, hash: &Hash) -> (i64, i64, i64, i64) {
    let (id, state): (i64, i64) = db
        .query_row(
            "SELECT id, state FROM blob WHERE hash = ?1",
            [&hash[..]],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    (
        state,
        count(db, "SELECT COUNT(*) FROM symbol WHERE blob_id = ?1", id),
        count(
            db,
            "SELECT COUNT(*) FROM import_edge WHERE blob_id = ?1",
            id,
        ),
        count(db, "SELECT COUNT(*) FROM text_fts WHERE rowid = ?1", id),
    )
}

#[test]
fn skipped_files_get_state_2_and_no_rows() {
    let mut big = b"export const big = 1;\n".to_vec();
    big.resize(1_100_000, b' ');
    let (dir, repo) = setup(
        "skips",
        &[
            ("src/binary.ts", b"export const x = 1;\0\n"),
            ("src/big.ts", &big),
            ("package.json", b"{ \"name\": \"import x from 'y'\" }\n"),
            ("notes.txt", b"# Title\n"),
            ("db/migrations/001_init.sql", b"CREATE TABLE t (id int);\n"),
            ("src/ok.ts", b"import x from 'y';\nexport const ok = x;\n"),
        ],
    );
    let mut store = Store::open(&db_path(&dir)).unwrap();
    let stats = sync_index(&mut store, &repo);
    assert_eq!(
        (stats.indexed, stats.skipped, stats.left_pending),
        (1, 5, 0)
    );
    assert_eq!((stats.symbols, stats.import_edges), (1, 1));
    drop(store);

    let db = Connection::open(db_path(&dir)).unwrap();
    for f in [
        "src/binary.ts",
        "src/big.ts",
        "package.json",
        "notes.txt",
        "db/migrations/001_init.sql",
    ] {
        assert_eq!(blob_rows(&db, &hash_object(&repo, f)), (2, 0, 0, 0), "{f}");
    }
    assert_eq!(
        blob_rows(&db, &hash_object(&repo, "src/ok.ts")),
        (1, 1, 1, 1)
    );
    let (lang, lines, size): (String, i64, i64) = db
        .query_row(
            "SELECT lang, lines, size FROM blob WHERE state = 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!((lang.as_str(), lines, size), ("typescript", 2, 40));
}

#[test]
fn full_text_finds_substrings_case_insensitively() {
    let (dir, repo) = setup(
        "fts",
        &[
            ("a.ts", b"export const fooBarBaz = 1;\n"),
            ("b.ts", b"const FOOBARQUX = 2;\n"),
            ("c.ts", b"const other = 3;\n"),
            ("d.rs", b"fn foo_bar() {}\n"),
        ],
    );
    let mut store = Store::open(&db_path(&dir)).unwrap();
    assert_eq!(sync_index(&mut store, &repo).indexed, 4);
    let mut hits: Vec<i64> = ["obarq", "oBaRb"]
        .iter()
        .flat_map(|t| store::blobs_containing(&store, &[t.to_string()]).unwrap())
        .collect();
    let mut want: Vec<i64> = ["a.ts", "b.ts"]
        .iter()
        .map(|f| store::blobs_with_prefix(&store, &git(&repo, &["hash-object", f])).unwrap()[0])
        .collect();
    hits.sort();
    want.sort();
    assert_eq!(hits, want);
}

#[test]
fn second_run_indexes_nothing_and_an_edit_indexes_one() {
    let (dir, repo) = setup(
        "idempotent",
        &[
            ("src/a.ts", b"export function a() {}\n"),
            ("src/b.ts", b"export function b() {}\n"),
            ("src/c.sql", b"CREATE TABLE c (id int);\n"),
        ],
    );
    let mut store = Store::open(&db_path(&dir)).unwrap();
    assert_eq!(sync_index(&mut store, &repo).indexed, 3);
    let again = sync_index(&mut store, &repo);
    assert_eq!(
        (again.indexed, again.skipped, again.left_pending),
        (0, 0, 0)
    );

    let old = hash_object(&repo, "src/a.ts");
    write(&repo, "src/a.ts", b"export function a2() {}\n");
    let edited = sync_index(&mut store, &repo);
    assert_eq!((edited.indexed, edited.symbols), (1, 1));
    drop(store);

    let db = Connection::open(db_path(&dir)).unwrap();
    assert_eq!(blob_rows(&db, &old), (1, 1, 0, 1));
    assert_eq!(
        blob_rows(&db, &hash_object(&repo, "src/a.ts")),
        (1, 1, 0, 1)
    );
}

#[test]
fn overlay_files_are_read_from_the_working_tree() {
    let (dir, repo) = setup(
        "overlay",
        &[
            (".gitattributes", b"* text=auto eol=lf\n"),
            ("src/a.ts", b"export const a = 1;\n"),
        ],
    );
    write(&repo, "src/new.ts", b"export function fresh() {}\n");
    let crlf = b"export const a = 1;\r\nexport function edited() {}\r\n";
    let lf = b"export const a = 1;\nexport function edited() {}\n";
    write(&repo, "src/a.ts", crlf);

    let mut store = Store::open(&db_path(&dir)).unwrap();
    let c = git::discover(&repo).unwrap();
    store::sync(&mut store, &c).unwrap();
    // An untracked file changed after the sync is left for the next one.
    write(&repo, "src/late.ts", b"export const late = 1;\n");
    store::sync(&mut store, &c).unwrap();
    write(&repo, "src/late.ts", b"export const later = 2;\n");
    let stats = index::index_worktree(&mut store, &c).unwrap();
    assert_eq!(
        (stats.indexed, stats.skipped, stats.left_pending),
        (2, 1, 1)
    );
    drop(store);

    let db = Connection::open(db_path(&dir)).unwrap();
    let lf_hash = gix::objs::compute_hash(gix::hash::Kind::Sha1, gix::objs::Kind::Blob, lf)
        .unwrap()
        .as_bytes()
        .to_vec();
    let (size, names): (i64, String) = db
        .query_row(
            "SELECT size, (SELECT group_concat(name, ',') FROM symbol WHERE blob_id = blob.id)
             FROM blob WHERE hash = ?1 AND state = 1",
            [&lf_hash],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!((size, names.as_str()), (lf.len() as i64, "a,edited"));
    assert_eq!(
        blob_rows(&db, &hash_object(&repo, "src/new.ts")),
        (1, 1, 0, 1)
    );
    let late = gix::objs::compute_hash(
        gix::hash::Kind::Sha1,
        gix::objs::Kind::Blob,
        b"export const late = 1;
",
    )
    .unwrap();
    let late: Hash = late.as_bytes().try_into().unwrap();
    assert_eq!(blob_rows(&db, &late), (0, 0, 0, 0));
}

#[test]
fn second_worktree_indexes_only_its_new_blobs() {
    let (dir, repo) = setup(
        "worktrees",
        &[
            ("src/a.ts", b"export const a = 1;\n"),
            ("src/b.ts", b"export const b = 1;\n"),
            ("src/c.ts", b"export const c = 1;\n"),
        ],
    );
    let wt2 = dir.join("wt2");
    git(&repo, &["worktree", "add", "-q", wt2.to_str().unwrap()]);
    write(&wt2, "src/b.ts", b"export const b = 2;\n");
    write(&wt2, "src/d.ts", b"export const d = 1;\n");

    let mut store = Store::open(&db_path(&dir)).unwrap();
    assert_eq!(sync_index(&mut store, &repo).indexed, 3);
    let second = sync_index(&mut store, &wt2);
    assert_eq!((second.indexed, second.skipped, second.symbols), (2, 0, 2));
}

/// Audit 22 L3: an untracked file rewritten after the sync, its stat unchanged, is left
/// pending, and its worktree's stat for it is dropped so the next sync hashes it again; also
/// when another worktree's run wrote the same planned content first.
#[test]
fn a_pending_file_loses_its_stat_when_another_run_wrote_its_blob() {
    let (dir, repo) = setup("pending-stat", &[("src/a.ts", b"export const a = 1;\n")]);
    let wt2 = dir.join("wt2");
    git(&repo, &["worktree", "add", "-q", wt2.to_str().unwrap()]);
    // Older than git's racy window, so the sync keeps the rows' stats.
    let old = std::time::SystemTime::now() - std::time::Duration::from_secs(60);
    for root in [&repo, &wt2] {
        write(root, "src/new.ts", b"export function shared() {}\n");
        std::fs::File::options()
            .write(true)
            .open(root.join("src/new.ts"))
            .unwrap()
            .set_modified(old)
            .unwrap();
    }
    let mut store = Store::open(&db_path(&dir)).unwrap();
    let (a, b) = (git::discover(&repo).unwrap(), git::discover(&wt2).unwrap());
    store::sync(&mut store, &a).unwrap();
    store::sync(&mut store, &b).unwrap();
    let id = store.worktree_id(&a.root).unwrap().unwrap();
    assert!(
        store::overlay_stat(&store, id, "src/new.ts")
            .unwrap()
            .is_some()
    );
    let mut run_a = index::Run::plan(&mut store, &a, &|_| false).unwrap();
    let mut run_b = index::Run::plan(&mut store, &b, &|_| false).unwrap();
    write(&repo, "src/new.ts", b"export function other() {}\n");
    let batch_a = run_a
        .extract(&git::SharedReader::open(&a).unwrap())
        .unwrap();
    let shared_b = git::SharedReader::open(&b).unwrap();
    while let Some(batch) = run_b.extract(&shared_b) {
        run_b.write(&mut store, batch).unwrap();
    }
    run_a.write(&mut store, batch_a).unwrap();
    assert_eq!(run_a.finish().left_pending, 1);
    assert_eq!(store::overlay_stat(&store, id, "src/new.ts").unwrap(), None);
}

#[test]
fn cold_index_of_3000_files() {
    let dir = common::folder("index", "3000").0;
    let repo = dir.join("repo");
    for i in 0..3000usize {
        let src = format!(
            "import {{ helper{prev} }} from \"./mod{prev}\";\n\n\
             /** Module {i}. */\n\
             export interface Shape{i} {{\n  id: number;\n  label: string;\n}}\n\n\
             export function build{i}(id: number): Shape{i} {{\n  return {{ id, label: helper{prev}(id) }};\n}}\n\n\
             export const helper{i} = (n: number) => `item-${{n}}-{i}`;\n\n\
             export class Service{i} {{\n  get(id: number) {{\n    return build{i}(id);\n  }}\n}}\n",
            prev = i.saturating_sub(1)
        );
        write(&repo, &format!("src/m{}/mod{i}.ts", i % 30), src.as_bytes());
    }
    git(&repo, &["init", "-q"]);
    git(&repo, &["config", "core.autocrlf", "false"]);
    git(&repo, &["add", "."]);

    let mut store = Store::open(&db_path(&dir)).unwrap();
    let c = git::discover(&repo).unwrap();
    store::sync(&mut store, &c).unwrap();
    let stats = index::index_worktree(&mut store, &c).unwrap();
    assert_eq!((stats.indexed, stats.symbols), (3000, 15000));
    drop(store);
    let size = std::fs::metadata(db_path(&dir)).unwrap().len();
    println!(
        "cold index of 3000 files: {} ms, index.db {} bytes",
        stats.millis, size
    );
}

#[test]
fn results_do_not_depend_on_thread_count() {
    let files: Vec<(String, Vec<u8>)> = (0..40)
        .map(|i| {
            (
                format!("src/f{i}.ts"),
                format!(
                    "import x from './f{i}';\nexport function f{i}() {{ return x; }}\nconst c{i} = {i};\n"
                )
                .into_bytes(),
            )
        })
        .collect();
    let refs: Vec<(&str, &[u8])> = files
        .iter()
        .map(|(p, c)| (p.as_str(), c.as_slice()))
        .collect();
    let (dir, repo) = setup("threads", &refs);
    let dump = |threads: usize| {
        let path = dir.join(format!("home{threads}/index.db"));
        let mut store = Store::open(&path).unwrap();
        rayon::ThreadPoolBuilder::new()
            .num_threads(threads)
            .build()
            .unwrap()
            .install(|| sync_index(&mut store, &repo));
        drop(store);
        let db = Connection::open(path).unwrap();
        let rows: Vec<String> = db
            .prepare(
                "SELECT s.id || s.blob_id || s.name || s.start_line FROM symbol s
                 UNION ALL SELECT blob_id || target FROM import_edge
                 UNION ALL SELECT blob_id || hex(data) FROM uses",
            )
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        rows
    };
    let one = dump(1);
    assert_eq!(one.len(), 160);
    assert_eq!(one, dump(4));
}

#[test]
fn an_unclosed_string_with_a_wide_character_does_not_fail_the_run() {
    let src = "const a = require(\"\u{e9}\n);\nexport function after() {}\n";
    let extracted = Extractor::default().extract("src/a.ts", src.as_bytes());
    assert!(extracted.symbols.iter().any(|s| s.name == "after"));
    let (dir, repo) = setup(
        "unclosed",
        &[
            ("src/a.ts", src.as_bytes()),
            ("src/b.ts", b"export const b = 1;\n"),
        ],
    );
    let mut store = Store::open(&db_path(&dir)).unwrap();
    let stats = sync_index(&mut store, &repo);
    assert_eq!((stats.indexed, stats.left_pending), (2, 0));
}

#[test]
fn a_long_doc_comment_is_tidied_and_cut() {
    let src = format!(
        "//   {}\nexport function f() {{}}\n/** a   b */\nexport function g() {{}}\n",
        "word ".repeat(1000)
    );
    let found = symbols("a.ts", src.as_bytes());
    let doc = found[0].7.as_deref().unwrap();
    assert!(
        doc.chars().count() <= 200 && doc.starts_with("word word"),
        "{doc}"
    );
    assert_eq!(found[1].7.as_deref(), Some("a b"));
}

/// Syncs then indexes the worktree at `root`, never reading a path `never` accepts.
fn sync_index_except(store: &mut Store, root: &Path, never: &dyn Fn(&str) -> bool) -> IndexStats {
    let c = git::discover(root).unwrap();
    store::sync_except(store, &c, never, &|_| false, true).unwrap();
    index::index_worktree_except(store, &c, never).unwrap()
}

#[test]
fn contents_the_profile_never_indexes_have_no_rows_and_are_counted_apart() {
    let shared = b"export function sharedThing() {}\n";
    let (dir, repo) = setup(
        "never",
        &[
            (".env.example", b"SECRET=1\n"),
            ("src/secret.ts", b"export function secretThing() {}\n"),
            ("src/shared.ts", shared),
            ("src/a.ts", b"export const a = 1;\n"),
        ],
    );
    let other = dir.join("other");
    std::fs::create_dir_all(&other).unwrap();
    git(&other, &["init", "-q"]);
    git(&other, &["config", "core.autocrlf", "false"]);
    git(&other, &["config", "user.name", "t"]);
    git(&other, &["config", "user.email", "t@example.com"]);
    write(&other, "lib/shared.ts", shared);
    git(&other, &["add", "."]);
    git(&other, &["commit", "-q", "-m", "one"]);

    let mut store = Store::open(&db_path(&dir)).unwrap();
    let env = |p: &str| p.starts_with(".env");
    sync_index_except(&mut store, &repo, &env);
    sync_index_except(&mut store, &other, &|_| false);
    let c = git::discover(&repo).unwrap();
    let wt = store.worktree_id(&c.root).unwrap().unwrap();
    let info = store::worktree_info(&store, wt).unwrap();
    assert_eq!((info.excluded, info.unindexed), (1, 0));

    // A pattern added later drops what was derived; content indexable in another view stays.
    let more = |p: &str| env(p) || p == "src/secret.ts" || p == "src/shared.ts";
    sync_index_except(&mut store, &repo, &more);
    let info = store::worktree_info(&store, wt).unwrap();
    assert_eq!((info.excluded, info.unindexed, info.indexed), (2, 0, 2));
    let db = Connection::open(db_path(&dir)).unwrap();
    assert_eq!(
        blob_rows(&db, &hash_object(&repo, "src/secret.ts")),
        (3, 0, 0, 0)
    );
    assert_eq!(blob_rows(&db, &hash_object(&repo, "src/shared.ts")).0, 1);

    // The pattern taken out again: indexed again.
    sync_index_except(&mut store, &repo, &env);
    assert_eq!(
        blob_rows(&db, &hash_object(&repo, "src/secret.ts")),
        (1, 1, 0, 1)
    );
}

#[test]
fn a_blob_s_uses_go_with_never_index_and_come_back_on_re_index() {
    let (dir, repo) = setup(
        "never_uses",
        &[(
            "src/secret.ts",
            b"import { x } from './x';\nexport const s = x;\n",
        )],
    );
    let mut store = Store::open(&db_path(&dir)).unwrap();
    sync_index_except(&mut store, &repo, &|_| false);
    let db = Connection::open(db_path(&dir)).unwrap();
    let rows = |db: &Connection| -> i64 {
        db.query_row("SELECT COUNT(*) FROM uses", [], |r| r.get(0))
            .unwrap()
    };
    assert_eq!(rows(&db), 1);
    let secret = |p: &str| p == "src/secret.ts";
    sync_index_except(&mut store, &repo, &secret);
    assert_eq!(rows(&db), 0);
    sync_index_except(&mut store, &repo, &|_| false);
    assert_eq!(rows(&db), 1);
    let data: Vec<u8> = db
        .query_row("SELECT data FROM uses", [], |r| r.get(0))
        .unwrap();
    let uses = index::uses::Uses::decode(&data).unwrap();
    assert_eq!(uses.bindings, [bind("x", "x", "./x")]);
    assert_eq!(uses.uses, [used(Some(0), "x", None)]);
}

/// The names of the symbols the store gives for the blob `id`, from memory when it keeps them.
fn names(store: &Store, id: i64) -> Vec<String> {
    let by_blob = store::symbols_by_blob(store, &[id]).unwrap();
    let list = by_blob.get(&id).map_or(&[][..], |s| &s[..]);
    list.iter().map(|(_, _, s)| s.name.clone()).collect()
}

/// Decision 0024 (2026-11-30): a `never_index` pattern added takes out of memory the symbols of
/// the blobs it drops, and only those; indexed again, the blob gets its symbols back.
#[test]
fn never_index_drops_only_the_dropped_blobs_symbols_from_memory() {
    let (dir, repo) = setup(
        "never_memory",
        &[
            ("src/a.ts", b"export function alpha() {}\n"),
            ("src/secret.ts", b"export function secretThing() {}\n"),
        ],
    );
    let mut store = Store::open(&db_path(&dir)).unwrap();
    sync_index_except(&mut store, &repo, &|_| false);
    let id =
        |p: &str| store::blobs_with_prefix(&store, &git(&repo, &["hash-object", p])).unwrap()[0];
    let (a, secret) = (id("src/a.ts"), id("src/secret.ts"));
    assert_eq!(names(&store, a), ["alpha"]);
    assert_eq!(names(&store, secret), ["secretThing"]);

    sync_index_except(&mut store, &repo, &|p| p == "src/secret.ts");
    assert!(names(&store, secret).is_empty());
    sync_index_except(&mut store, &repo, &|_| false);
    assert_eq!(names(&store, secret), ["secretThing"]);
    // `a`'s symbols stayed in memory throughout: with their rows deleted behind the store,
    // they are still given.
    let db = Connection::open(db_path(&dir)).unwrap();
    db.execute("DELETE FROM symbol WHERE blob_id = ?1", [a])
        .unwrap();
    assert_eq!(names(&store, a), ["alpha"]);
}

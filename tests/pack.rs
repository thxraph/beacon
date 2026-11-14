//! Module packs, interface cards, contract cards and the module list, in-process on throwaway
//! git repos with synthetic files and a profile in a temp Beacon home; then through the daemon,
//! the CLI and the MCP process.

use beacon::budget::tokens;
use beacon::client::Client;
use beacon::daemon::spawn::is_alive;
use beacon::git::{self, Checkout};
use beacon::note::{self, Kind};
use beacon::pack::{self, Request};
use beacon::profile::Repo;
use beacon::state::State;
use beacon::store::{self, Store};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn write(root: &Path, path: &str, content: &str) {
    let full = root.join(path);
    std::fs::create_dir_all(full.parent().unwrap()).unwrap();
    std::fs::write(full, content).unwrap();
}

const PROFILE: &str = r#"[modules]
adapter = "manifest"
roots = ["apps/*/src/modules/*"]
tests = ["tests/{module}/**"]

[tests]
command = "pnpm exec vitest run {files}"
"#;

const CART_MANIFEST: &str = r#"/** Shopping cart and totals. */
export default defineModule({
  kind: "domain",
  requires: ["catalog", "pricing"],
  uses: ["audit", "ghost"],
  slots: [defineSlot({ name: "cart.badge" }), defineSlot({ name: 'cart.footer', size: 2 }), "bare"],
});
"#;

const CART_INDEX: &str = "/** The cart's surface. */

export function addToCart(id: string): void {}
export { priceOf, PriceRule as Rule } from './pricing.js';
export * from './model';
export { nothing } from './missing.js';
export const CART_LIMIT = 10;
";

const API: &str = "apps/api/src/modules";

/// A small modular repo: `cart` has every section, `audit` few, `pricing` no surface file.
fn files() -> Vec<(String, String)> {
    let mut f: Vec<(String, String)> = [
        ("cart/manifest.ts", CART_MANIFEST),
        ("cart/index.ts", CART_INDEX),
        (
            "cart/pricing.ts",
            "export interface PriceRule {\n  rate: number;\n}\nexport function priceOf(): number {\n  return 1;\n}\nfunction hidden() {}\n",
        ),
        (
            "cart/model.ts",
            "export type CartId = string;\nexport class Cart {\n  total(): number {\n    return 0;\n  }\n}\n",
        ),
        ("cart/routes/a.ts", "export const a = 1;\n"),
        ("cart/routes/b.ts", "export const b = 1;\n"),
        ("cart/routes/c.ts", "export const c = 1;\n"),
        ("cart/bus/x.ts", "export const x = 1;\n"),
        ("cart/cart.test.ts", "test('cart', () => {});\n"),
        ("cart/README.md", "# Cart\n\nNotes.\n"),
        ("cart/data.json", "{}\n"),
        (
            "catalog/manifest.ts",
            "/** Product catalog. */\nexport default { kind: 'domain' };\n",
        ),
        ("catalog/index.ts", "export function listItems() {}\n"),
        ("pricing/price.ts", "export function priceOf() {}\n"),
        ("audit/index.ts", "export function auditLog() {}\n"),
    ]
    .iter()
    .map(|(p, c)| (format!("{API}/{p}"), c.to_string()))
    .collect();
    f.push((
        "apps/web/src/modules/cart/CartView.tsx".into(),
        "export function CartView() {\n  return null;\n}\n".into(),
    ));
    f.push((
        "tests/cart/cart.test.ts".into(),
        "test('a', () => {});\n".into(),
    ));
    f.push((
        "tests/cart/more.test.ts".into(),
        "test('b', () => {});\n".into(),
    ));
    f
}

struct Fx {
    _dir: PathBuf,
    root: PathBuf,
    home: PathBuf,
    store: Store,
    c: Checkout,
    repo: Repo,
    state: State,
}

/// A fresh repo with `files` committed and `profile` as `<home>/profiles/repo.toml` (none if
/// empty), synced, indexed and loaded.
fn fixture(name: &str, files: &[(String, String)], profile: &str) -> Fx {
    let dir = std::env::temp_dir().join(format!("beacon-pack-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let root = dir.join("repo");
    std::fs::create_dir_all(&root).unwrap();
    git(&root, &["init", "-q"]);
    git(&root, &["config", "core.autocrlf", "false"]);
    git(&root, &["config", "user.name", "t"]);
    git(&root, &["config", "user.email", "t@example.com"]);
    for (path, content) in files {
        write(&root, path, content);
    }
    git(&root, &["add", "."]);
    git(&root, &["commit", "-q", "-m", "one"]);
    let home = dir.join("home");
    if !profile.is_empty() {
        write(&home, "profiles/repo.toml", profile);
    }
    std::fs::create_dir_all(&home).unwrap();
    let mut store = Store::open(&home.join("index.db")).unwrap();
    let c = git::discover(&root).unwrap();
    store::sync(&mut store, &c).unwrap();
    beacon::index::index_worktree(&mut store, &c).unwrap();
    let repo = Repo::load(&home, &store, &c).unwrap();
    let state = State::open(&home.join("state.db")).unwrap();
    Fx {
        _dir: dir,
        root,
        home,
        store,
        c,
        repo,
        state,
    }
}

fn cart(name: &str) -> Fx {
    fixture(name, &files(), PROFILE)
}

impl Fx {
    /// `beacon pack`, asserting that what it returns fits its budget.
    fn pack(
        &self,
        name: Option<&str>,
        card: bool,
        budget: Option<usize>,
    ) -> anyhow::Result<String> {
        let r = Request {
            name: name.map(str::to_string),
            card: Some(card),
            budget,
            ..Default::default()
        };
        let out = pack::pack(
            &self.store,
            &self.c,
            &self.repo,
            &self.home,
            &self.state,
            &r,
        )?;
        let budgets = self.repo.profile.as_ref().map(|l| &l.profile.budgets);
        let limit = budget.unwrap_or(if card {
            budgets.and_then(|b| b.card).unwrap_or(pack::CARD_BUDGET)
        } else {
            budgets.and_then(|b| b.pack).unwrap_or(pack::PACK_BUDGET)
        });
        assert!(
            tokens(&out) <= limit,
            "{} tokens over {limit}:\n{out}",
            tokens(&out)
        );
        Ok(out)
    }

    fn ok(&self, name: Option<&str>, card: bool, budget: Option<usize>) -> String {
        self.pack(name, card, budget).unwrap()
    }

    fn hash(&self, path: &str) -> String {
        git(&self.root, &["hash-object", path])[..7].to_string()
    }

    /// Reloads the profile and modules after the home's profile changed.
    fn reload(&mut self) {
        self.repo = Repo::load(&self.home, &self.store, &self.c).unwrap();
    }
}

/// The card's symbol lines for `cart`, in surface-file order.
fn cart_lines(fx: &Fx) -> Vec<String> {
    let (index, pricing, model) = (
        fx.hash(&format!("{API}/cart/index.ts")),
        fx.hash(&format!("{API}/cart/pricing.ts")),
        fx.hash(&format!("{API}/cart/model.ts")),
    );
    vec![
        format!("{API}/cart/index.ts:3-3  function addToCart(id: string): void  [{index}]"),
        format!("{API}/cart/pricing.ts:4-6  function priceOf(): number  [{pricing}]"),
        format!("{API}/cart/pricing.ts:1-3  interface PriceRule  [{pricing}]"),
        format!("{API}/cart/model.ts:1-1  type CartId = string;  [{model}]"),
        format!("{API}/cart/model.ts:2-6  class Cart  [{model}]"),
        format!("{API}/cart/index.ts:7-7  const CART_LIMIT = 10;  [{index}]"),
    ]
}

// --- Cards ---

#[test]
fn card_own_exports_re_exports_and_slots() {
    let fx = cart("card_own_exports_re_exports_and_slots");
    let mut want = vec!["card cart (domain)  # Shopping cart and totals.".to_string()];
    want.extend(cart_lines(&fx));
    want.push("slots: cart.badge, cart.footer".into());
    assert_eq!(fx.ok(Some("cart"), true, None), want.join("\n"));
    // A card's line is one `read` accepts.
    let line = &cart_lines(&fx)[1];
    let source = beacon::read::read(
        &fx.store,
        &fx.c,
        &fx.repo,
        &beacon::read::Target {
            target: line.clone(),
            ..Default::default()
        },
    )
    .unwrap();
    assert!(source.contains("return 1;"), "{source}");
}

#[test]
fn a_card_that_does_not_fit_turns_compact() {
    let fx = cart("a_card_that_does_not_fit_turns_compact");
    let lines = cart_lines(&fx);
    let head = "card cart (domain)  # Shopping cart and totals.";
    let slots = "slots: cart.badge, cart.footer";
    let open = "open one with: read <path> <name>";
    // The full form needs this budget; one less and the card is compact.
    let full = tokens(&format!("{head}\n{}\n{slots}", lines.join("\n")));
    assert!(!fx.ok(Some("cart"), true, Some(full)).contains(open));
    let (index, pricing, model) = (
        fx.hash(&format!("{API}/cart/index.ts")),
        fx.hash(&format!("{API}/cart/pricing.ts")),
        fx.hash(&format!("{API}/cart/model.ts")),
    );
    // One line per defining file, in file order; functions and classes, then types, then
    // the rest.
    let compact = [
        format!("{API}/cart/index.ts  [{index}]: addToCart, CART_LIMIT"),
        format!("{API}/cart/pricing.ts  [{pricing}]: priceOf, PriceRule"),
        format!("{API}/cart/model.ts  [{model}]: Cart, CartId"),
    ];
    let whole = format!("{head}\n{}\n{slots}\n{open}", compact.join("\n"));
    assert_eq!(fx.ok(Some("cart"), true, Some(full - 1)), whole);
    // A cut card names the budget at which the whole compact card fits, rounded up to 50.
    let fits = tokens(&whole).div_ceil(50) * 50;

    // Cut from the end of the last files; slots and the open line are kept.
    let budget = tokens(&format!(
        "{head}\n{}\n{}\n… 4 more left out (budget 99; all fit in {fits})\n{slots}\n{open}",
        compact[0], compact[1]
    ));
    assert_eq!(
        fx.ok(Some("cart"), true, Some(budget)),
        format!(
            "{head}\n{}\n{}\n… 2 more left out (budget {budget}; all fit in {fits})\n{slots}\n{open}",
            compact[0], compact[1]
        )
    );
    let budget = tokens(&format!(
        "{head}\n{}\n{API}/cart/pricing.ts  [{pricing}]: priceOf\n… 3 more left out (budget 99; all fit in {fits})\n{slots}\n{open}",
        compact[0]
    ));
    assert_eq!(
        fx.ok(Some("cart"), true, Some(budget)),
        format!(
            "{head}\n{}\n{API}/cart/pricing.ts  [{pricing}]: priceOf\n… 3 more left out (budget {budget}; all fit in {fits})\n{slots}\n{open}",
            compact[0]
        )
    );
}

/// A module `wide` exporting 80 symbols from four files: three of its own `index.ts`, 40 from
/// `export *` of `parts/alpha.ts` (functions and constants mixed), two named re-exports of
/// `parts/beta.ts` and 35 types from `export *` of `parts/gamma.ts`.
fn wide() -> Vec<(String, String)> {
    let dir = format!("{API}/wide");
    let alpha: String = (0..40)
        .map(|i| {
            if i % 2 == 0 {
                format!("export const alphaC{i} = {i};\n")
            } else {
                format!("export function alphaF{i}(): number {{\n  return {i};\n}}\n")
            }
        })
        .collect();
    let beta: String = (0..5)
        .map(|i| format!("export function beta{i}() {{}}\n"))
        .collect();
    let gamma: String = (0..35)
        .map(|i| format!("export type Gamma{i} = number;\n"))
        .collect();
    let index = "export function wideMain(): void {}
export const WIDE = 1;
export interface WideOpts {
  a: number;
}
export * from './parts/alpha.js';
export { beta0, beta1 as b1 } from './parts/beta';
export * from './parts/gamma';
";
    let mut f = files();
    f.push((format!("{dir}/index.ts"), index.to_string()));
    f.push((format!("{dir}/parts/alpha.ts"), alpha));
    f.push((format!("{dir}/parts/beta.ts"), beta));
    f.push((format!("{dir}/parts/gamma.ts"), gamma));
    f
}

/// The compact lines of `wide`, uncut.
fn wide_lines(fx: &Fx) -> Vec<String> {
    let dir = format!("{API}/wide");
    let functions = (0..40).filter(|i| i % 2 == 1).map(|i| format!("alphaF{i}"));
    let consts = (0..40).filter(|i| i % 2 == 0).map(|i| format!("alphaC{i}"));
    let alpha: Vec<String> = functions.chain(consts).collect();
    let gamma: Vec<String> = (0..35).map(|i| format!("Gamma{i}")).collect();
    vec![
        format!(
            "{dir}/index.ts  [{}]: wideMain, WideOpts, WIDE",
            fx.hash(&format!("{dir}/index.ts"))
        ),
        format!(
            "{dir}/parts/alpha.ts  [{}]: {}",
            fx.hash(&format!("{dir}/parts/alpha.ts")),
            alpha.join(", ")
        ),
        format!(
            "{dir}/parts/beta.ts  [{}]: beta0, beta1",
            fx.hash(&format!("{dir}/parts/beta.ts"))
        ),
        format!(
            "{dir}/parts/gamma.ts  [{}]: {}",
            fx.hash(&format!("{dir}/parts/gamma.ts")),
            gamma.join(", ")
        ),
    ]
}

/// The names on compact lines.
fn names_on(lines: &[&str]) -> usize {
    lines
        .iter()
        .map(|l| l.split_once("]: ").unwrap().1.split(", ").count())
        .sum()
}

#[test]
fn a_compact_card_of_80_exports_over_several_files() {
    let fx = fixture("wide", &wide(), PROFILE);
    let lines = wide_lines(&fx);
    let out = fx.ok(Some("wide"), true, None);
    assert_eq!(
        out,
        format!(
            "card wide\n{}\nopen one with: read <path> <name>",
            lines.join("\n")
        )
    );
    // `read <path> <name>` from a compact line, including a re-exported symbol's file.
    for (line, name, want) in [
        (&lines[1], "alphaF7", "return 7;"),
        (&lines[3], "Gamma3", "type Gamma3 = number;"),
        (&lines[0], "WideOpts", "a: number;"),
    ] {
        let path = line.split("  [").next().unwrap();
        let source = beacon::read::read(
            &fx.store,
            &fx.c,
            &fx.repo,
            &beacon::read::Target {
                target: path.to_string(),
                symbol: Some(name.to_string()),
                budget: None,
            },
        )
        .unwrap();
        assert!(source.contains(want), "{source}");
    }

    // Cut: the missing symbols are counted, and the budget that shows them all is named.
    let fits = tokens(&out).div_ceil(50) * 50;
    assert_eq!(fx.ok(Some("wide"), true, Some(fits)), out);
    for budget in [200, 150, 100, 60] {
        let out = fx.ok(Some("wide"), true, Some(budget));
        let all: Vec<&str> = out.lines().collect();
        assert_eq!(all[0], "card wide");
        assert_eq!(all[all.len() - 1], "open one with: read <path> <name>");
        let mark = all[all.len() - 2];
        let shown = names_on(&all[1..all.len() - 2]);
        assert_eq!(
            mark,
            format!(
                "… {} more left out (budget {budget}; all fit in {fits})",
                80 - shown
            ),
            "{out}"
        );
        assert!(tokens(&out) <= budget, "{out}");
        // What is shown is a prefix of the uncut lines.
        for (got, want) in all[1..all.len() - 2].iter().zip(&lines) {
            assert!(want.starts_with(got), "{got}");
        }
    }
}

#[test]
fn the_pack_surface_turns_compact_the_same_way() {
    let fx = fixture("wide_pack", &wide(), PROFILE);
    let lines = wide_lines(&fx);
    let surface = |out: &str| -> Vec<String> {
        out.split("\n\n")
            .find(|s| s.starts_with("surface:"))
            .unwrap()
            .lines()
            .skip(1)
            .map(str::to_string)
            .collect()
    };
    // Room for every full line: today's form.
    let out = fx.ok(Some("wide"), false, Some(20_000));
    let full = surface(&out);
    assert_eq!(full.len(), 80, "{out}");
    assert!(
        full[0].starts_with(&format!(
            "{API}/wide/index.ts:1-1  function wideMain(): void  ["
        )),
        "{out}"
    );
    // The default budget: compact.
    let out = fx.ok(Some("wide"), false, None);
    assert_eq!(surface(&out), lines, "{out}");
    // Less room: cut, counting the missing symbols.
    let out = fx.ok(Some("wide"), false, Some(400));
    let got = surface(&out);
    let (mark, shown) = got.split_last().unwrap();
    let shown: Vec<&str> = shown.iter().map(String::as_str).collect();
    assert_eq!(
        mark,
        &format!("… {} more (pack wide --card)", 80 - names_on(&shown)),
        "{out}"
    );
}

/// A long signature and a long doc line are shortened on a card line, which still starts with
/// a pointer `read` accepts.
#[test]
fn card_lines_shorten_long_signatures_and_docs() {
    let params: String = (0..40).map(|i| format!("argument{i}: string, ")).collect();
    let doc = "word ".repeat(60);
    let index = format!(
        "/** {doc} */
export function wide({params}): void {{}}
"
    );
    let mut files = files();
    files.retain(|(path, _)| !path.ends_with("cart/index.ts"));
    files.push((format!("{API}/cart/index.ts"), index));
    let fx = fixture("card_lines_shorten", &files, PROFILE);
    let out = fx.ok(Some("cart"), true, None);
    let line = out.lines().find(|l| l.contains("function wide(")).unwrap();
    assert!(
        line.starts_with(&format!("{API}/cart/index.ts:2-2  function wide(argument0")),
        "{line}"
    );
    assert!(line.chars().count() < 240, "{line}");
    assert_eq!(line.matches('…').count(), 2, "{line}");
}

#[test]
fn a_module_without_a_surface_file() {
    let mut fx = cart("a_module_without_a_surface_file");
    assert_eq!(
        fx.ok(Some("pricing"), true, None),
        "card pricing: no public surface file (index.ts)"
    );
    let with_surface = PROFILE.replace(
        "tests = ",
        "surface = [\"contract.ts\", \"surfaces.ts\"]\ntests = ",
    );
    write(&fx.home, "profiles/repo.toml", &with_surface);
    fx.reload();
    assert_eq!(
        fx.ok(Some("cart"), true, None),
        "card cart: no public surface file (contract.ts, surfaces.ts)"
    );
    // The pack leaves the surface out and names no card for needs without one.
    let out = fx.ok(Some("cart"), false, None);
    assert!(!out.contains("surface:"), "{out}");
    assert!(!out.contains("--card"), "{out}");
}

#[test]
fn contract_cards_from_the_home_folder() {
    let fx = cart("contract_cards_from_the_home_folder");
    write(
        &fx.home,
        "cards/repo/billing.md",
        "card billing (contract)\nPOST /charge  amount, currency\n",
    );
    write(&fx.home, "cards/repo/cart.md", "a hand-written cart card\n");
    let billing = "card billing (contract)\nPOST /charge  amount, currency";
    assert_eq!(fx.ok(Some("billing"), true, None), billing);
    assert_eq!(fx.ok(Some("billing"), false, None), billing);
    // A module's own card wins over a contract card of the same name.
    assert!(
        fx.ok(Some("cart"), true, None)
            .starts_with("card cart (domain)")
    );
    // Cut to the card budget.
    let long: String = (0..200)
        .map(|i| format!("line {i} of the contract\n"))
        .collect();
    write(&fx.home, "cards/repo/long.md", &long);
    let out = fx.ok(Some("long"), true, Some(50));
    assert!(out.ends_with("\n… cut at the budget"), "{out}");
    assert!(out.starts_with("line 0 of the contract\n"), "{out}");
    // Listed after the modules.
    let list = fx.ok(None, false, None);
    assert!(list.ends_with("\ncontract cards: billing, long"), "{list}");
    // A name that is not a plain file name is never looked up.
    assert!(fx.pack(Some("../repo/billing"), true, None).is_err());
}

#[test]
fn no_contract_cards_without_a_profile() {
    let fx = fixture("noprofile", &files(), "");
    write(&fx.home, "cards/repo/billing.md", "billing card\n");
    let err = fx
        .pack(Some("billing"), true, None)
        .unwrap_err()
        .to_string();
    assert_eq!(
        err,
        "this repo has no modules (no profile with a module adapter)"
    );
}

#[test]
fn unknown_name() {
    let fx = cart("unknown_name");
    for card in [false, true] {
        let err = fx
            .pack(Some("nowhere"), card, None)
            .unwrap_err()
            .to_string();
        assert_eq!(err, "no module named nowhere; run beacon pack for the list");
    }
}

// --- Packs ---

#[test]
fn a_pack_with_every_section() {
    let fx = cart("a_pack_with_every_section");
    note::save(
        &fx.state,
        &fx.c,
        Kind::Decision,
        "Totals are computed on read.",
        Some("cart"),
        &[],
        800,
        note::now(),
    )
    .unwrap();
    let long = ["word"; 80].join(" ");
    note::save(
        &fx.state,
        &fx.c,
        Kind::Decision,
        &long,
        Some("cart"),
        &[],
        800,
        note::now(),
    )
    .unwrap();
    note::save(
        &fx.state,
        &fx.c,
        Kind::Decision,
        "About audit.",
        Some("audit"),
        &[],
        800,
        note::now(),
    )
    .unwrap();
    let cut: String = long.chars().take(199).collect();
    let want = format!(
        "module cart (domain)  # Shopping cart and totals.
requires: catalog, pricing
uses: audit, ghost

files: 11 files, 38 lines
  {API}/cart/  10 files, 35 lines
    routes/  3 files, 3 lines
  apps/web/src/modules/cart/  1 files, 3 lines

surface:
{}

needs:
  catalog  domain  # Product catalog.  (pack catalog --card)
  pricing
  audit  (pack audit --card)
  ghost

tests: 3 files
  {API}/cart/  1 files
  tests/cart/  2 files
  run: pnpm exec vitest run {API}/cart tests/cart

decisions:
  - {cut}… (#2)
  - Totals are computed on read. (#1)",
        cart_lines(&fx).join("\n")
    );
    assert_eq!(fx.ok(Some("cart"), false, None), want);
}

#[test]
fn empty_sections_are_left_out() {
    let fx = cart("empty_sections_are_left_out");
    let hash = fx.hash(&format!("{API}/audit/index.ts"));
    assert_eq!(
        fx.ok(Some("audit"), false, None),
        format!(
            "module audit

files: 1 files, 1 lines
  {API}/audit/  1 files, 1 lines

surface:
{API}/audit/index.ts:1-1  function auditLog()  [{hash}]"
        )
    );
    // No surface file, no tests command.
    let no_command = PROFILE.replace("[tests]\ncommand = \"pnpm exec vitest run {files}\"\n", "");
    let fx = fixture("nocommand", &files(), &no_command);
    let out = fx.ok(Some("pricing"), false, None);
    assert_eq!(
        out,
        format!("module pricing\n\nfiles: 1 files, 1 lines\n  {API}/pricing/  1 files, 1 lines")
    );
    let out = fx.ok(Some("cart"), false, None);
    assert!(out.contains("\ntests: 3 files\n"), "{out}");
    assert!(!out.contains("run:"), "{out}");
}

/// A module whose surface exports `n` functions.
fn big(n: usize) -> Vec<(String, String)> {
    let index: String = (0..n)
        .map(|i| format!("export function exportedFunctionNumber{i}(value: number): number {{ return value; }}\n"))
        .collect();
    let mut f = files();
    f.push((format!("{API}/big/index.ts"), index));
    f
}

#[test]
fn the_surface_gets_half_of_what_is_left_and_says_what_it_cut() {
    let fx = fixture("big", &big(60), PROFILE);
    let out = fx.ok(Some("big"), false, Some(600));
    let surface = out
        .split("\n\n")
        .find(|s| s.starts_with("surface:"))
        .unwrap();
    let lines: Vec<&str> = surface.lines().collect();
    let shown = names_on(&lines[1..lines.len() - 1]);
    assert_eq!(
        lines[lines.len() - 1],
        format!("… {} more (pack big --card)", 60 - shown),
        "{out}"
    );
    // Half of what the other sections leave, give or take the heading and the cut line.
    let others = out.len() - surface.len() - 2;
    let left = 600 * 4 - others;
    assert!(
        surface.len() <= left / 2 + 60,
        "{} of {left}",
        surface.len()
    );
    assert!(
        surface.len() >= left / 2 - 120,
        "{} of {left}",
        surface.len()
    );
    // With room for everything, nothing is cut.
    let out = fx.ok(Some("big"), false, Some(5000));
    assert!(!out.contains("more (pack big"), "{out}");
}

#[test]
fn a_pack_over_the_budget_is_cut_from_the_bottom() {
    let fx = cart("a_pack_over_the_budget_is_cut_from_the_bottom");
    for _ in 0..6 {
        note::save(
            &fx.state,
            &fx.c,
            Kind::Decision,
            &["long"; 150].join(" "),
            Some("cart"),
            &[],
            800,
            note::now(),
        )
        .unwrap();
    }
    let full = fx.ok(Some("cart"), false, None);
    assert!(full.contains("\n\ndecisions:\n"), "{full}");
    let head = "module cart (domain)  # Shopping cart and totals.\nrequires: catalog, pricing\nuses: audit, ghost";
    let mut last_kept = usize::MAX;
    let mut partial = 0;
    for budget in [300, 250, 200, 150, 100, 40] {
        let out = fx.ok(Some("cart"), false, Some(budget));
        assert!(out.starts_with(head), "{out}");
        // With room for some decisions, the newest are kept and the rest counted.
        if out.contains("\n\ndecisions:\n") {
            assert!(out.ends_with(" more"), "{budget}: {out}");
            assert!(!out.contains("… cut at the budget"), "{budget}: {out}");
            assert_eq!(last_kept, usize::MAX, "{budget}: {out}");
            partial += 1;
            continue;
        }
        assert!(out.ends_with("\n… cut at the budget"), "{budget}: {out}");
        assert!(!out.contains("decisions:"), "{out}");
        // Sections go from the bottom: whatever is kept is a prefix of the full order.
        let order = ["files:", "surface:", "needs:", "tests:"];
        let kept: Vec<bool> = order
            .iter()
            .map(|s| out.contains(&format!("\n\n{s}")))
            .collect();
        let n = kept.iter().take_while(|k| **k).count();
        assert!(kept[n..].iter().all(|k| !k), "{budget}: {out}");
        assert!(n <= last_kept, "{budget}: {out}");
        last_kept = n;
    }
    assert_eq!(last_kept, 0);
    assert!(partial > 0);
}

// --- The module list ---

/// `count` modules with long summaries and needs.
fn many(count: usize) -> Vec<(String, String)> {
    (0..count)
        .map(|i| {
            (
                format!("{API}/mod{i:02}/manifest.ts"),
                format!(
                    "/** Module number {i} {} */\nexport default {{ kind: 'domain', requires: ['mod00', 'mod01'], uses: ['mod02'] }};\n",
                    "handles a great many things for the rest of the system ".repeat(3)
                ),
            )
        })
        .collect()
}

#[test]
fn the_module_list_always_shows_every_module() {
    let fx = fixture("many", &many(12), PROFILE);
    let names: Vec<String> = (0..12).map(|i| format!("mod{i:02}")).collect();
    let all_shown = |out: &str| {
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(lines.len(), 12, "{out}");
        for (l, n) in lines.iter().zip(&names) {
            assert!(l.starts_with(&format!("{n}  domain")), "{out}");
        }
    };
    let full = fx.ok(None, false, Some(100_000));
    all_shown(&full);
    assert!(full.lines().all(|l| l.contains("# Module number")));
    assert!(full.lines().all(|l| l.chars().count() > 160));

    let step1 = fx.ok(None, false, Some(tokens(&full) - 1));
    all_shown(&step1);
    for l in step1.lines() {
        let summary = l.split("  # ").nth(1).unwrap();
        assert_eq!(summary.chars().count(), 60, "{l}");
        assert!(summary.ends_with('…'), "{l}");
        assert!(l.contains("requires: mod00, mod01  uses: mod02"), "{l}");
    }

    let step2 = fx.ok(None, false, Some(tokens(&step1) - 1));
    all_shown(&step2);
    assert!(
        step2
            .lines()
            .all(|l| !l.contains('#') && l.contains("requires:"))
    );

    let step3 = fx.ok(None, false, Some(tokens(&step2) - 1));
    all_shown(&step3);
    assert_eq!(step3.lines().next().unwrap(), "mod00  domain  1 files");
}

// --- Task packs ---

impl Fx {
    fn run(&self, r: Request) -> anyhow::Result<String> {
        pack::pack(
            &self.store,
            &self.c,
            &self.repo,
            &self.home,
            &self.state,
            &r,
        )
    }

    fn save(&self, name: &str, note: Option<&str>, items: &[&str]) -> anyhow::Result<String> {
        self.run(Request {
            save: Some(name.to_string()),
            note: note.map(str::to_string),
            items: Some(items.iter().map(|i| i.to_string()).collect()),
            ..Default::default()
        })
    }

    fn proposals(&self) -> String {
        self.run(Request {
            proposals: Some(true),
            ..Default::default()
        })
        .unwrap()
    }

    /// Writes (or with `None` deletes) the file, commits, and brings the store and modules up
    /// to date.
    fn commit(&mut self, path: &str, content: Option<&str>) {
        match content {
            Some(c) => write(&self.root, path, c),
            None => std::fs::remove_file(self.root.join(path)).unwrap(),
        }
        git(&self.root, &["add", "-A"]);
        git(&self.root, &["commit", "-q", "-m", "change"]);
        store::sync(&mut self.store, &self.c).unwrap();
        beacon::index::index_worktree(&mut self.store, &self.c).unwrap();
        self.reload();
    }

    /// A hook row as `beacon hook post-tool` writes it, `days` old.
    fn touch(&self, session: &str, path: &str, action: &str, days: i64) {
        rusqlite::Connection::open(self.home.join("state.db"))
            .unwrap()
            .execute(
                "INSERT INTO touch(time, session, repo, worktree, tool, action, path)
                 VALUES (?1, ?2, ?3, ?4, 'Read', ?5, ?6)",
                rusqlite::params![
                    note::now() - days * 86_400,
                    session,
                    self.c.common_dir,
                    self.c.root,
                    action,
                    path
                ],
            )
            .unwrap();
    }
}

#[test]
fn task_packs_are_saved_served_and_listed() {
    let fx = cart("task_packs_are_saved_served_and_listed");
    let saved = fx
        .save(
            "checkout",
            Some("the checkout flow"),
            &[
                &format!("{API}/cart/pricing.ts#priceOf"),
                &format!("{API}/catalog/index.ts"),
                &format!("{API}/cart/model.ts#Cart.total"),
            ],
        )
        .unwrap();
    assert_eq!(saved, "saved task pack checkout (3 items)");
    let (pricing, catalog, model) = (
        fx.hash(&format!("{API}/cart/pricing.ts")),
        fx.hash(&format!("{API}/catalog/index.ts")),
        fx.hash(&format!("{API}/cart/model.ts")),
    );
    let want = format!(
        "task pack checkout  # the checkout flow
{API}/cart/pricing.ts:4-6  function priceOf(): number  [{pricing}]
{API}/catalog/index.ts:1-1  file  [{catalog}]
{API}/cart/model.ts:3-5  Cart.total(): number  [{model}]"
    );
    assert_eq!(fx.ok(Some("checkout"), false, None), want);
    // `--card` makes no difference to a task pack.
    assert_eq!(fx.ok(Some("checkout"), true, None), want);
    let list = fx.ok(None, false, None);
    assert!(list.ends_with("\ntask packs: checkout"), "{list}");
    write(&fx.home, "cards/repo/billing.md", "billing card\n");
    let list = fx.ok(None, false, None);
    assert!(
        list.ends_with("\ntask packs: checkout\ncontract cards: billing"),
        "{list}"
    );

    // Saving again replaces it.
    let saved = fx
        .save("checkout", None, &[&format!("{API}/audit/index.ts")])
        .unwrap();
    assert_eq!(saved, "saved task pack checkout (1 items)");
    let audit = fx.hash(&format!("{API}/audit/index.ts"));
    assert_eq!(
        fx.ok(Some("checkout"), false, None),
        format!("task pack checkout\n{API}/audit/index.ts:1-1  file  [{audit}]")
    );

    // Removed.
    let remove = |name: &str| {
        fx.run(Request {
            remove: Some(name.to_string()),
            ..Default::default()
        })
    };
    assert_eq!(remove("checkout").unwrap(), "removed task pack checkout");
    assert_eq!(
        remove("checkout").unwrap_err().to_string(),
        "no task pack named checkout in this repo"
    );
    assert!(fx.pack(Some("checkout"), false, None).is_err());
    assert!(!fx.ok(None, false, None).contains("task packs:"));
}

#[test]
fn a_task_pack_save_is_checked() {
    let fx = cart("a_task_pack_save_is_checked");
    let err = fx
        .save("cart", None, &[&format!("{API}/catalog/index.ts")])
        .unwrap_err();
    assert_eq!(
        err.to_string(),
        "cart is a module; give the task pack another name"
    );
    let err = fx
        .save(
            "flow",
            None,
            &[
                &format!("{API}/catalog/index.ts"),
                &format!("{API}/cart/pricing.ts#nope"),
                "no/such.ts",
            ],
        )
        .unwrap_err();
    assert_eq!(
        err.to_string(),
        format!(
            "not saved; these items do not resolve: {API}/cart/pricing.ts#nope (no symbol named nope in {API}/cart/pricing.ts), no/such.ts (no/such.ts is not a file in this worktree)"
        )
    );
    assert!(fx.save("flow", None, &["a.ts:1-2#x#"]).is_err());
    assert!(
        fx.save("has space", None, &[&format!("{API}/catalog/index.ts")])
            .is_err()
    );
    assert!(!fx.ok(None, false, None).contains("task packs:"));
}

#[test]
fn task_pack_items_resolve_per_worktree_and_go_missing() {
    let mut fx = cart("task_pack_items_resolve_per_worktree_and_go_missing");
    let pricing_path = format!("{API}/cart/pricing.ts");
    fx.save(
        "flow",
        None,
        &[
            &format!("{pricing_path}#priceOf"),
            &format!("{API}/cart/model.ts#Cart"),
            &format!("{API}/catalog/index.ts"),
        ],
    )
    .unwrap();

    // A second worktree where pricing.ts has two more lines on top.
    let wt = fx._dir.join("wt2");
    git(
        &fx.root,
        &["worktree", "add", "-q", "-b", "other", wt.to_str().unwrap()],
    );
    let changed = format!("// one\n// two\n{}", files()[2].1);
    write(&wt, &pricing_path, &changed);
    let c2 = git::discover(&wt).unwrap();
    store::sync(&mut fx.store, &c2).unwrap();
    beacon::index::index_worktree(&mut fx.store, &c2).unwrap();
    let repo2 = Repo::load(&fx.home, &fx.store, &c2).unwrap();
    let r = Request {
        name: Some("flow".into()),
        ..Default::default()
    };
    let other = pack::pack(&fx.store, &c2, &repo2, &fx.home, &fx.state, &r).unwrap();
    let line = other.lines().nth(1).unwrap();
    assert!(
        line.starts_with(&format!(
            "{pricing_path}:6-8  function priceOf(): number  ["
        )),
        "{other}"
    );
    let here = fx.ok(Some("flow"), false, None);
    assert!(
        here.lines()
            .nth(1)
            .unwrap()
            .starts_with(&format!("{pricing_path}:4-6  ")),
        "{here}"
    );

    // The class goes after a commit: listed as missing, not served.
    fx.commit(
        &format!("{API}/cart/model.ts"),
        Some("export type CartId = string;\n"),
    );
    let out = fx.ok(Some("flow"), false, None);
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines.len(), 4, "{out}");
    assert_eq!(lines[3], format!("missing: {API}/cart/model.ts Cart"));
    assert!(lines[2].starts_with(&format!("{API}/catalog/index.ts:1-1  file  [")));

    // Every item gone: only missing lines.
    fx.commit(&pricing_path, None);
    fx.commit(&format!("{API}/catalog/index.ts"), None);
    assert_eq!(
        fx.ok(Some("flow"), false, None),
        format!(
            "task pack flow\nmissing: {pricing_path} priceOf\nmissing: {API}/cart/model.ts Cart\nmissing: {API}/catalog/index.ts"
        )
    );
    let _ = Command::new("git")
        .arg("-C")
        .arg(&fx.root)
        .args(["worktree", "remove", "--force", wt.to_str().unwrap()])
        .output();
}

#[test]
fn a_task_pack_is_cut_to_its_budget() {
    let mut files = files();
    for i in 0..60 {
        files.push((
            format!("docs/part{i:02}.ts"),
            "export const x = 1;\n".into(),
        ));
    }
    let fx = fixture("task_budget", &files, PROFILE);
    let items: Vec<String> = (0..60).map(|i| format!("docs/part{i:02}.ts")).collect();
    let items: Vec<&str> = items.iter().map(String::as_str).collect();
    fx.save("docs", None, &items).unwrap();
    // The default task budget holds all 60.
    let out = fx.ok(Some("docs"), false, None);
    assert_eq!(out.lines().count(), 61, "{out}");
    let out = fx.ok(Some("docs"), false, Some(100));
    let lines: Vec<&str> = out.lines().collect();
    let shown = lines.len() - 2;
    assert_eq!(
        lines[lines.len() - 1],
        format!("… {} more left out (budget 100)", 60 - shown)
    );
    assert!(shown > 5, "{out}");
    // `[budgets] task` sets the default.
    let mut fx = fx;
    write(
        &fx.home,
        "profiles/repo.toml",
        &format!("{PROFILE}\n[budgets]\ntask = 100\n"),
    );
    fx.reload();
    assert_eq!(fx.ok(Some("docs"), false, Some(100)), out);
    let r = Request {
        name: Some("docs".into()),
        ..Default::default()
    };
    assert_eq!(fx.run(r).unwrap(), out);
}

#[test]
fn a_name_resolves_to_a_module_then_a_task_pack_then_a_contract_card() {
    let mut fx = cart("resolution_order");
    write(&fx.home, "cards/repo/flow.md", "the flow contract\n");
    assert_eq!(fx.ok(Some("flow"), false, None), "the flow contract");
    fx.save("flow", None, &[&format!("{API}/catalog/index.ts")])
        .unwrap();
    assert!(
        fx.ok(Some("flow"), false, None)
            .starts_with("task pack flow\n")
    );
    // A module named like the task pack appears: the module wins.
    fx.commit(
        &format!("{API}/flow/index.ts"),
        Some("export function go() {}\n"),
    );
    assert!(
        fx.ok(Some("flow"), false, None)
            .starts_with("module flow\n")
    );
    assert!(fx.ok(Some("flow"), true, None).starts_with("card flow\n"));
}

#[test]
fn task_packs_in_a_repo_without_modules() {
    let fx = fixture("tasks_without_modules", &files(), "");
    fx.save("flow", None, &[&format!("{API}/catalog/index.ts")])
        .unwrap();
    assert_eq!(fx.ok(None, false, None), "task packs: flow");
    assert!(
        fx.ok(Some("flow"), false, None)
            .starts_with("task pack flow\n")
    );
    // Without modules a proposal must span two top-level folders.
    let group = [
        a("cart/index.ts"),
        a("catalog/index.ts"),
        "tests/cart/cart.test.ts".to_string(),
    ];
    for s in ["s1", "s2", "s3"] {
        for p in &group {
            fx.touch(s, p, "read", 1);
        }
    }
    assert!(
        fx.proposals()
            .starts_with("1. 3 files in folders apps, tests, touched together by 3 sessions\n"),
        "{}",
        fx.proposals()
    );
}

// --- Proposals ---

fn a(path: &str) -> String {
    format!("{API}/{path}")
}

#[test]
fn proposals_from_the_hook_log() {
    let fx = cart("proposals_from_the_hook_log");
    assert_eq!(
        fx.proposals(),
        "no proposals: the hooks have not recorded any sessions for this repo"
    );
    let group = [
        a("cart/index.ts"),
        a("cart/pricing.ts"),
        a("catalog/index.ts"),
        a("audit/index.ts"),
    ];
    for session in ["s1", "s2"] {
        for (i, p) in group.iter().enumerate() {
            fx.touch(session, p, if i == 0 { "edit" } else { "read" }, 1);
        }
    }
    // Searches, files outside the view and sessions with one file do not count.
    fx.touch("s1", &a("cart/model.ts"), "search", 1);
    fx.touch("s1", "gone.ts", "read", 1);
    fx.touch("s9", &a("cart/model.ts"), "read", 1);
    assert_eq!(fx.proposals(), "no proposals yet");

    for p in &group {
        fx.touch("s3", p, "read", 2);
    }
    let want = format!(
        "1. 4 files in modules audit, cart, catalog, touched together by 3 sessions
   {}  (audit)
   {}  (cart)
   {}  (cart)
   {}  (catalog)
   approve: beacon pack --approve 1 --name <name>",
        group[3], group[0], group[1], group[2]
    );
    assert_eq!(fx.proposals(), want);
    assert_eq!(fx.proposals(), want);

    // Approve saves the files; the proposal goes.
    let r = Request {
        approve: Some(1),
        name: Some("flow".into()),
        note: Some("cart with its neighbours".into()),
        ..Default::default()
    };
    assert_eq!(fx.run(r).unwrap(), "saved task pack flow (4 items)");
    let out = fx.ok(Some("flow"), false, None);
    assert!(
        out.starts_with("task pack flow  # cart with its neighbours\n"),
        "{out}"
    );
    assert_eq!(out.lines().count(), 5, "{out}");
    assert!(
        out.lines().skip(1).all(|l| l.contains("  file  [")),
        "{out}"
    );
    assert_eq!(fx.proposals(), "no proposals yet");
    let r = Request {
        approve: Some(1),
        name: Some("again".into()),
        ..Default::default()
    };
    assert_eq!(
        fx.run(r).unwrap_err().to_string(),
        "no proposal 1; there are 0: run beacon pack --proposals"
    );
}

#[test]
fn proposals_need_three_recent_sessions_across_modules() {
    let mut files = files();
    for i in 0..40 {
        files.push((
            a(&format!("catalog/extra{i:02}.ts")),
            "export const x = 1;\n".into(),
        ));
    }
    let fx = fixture("proposals_rules", &files, PROFILE);
    let group = [
        a("cart/index.ts"),
        a("cart/pricing.ts"),
        a("catalog/index.ts"),
    ];
    for p in &group {
        fx.touch("s1", p, "read", 1);
        fx.touch("s2", p, "read", 1);
    }
    // A third session that touched more than 40 files is ignored.
    for p in &group {
        fx.touch("big", p, "read", 1);
    }
    for i in 0..40 {
        fx.touch("big", &a(&format!("catalog/extra{i:02}.ts")), "read", 1);
    }
    assert_eq!(fx.proposals(), "no proposals yet");
    // So is one older than 30 days.
    for p in &group {
        fx.touch("old", p, "read", 31);
    }
    assert_eq!(fx.proposals(), "no proposals yet");
    // One within the window makes the proposal.
    for p in &group {
        fx.touch("s3", p, "read", 29);
    }
    assert!(
        fx.proposals()
            .starts_with("1. 3 files in modules cart, catalog, touched together by 3 sessions\n")
    );

    // A group inside one module is no proposal.
    let inside = [a("cart/index.ts"), a("cart/pricing.ts"), a("cart/model.ts")];
    let fx = cart("proposals_one_module");
    for s in ["s1", "s2", "s3"] {
        for p in &inside {
            fx.touch(s, p, "read", 1);
        }
    }
    assert_eq!(fx.proposals(), "no proposals yet");

    // A group already inside a saved task pack is left out.
    let fx = cart("proposals_covered");
    for s in ["s1", "s2", "s3"] {
        for p in &group {
            fx.touch(s, p, "read", 1);
        }
    }
    assert!(fx.proposals().starts_with("1. 3 files"));
    let mut items: Vec<String> = group.to_vec();
    items.push(format!("{}#auditLog", a("audit/index.ts")));
    let items: Vec<&str> = items.iter().map(String::as_str).collect();
    fx.save("covered", None, &items).unwrap();
    assert_eq!(fx.proposals(), "no proposals yet");
}

#[test]
fn proposals_are_ordered_and_deterministic() {
    let fx = cart("proposals_ordered");
    let small = [
        a("audit/index.ts"),
        a("catalog/index.ts"),
        a("cart/routes/a.ts"),
    ];
    let large = [
        a("cart/index.ts"),
        a("cart/pricing.ts"),
        a("pricing/price.ts"),
        a("cart/model.ts"),
    ];
    for s in ["a1", "a2", "a3"] {
        for p in &small {
            fx.touch(s, p, "read", 1);
        }
    }
    for s in ["b1", "b2", "b3", "b4"] {
        for p in &large {
            fx.touch(s, p, "edit", 1);
        }
    }
    let out = fx.proposals();
    assert!(
        out.starts_with("1. 4 files in modules cart, pricing, touched together by 4 sessions\n"),
        "{out}"
    );
    assert!(
        out.contains(
            "\n\n2. 3 files in modules audit, cart, catalog, touched together by 3 sessions\n"
        ),
        "{out}"
    );
    assert!(
        out.ends_with("approve: beacon pack --approve 2 --name <name>"),
        "{out}"
    );
    for _ in 0..3 {
        assert_eq!(fx.proposals(), out);
    }
}

// --- Through the daemon, the CLI and MCP ---

struct Guard(PathBuf);

impl Drop for Guard {
    fn drop(&mut self) {
        let Ok(Some(mut c)) = Client::connect_existing(&self.0) else {
            return;
        };
        let Ok(ping) = c.call("ping", Value::Null) else {
            return;
        };
        let _ = c.call("shutdown", Value::Null);
        let pid = ping["pid"].as_u64().unwrap() as u32;
        let deadline = Instant::now() + Duration::from_secs(10);
        while is_alive(pid) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(!is_alive(pid), "daemon {pid} did not exit");
    }
}

fn beacon(dir: &Path, home: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_beacon"))
        .args(args)
        .current_dir(dir)
        .env("BEACON_HOME", home)
        .env("BEACON_REFRESH_MS", "0")
        .output()
        .unwrap()
}

fn stdout(out: &Output) -> String {
    assert!(out.status.success(), "{out:?}");
    String::from_utf8_lossy(&out.stdout).trim_end().to_string()
}

#[test]
fn pack_and_card_through_the_cli_and_mcp() {
    let fx = cart("pack_and_card_through_the_cli_and_mcp");
    let _guard = Guard(fx.home.clone());
    let card = fx.ok(Some("cart"), true, None);
    let pack = fx.ok(Some("cart"), false, None);
    drop(fx.store);
    let (root, home) = (fx.root.clone(), fx.home.clone());

    assert_eq!(
        stdout(&beacon(&root, &home, &["pack", "cart", "--card"])),
        card
    );
    assert_eq!(stdout(&beacon(&root, &home, &["pack", "cart"])), pack);
    let out = stdout(&beacon(&root, &home, &["pack", "cart", "--budget", "100"]));
    assert!(
        out.ends_with("… cut at the budget") && tokens(&out) <= 100,
        "{out}"
    );
    assert!(stdout(&beacon(&root, &home, &["pack"])).starts_with("audit  1 files"));
    let out = beacon(&root, &home, &["pack", "nowhere"]);
    assert_eq!(out.status.code(), Some(1));

    let mut child = Command::new(env!("CARGO_BIN_EXE_beacon"))
        .args(["serve", "--mcp"])
        .current_dir(&root)
        .env("BEACON_HOME", &home)
        .env("CLAUDE_CODE_SESSION_ID", "pack-session")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut reader = BufReader::new(child.stdout.take().unwrap());
    let mut request = |id: u64, method: &str, params: Value| -> Value {
        let msg = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        writeln!(stdin, "{msg}").unwrap();
        stdin.flush().unwrap();
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap()
    };
    let list = request(1, "tools/list", json!({}))["result"].clone();
    assert!(
        list["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["name"] == "pack")
    );
    assert!(beacon::mcp::overhead_tokens() <= 700);
    let call = |args: Value| json!({"name": "pack", "arguments": args});
    let r = request(2, "tools/call", call(json!({"name": "cart", "card": true})));
    assert_eq!(r["result"]["content"][0]["text"], card, "{r}");
    let r = request(3, "tools/call", call(json!({"name": "cart"})));
    assert_eq!(r["result"]["content"][0]["text"], pack, "{r}");
    let r = request(4, "tools/call", call(json!({})));
    assert!(
        r["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .starts_with("audit  1 files")
    );
    drop(stdin);
    assert_eq!(child.wait().unwrap().code(), Some(0));

    let ledger = stdout(&beacon(&root, &home, &["ledger"]));
    assert!(ledger.contains("| pack | 8 | 1 |"), "{ledger}");

    // A decision saved with `beacon note` shows in the pack.
    let saved = stdout(&beacon(
        &root,
        &home,
        &[
            "note",
            "decision",
            "Carts never shrink.",
            "--module",
            "cart",
        ],
    ));
    assert_eq!(saved, "saved decision #1 for module cart");
    let out = stdout(&beacon(&root, &home, &["pack", "cart"]));
    assert!(
        out.ends_with(
            "

decisions:
  - Carts never shrink. (#1)"
        ),
        "{out}"
    );
}

#[test]
fn task_packs_through_the_cli_and_mcp() {
    let fx = cart("task_packs_through_the_cli_and_mcp");
    let _guard = Guard(fx.home.clone());
    let (root, home) = (fx.root.clone(), fx.home.clone());
    let priced = format!("{API}/cart/pricing.ts#priceOf");
    let catalog = format!("{API}/catalog/index.ts");

    // Wrong combinations are usage errors, before any daemon is started.
    for args in [
        vec!["pack", "--save", "flow"],
        vec!["pack", "cart", "extra"],
        vec!["pack", "--note", "x", "cart"],
        vec!["pack", "--remove", "x", "--proposals"],
        vec!["pack", "--remove", "x", "cart"],
        vec!["pack", "--approve", "1"],
        vec!["pack", "--name", "x"],
        vec!["pack", "--approve", "1", "--name", "x", "cart"],
        vec!["pack", "--proposals", "cart"],
        vec!["pack", "--card", "--save", "x", "a.ts"],
        vec!["pack", "--save", "x", "a.ts", "--budget", "5"],
        vec![
            "pack",
            "--save",
            "x",
            "a.ts",
            "--approve",
            "1",
            "--name",
            "y",
        ],
    ] {
        let out = beacon(&root, &home, &args);
        assert_eq!(out.status.code(), Some(2), "{args:?}: {out:?}");
    }
    assert!(Client::connect_existing(&home).unwrap().is_none());

    let saved = stdout(&beacon(
        &root,
        &home,
        &[
            "pack", "--save", "flow", "--note", "the flow", &priced, &catalog,
        ],
    ));
    assert_eq!(saved, "saved task pack flow (2 items)");
    let served = stdout(&beacon(&root, &home, &["pack", "flow"]));
    assert_eq!(served, fx.ok(Some("flow"), false, None));
    assert!(
        served.starts_with("task pack flow  # the flow\n"),
        "{served}"
    );
    assert!(stdout(&beacon(&root, &home, &["pack"])).ends_with("\ntask packs: flow"));
    assert_eq!(
        stdout(&beacon(&root, &home, &["pack", "--proposals"])),
        "no proposals: the hooks have not recorded any sessions for this repo"
    );
    let out = beacon(&root, &home, &["pack", "--save", "cart", &catalog]);
    assert_eq!(out.status.code(), Some(1), "{out:?}");

    let mut child = Command::new(env!("CARGO_BIN_EXE_beacon"))
        .args(["serve", "--mcp"])
        .current_dir(&root)
        .env("BEACON_HOME", &home)
        .env("CLAUDE_CODE_SESSION_ID", "task-session")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut reader = BufReader::new(child.stdout.take().unwrap());
    let mut request = |id: u64, method: &str, params: Value| -> Value {
        let msg = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        writeln!(stdin, "{msg}").unwrap();
        stdin.flush().unwrap();
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap()
    };
    // The tool definition is unchanged: task packs are reached through `name`.
    let list = request(1, "tools/list", json!({}))["result"].clone();
    let tool = list["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "pack")
        .unwrap()
        .clone();
    assert_eq!(
        tool,
        json!({
            "name": "pack",
            "description": "A module's context; card: its public surface; no name: list modules.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "name": {"type": "string"},
                    "card": {"type": "boolean"},
                    "budget": {"type": "integer"}
                }
            }
        })
    );
    assert!(beacon::mcp::overhead_tokens() <= 700);
    let r = request(
        2,
        "tools/call",
        json!({"name": "pack", "arguments": {"name": "flow"}}),
    );
    assert_eq!(r["result"]["content"][0]["text"], served.as_str(), "{r}");
    // Managing fields are not passed through.
    let r = request(
        3,
        "tools/call",
        json!({"name": "pack", "arguments": {"remove": "flow"}}),
    );
    assert!(
        r["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .ends_with("\ntask packs: flow"),
        "{r}"
    );
    drop(stdin);
    assert_eq!(child.wait().unwrap().code(), Some(0));

    assert_eq!(
        stdout(&beacon(&root, &home, &["pack", "--remove", "flow"])),
        "removed task pack flow"
    );
    assert_eq!(
        beacon(&root, &home, &["pack", "flow"]).status.code(),
        Some(1)
    );
}

/// Pack and card build times on 5,000 TypeScript files in 40 modules. Run with
/// `cargo test --release --test pack -- --ignored --nocapture`.
#[test]
#[ignore]
fn pack_and_card_timing() {
    let mut files = Vec::new();
    for m in 0..40 {
        let dir = format!("{API}/m{m:02}");
        files.push((
            format!("{dir}/manifest.ts"),
            format!(
                "/** Module {m} does a share of the work. */
export default defineModule({{ kind: 'domain', requires: ['m{:02}'], uses: ['m{:02}'], slots: [slot({{ name: 'm{m}.main' }})] }});
",
                (m + 1) % 40,
                (m + 2) % 40
            ),
        ));
        let mut index = String::new();
        for i in 0..125 {
            let sub = ["routes", "bus", "model", "views", "store"][i % 5];
            let body: String = (0..8)
                .map(|k| {
                    format!(
                        "export function f{m}_{i}_{k}(x: number): number {{
  return x + {k};
}}
"
                    )
                })
                .collect();
            let name = if i % 25 == 0 {
                format!("{sub}/f{i}.test.ts")
            } else {
                format!("{sub}/f{i}.ts")
            };
            files.push((format!("{dir}/{name}"), body));
            if i < 20 {
                index.push_str(&format!(
                    "export * from './{sub}/f{i}.js';
"
                ));
            }
        }
        index.push_str(
            "export function main(): void {}
",
        );
        files.push((format!("{dir}/index.ts"), index));
    }
    files.truncate(5000);
    let fx = fixture("timing", &files, PROFILE);
    let time = |card: bool| {
        let mut ms: Vec<f64> = (0..20)
            .map(|i| {
                let name = format!("m{:02}", i % 40);
                let start = Instant::now();
                fx.ok(Some(&name), card, None);
                start.elapsed().as_secs_f64() * 1000.0
            })
            .collect();
        ms.sort_by(f64::total_cmp);
        (ms[10], ms[0], ms[19])
    };
    let (pack, card) = (time(false), time(true));
    println!(
        "{} files; pack median {:.1} ms (min {:.1}, max {:.1}); card median {:.1} ms (min {:.1}, max {:.1})",
        files.len(),
        pack.0,
        pack.1,
        pack.2,
        card.0,
        card.1,
        card.2
    );
}

// --- Audit fixes ---

/// `cart`'s files plus a module `ui` whose surface re-exports in the forms `impact` resolves.
fn ui() -> Vec<(String, String)> {
    let mut f = files();
    for (p, c) in [
        (
            "ui/index.ts",
            "export { Button } from './button.jsx';\nexport * from './widgets';\nexport { helper } from './legacy';\nexport { default as Panel } from './panel';\n",
        ),
        (
            "ui/button.tsx",
            "export function Button() {\n  return null;\n}\n",
        ),
        (
            "ui/widgets/index.tsx",
            "export function Widget() {\n  return null;\n}\n",
        ),
        (
            "ui/legacy/index.js",
            "export function helper() {\n  return 1;\n}\n",
        ),
        (
            "ui/panel.tsx",
            "export function other() {}\nexport default function Panel() {\n  return null;\n}\n",
        ),
    ] {
        f.push((a(p), c.to_string()));
    }
    f
}

#[test]
fn a_card_follows_re_exports_the_way_impact_resolves_them() {
    let fx = fixture("card_resolves_like_impact", &ui(), PROFILE);
    let out = fx.ok(Some("ui"), true, None);
    for (file, name) in [
        ("ui/button.tsx:1-3  function Button()", "Button"),
        ("ui/widgets/index.tsx:1-3  function Widget()", "Widget"),
        ("ui/legacy/index.js:1-3  function helper()", "helper"),
    ] {
        assert!(out.contains(&a(file)), "{name}: {out}");
    }
}

#[test]
fn a_card_shows_a_default_export_re_exported_under_a_name() {
    let fx = fixture("card_default_as", &ui(), PROFILE);
    let out = fx.ok(Some("ui"), true, None);
    assert!(
        out.contains(&format!("{}:2-4  ", a("ui/panel.tsx"))),
        "{out}"
    );
    assert!(!out.contains("other"), "{out}");
}

#[test]
fn a_pack_keeps_the_newest_decisions_that_fit() {
    let fx = cart("pack_newest_decisions");
    for i in 1..=30 {
        note::save(
            &fx.state,
            &fx.c,
            Kind::Decision,
            &format!("Decision {i:02} {}", ["about totals"; 20].join(" ")),
            Some("cart"),
            &[],
            800,
            note::now(),
        )
        .unwrap();
    }
    let out = fx.ok(Some("cart"), false, None);
    assert!(!out.contains(CUT), "{out}");
    let decisions = out
        .split("\n\ndecisions:\n")
        .nth(1)
        .unwrap_or_else(|| panic!("{out}"));
    let lines: Vec<&str> = decisions.lines().collect();
    assert!(lines[0].starts_with("  - Decision 30 "), "{out}");
    let shown = lines.len() - 1;
    assert!(shown > 1 && shown < 30, "{out}");
    assert_eq!(lines[shown], format!("  … {} more", 30 - shown), "{out}");
}

const CUT: &str = "… cut at the budget";

#[test]
fn contract_cards_listed_are_the_ones_served() {
    let fx = cart("contract_cards_listed_are_served");
    for name in ["ok.md", "my card.md", "cart.md", "Loud.MD"] {
        write(&fx.home, &format!("cards/repo/{name}"), "a card\n");
    }
    let list = fx.ok(None, false, None);
    assert!(list.ends_with("\ncontract cards: ok"), "{list}");
    assert_eq!(fx.ok(Some("ok"), true, None), "a card");
    for name in ["my card", "Loud"] {
        assert!(fx.pack(Some(name), true, None).is_err(), "{name}");
    }
}

#[test]
fn a_compact_card_names_a_value_and_a_type_of_one_name_once() {
    let mut files = files();
    files.push((
        a("dup/index.ts"),
        "export const User = { name: 'a long default value for the user object' };\nexport type User = { id: string; name: string; email: string };\n".into(),
    ));
    let fx = fixture("compact_dedup", &files, PROFILE);
    let out = fx.ok(Some("dup"), true, Some(40));
    let hash = fx.hash(&a("dup/index.ts"));
    assert_eq!(
        out,
        format!(
            "card dup\n{}  [{hash}]: User\nopen one with: read <path> <name>",
            a("dup/index.ts")
        )
    );
}

#[test]
fn a_file_every_session_reads_does_not_join_unrelated_groups() {
    let fx = cart("proposals_hub_file");
    let one = [
        a("cart/index.ts"),
        a("catalog/index.ts"),
        a("audit/index.ts"),
    ];
    let two = [
        a("cart/routes/a.ts"),
        a("pricing/price.ts"),
        a("catalog/manifest.ts"),
    ];
    let hub = a("cart/README.md");
    for (sessions, group) in [(["s1", "s2", "s3"], &one), (["s4", "s5", "s6"], &two)] {
        for s in sessions {
            for p in group.iter().chain([&hub]) {
                fx.touch(s, p, "read", 1);
            }
        }
    }
    let out = fx.proposals();
    assert!(out.starts_with("1. 3 files in modules "), "{out}");
    assert!(out.contains("\n2. 3 files in modules "), "{out}");
    assert!(!out.contains("README"), "{out}");
}

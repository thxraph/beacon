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
        let decisions = |m: &str| note::module_decisions(&self.state, &self.c, m);
        let r = Request {
            name: name.map(str::to_string),
            card: Some(card),
            budget,
        };
        let out = pack::pack(&self.store, &self.c, &self.repo, &self.home, &decisions, &r)?;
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
fn a_cut_card_lists_functions_and_classes_then_types_then_constants() {
    let fx = cart("a_cut_card_lists_functions_and_classes_then_types_then_constants");
    let lines = cart_lines(&fx);
    let head = "card cart (domain)  # Shopping cart and totals.";
    let slots = "slots: cart.badge, cart.footer";
    // Room for the functions and classes, the types, and the cut line, but not the constant.
    let shown = [&lines[0], &lines[1], &lines[4], &lines[2], &lines[3]];
    let mut text = head.to_string();
    for l in shown {
        text.push('\n');
        text.push_str(l);
    }
    let budget = tokens(&format!("{text}\n… 1 more left out (budget 999)\n{slots}"));
    let mut want = text.clone();
    want.push_str(&format!("\n… 1 more left out (budget {budget})\n{slots}"));
    assert_eq!(fx.ok(Some("cart"), true, Some(budget)), want);

    // Less room: functions and classes only.
    let budget = tokens(&format!(
        "{head}\n{}\n{}\n{}\n… 3 more left out (budget 99)\n{slots}",
        lines[0], lines[1], lines[4]
    ));
    let out = fx.ok(Some("cart"), true, Some(budget));
    assert_eq!(
        out,
        format!(
            "{head}\n{}\n{}\n{}\n… 3 more left out (budget {budget})\n{slots}",
            lines[0], lines[1], lines[4]
        )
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
    assert!(
        list.ends_with("\ncontract cards: billing, cart, long"),
        "{list}"
    );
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
    let last = surface.lines().last().unwrap();
    let shown = surface.lines().count() - 2;
    assert_eq!(
        last,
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
    for budget in [300, 250, 200, 150, 100, 40] {
        let out = fx.ok(Some("cart"), false, Some(budget));
        assert!(out.starts_with(head), "{out}");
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

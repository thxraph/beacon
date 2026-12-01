//! Profiles and modules: lookup, the three adapters, `locate --module`, picked modules,
//! exclusions and budgets in-process; then through the daemon and the CLI. Everything runs on
//! throwaway git repos with synthetic files and a temp Beacon home.

use crate::common;

use beacon::git::{self, Checkout};
use beacon::locate::{Kind, Query, locate};
use beacon::modules::{Module, read_manifest, summary};
use beacon::profile::{self, Repo};
use beacon::read::{Target, read};
use beacon::store::{self, Store};
use common::{Guard, git, stdout, write};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// A fresh folder holding `repo/` (with `files` committed) and `home/`.
fn setup(name: &str, files: &[(&str, &str)]) -> (PathBuf, PathBuf, PathBuf) {
    let (dir, repo) = common::repo("profile", name);
    for (path, content) in files {
        write(&repo, path, content);
    }
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "one"]);
    let home = dir.join("home");
    std::fs::create_dir_all(&home).unwrap();
    (dir, repo, home)
}

/// Syncs and indexes the worktree as the daemon does, skipping what the profile never
/// indexes, and loads its profile and modules.
fn refresh(store: &mut Store, home: &Path, root: &Path) -> (Checkout, Repo) {
    let c = git::discover(root).unwrap();
    store::sync(store, &c).unwrap();
    let loaded = profile::find(home, &c).unwrap();
    let never = |p: &str| loaded.as_ref().is_some_and(|l| l.never_indexed(p));
    beacon::index::index_worktree_except(store, &c, &never).unwrap();
    let repo = Repo::load(home, store, &c).unwrap();
    (c, repo)
}

fn open(home: &Path) -> Store {
    Store::open(&home.join("index.db")).unwrap()
}

fn query(text: &str) -> Query {
    Query {
        text: text.to_string(),
        ..Query::default()
    }
}

fn in_module(text: &str, module: &str) -> Query {
    Query {
        module: Some(module.to_string()),
        ..query(text)
    }
}

fn file_name(l: &profile::Loaded) -> String {
    l.file.file_name().unwrap().to_string_lossy().into_owned()
}

// --- Lookup ---

#[test]
fn lookup_order_path_then_folder_name_then_in_repo_then_none() {
    let (_dir, repo, home) = setup("lookup", &[("src/a.ts", "export const a = 1;\n")]);
    let c = git::discover(&repo).unwrap();
    assert!(profile::find(&home, &c).unwrap().is_none());

    write(&repo, ".beacon.toml", "[repo]\nname = \"local\"\n");
    let found = profile::find(&home, &c).unwrap().unwrap();
    assert_eq!(file_name(&found), ".beacon.toml");

    // The folder holding `.git` is named `repo`.
    write(&home, "profiles/repo.toml", "[repo]\nname = \"by-name\"\n");
    let found = profile::find(&home, &c).unwrap().unwrap();
    assert_eq!(found.profile.repo.name.as_deref(), Some("by-name"));

    // A path wins, compared ignoring case, separators and a trailing `/`.
    let path = format!("{}/", c.common_dir.to_uppercase().replace('/', "\\"));
    write(
        &home,
        "profiles/zzz.toml",
        &format!("[repo]\nname = \"by-path\"\npath = {path:?}\n"),
    );
    let found = profile::find(&home, &c).unwrap().unwrap();
    assert_eq!(found.profile.repo.name.as_deref(), Some("by-path"));

    // A profile named after the folder but with another path does not apply.
    std::fs::remove_file(home.join("profiles/zzz.toml")).unwrap();
    write(
        &home,
        "profiles/repo.toml",
        "[repo]\nname = \"elsewhere\"\npath = \"/somewhere/else/.git\"\n",
    );
    let found = profile::find(&home, &c).unwrap().unwrap();
    assert_eq!(file_name(&found), ".beacon.toml");
}

#[test]
fn an_unknown_key_is_an_error_naming_it_and_the_file() {
    let (_dir, repo, home) = setup("unknown", &[("src/a.ts", "export const a = 1;\n")]);
    let c = git::discover(&repo).unwrap();
    write(
        &repo,
        ".beacon.toml",
        "[modules]\nadapter = \"directory\"\nbogus = 1\n",
    );
    let err = format!("{:#}", profile::find(&home, &c).unwrap_err());
    assert!(err.contains("bogus"), "{err}");
    assert!(err.contains(".beacon.toml"), "{err}");
    write(&repo, ".beacon.toml", "[nonsense]\n");
    let err = format!("{:#}", profile::find(&home, &c).unwrap_err());
    assert!(err.contains("nonsense"), "{err}");
}

/// Decision 0023 (2026-11-24): a folder is covered by `never_index` when a pattern `<glob>/**`
/// has a `<glob>` matching it or a folder above it; a pattern for some files covers no folder.
#[test]
fn never_index_covers_a_folder_through_a_pattern_ending_in_two_stars() {
    let l = profile::from_text(
        Path::new("p.toml"),
        "[exclude]\nnever_index = [\"big/**\", \"**/cache/**\", \"[[]id]/**\", \"*.pem\", \"src/*.gen/**\"]\n",
    )
    .unwrap();
    for covered in [
        "big",
        "big/x/y",
        "cache",
        "a/b/cache",
        "a/cache/z",
        "[id]",
        "src/a.gen",
    ] {
        assert!(l.never_covers(covered), "{covered}");
    }
    for not in ["bigger", "a", "x.pem", "id", "src", "src/a/b.gen"] {
        assert!(!l.never_covers(not), "{not}");
    }
    let all = profile::from_text(Path::new("p.toml"), "[exclude]\nnever_index = [\"**\"]\n");
    assert!(all.unwrap().never_covers("any/folder"));
}

/// Decision 0048, "The switch": `[hooks] read_gate` is a boolean; any other value is an error
/// naming the key and the file, as other bad values are.
#[test]
fn the_read_gate_key_is_a_boolean() {
    let (_dir, repo, home) = setup("read-gate", &[("src/a.ts", "export const a = 1;\n")]);
    let c = git::discover(&repo).unwrap();
    write(&repo, ".beacon.toml", "[hooks]\nread_gate = false\n");
    let p = profile::find(&home, &c).unwrap().unwrap().profile;
    assert_eq!(p.hooks.read_gate, Some(false));
    write(&repo, ".beacon.toml", "[budgets]\nanswer = 900\n");
    let p = profile::find(&home, &c).unwrap().unwrap().profile;
    assert_eq!(p.hooks.read_gate, None);
    write(&repo, ".beacon.toml", "[hooks]\nread_gate = \"off\"\n");
    let err = format!("{:#}", profile::find(&home, &c).unwrap_err());
    assert!(err.contains("read_gate"), "{err}");
    assert!(err.contains(".beacon.toml"), "{err}");
    write(&repo, ".beacon.toml", "[hooks]\ngate = true\n");
    let err = format!("{:#}", profile::find(&home, &c).unwrap_err());
    assert!(err.contains("gate"), "{err}");
}

#[test]
fn every_key_of_the_full_example_parses() {
    let (_dir, repo, home) = setup("full", &[("src/a.ts", "export const a = 1;\n")]);
    let c = git::discover(&repo).unwrap();
    write(
        &home,
        "profiles/shop.toml",
        &format!(
            r#"[repo]
name = "shop"
path = "{}"
default_branch = "main"

[exclude]
search = ["**/*.min.*", "vendor/**"]
never_index = [".env*", "**/*.pem", "**/secrets/**"]

[modules]
adapter = "manifest"
roots = ["apps/api/src/modules/*", "apps/web/src/modules/*"]
tests = ["tests/{{module}}/**"]
manifest = "manifest.ts"

[schema]
source = "docs/schema.sql"

[tests]
pattern = ["**/*.test.*"]
command = "pnpm exec vitest run {{files}}"

[budgets]
answer = 800
pack = 1500
card = 400
"#,
            c.common_dir
        ),
    );
    let p = profile::find(&home, &c).unwrap().unwrap().profile;
    assert_eq!(p.repo.default_branch.as_deref(), Some("main"));
    assert_eq!(p.modules.tests, ["tests/{module}/**"]);
    assert_eq!(p.schema.source.as_deref(), Some("docs/schema.sql"));
    assert_eq!(
        p.tests.command.as_deref(),
        Some("pnpm exec vitest run {files}")
    );
    assert_eq!(p.budgets.card, Some(400));
}

// --- Adapters ---

const CART_MANIFEST: &str = r#"/**
 * Shopping cart and totals. Kept in memory per session.
 */
import { defineModule } from "../define";

const helper = 1;

export default defineModule({
  kind: "domain",
  requires: ["catalog", { module: "pricing", reason: "prices" }],
  uses: [{ module: "audit" }],
  routes: ["/cart"],
});

export const extra = helper;
"#;

/// A repo laid out for the manifest and directory adapters.
const MODULAR: &[(&str, &str)] = &[
    ("apps/api/src/modules/cart/manifest.ts", CART_MANIFEST),
    (
        "apps/api/src/modules/cart/cart.ts",
        "export function addToCart() {}\nexport function cartTotal() {}\n",
    ),
    (
        "apps/web/src/modules/cart/CartView.tsx",
        "export function CartView() { return null; }\n",
    ),
    (
        "apps/api/src/modules/catalog/manifest.ts",
        "export default { kind: 'domain', requires: [] };\n",
    ),
    (
        "apps/api/src/modules/catalog/index.ts",
        "// generated header\n/* Product catalog: items and prices. */\nexport * from \"./catalog\";\n",
    ),
    (
        "apps/api/src/modules/catalog/catalog.ts",
        "export function listItems() {}\n",
    ),
    (
        "apps/api/src/modules/pricing/manifest.ts",
        "export const manifest = { kind: \"domain\" };\n",
    ),
    (
        "apps/api/src/modules/pricing/price.ts",
        "export function priceOf() {}\n",
    ),
    (
        "apps/api/src/modules/audit/audit.ts",
        "export function auditLog() {}\n",
    ),
    (
        "apps/api/src/modules/command_center/view.ts",
        "export function showPanel() {}\n",
    ),
    (
        "tests/cart/cart.test.ts",
        "test(\"cart total\", () => {});\n",
    ),
    ("src/lib/util.ts", "export function cartHelper() {}\n"),
];

const MANIFEST_PROFILE: &str = r#"[modules]
adapter = "manifest"
roots = ["apps/api/src/modules/*", "apps/web/src/modules/*"]
tests = ["tests/{module}/**"]
manifest = "manifest.ts"
"#;

fn module<'a>(repo: &'a Repo, name: &str) -> &'a Module {
    repo.modules.iter().find(|m| m.name == name).unwrap()
}

fn names(repo: &Repo) -> Vec<&str> {
    repo.modules.iter().map(|m| m.name.as_str()).collect()
}

#[test]
fn manifest_adapter() {
    let (_dir, root, home) = setup("manifest", MODULAR);
    write(&root, ".beacon.toml", MANIFEST_PROFILE);
    let mut store = open(&home);
    let (_c, repo) = refresh(&mut store, &home, &root);
    assert_eq!(
        names(&repo),
        ["audit", "cart", "catalog", "command_center", "pricing"]
    );
    assert_eq!(
        module(&repo, "cart"),
        &Module {
            name: "cart".into(),
            kind: Some("domain".into()),
            summary: Some("Shopping cart and totals.".into()),
            requires: vec!["catalog".into(), "pricing".into()],
            uses: vec!["audit".into()],
            members: vec![
                "apps/api/src/modules/cart/".into(),
                "apps/web/src/modules/cart/".into(),
                "tests/cart/cart.test.ts".into(),
            ],
        }
    );
    let catalog = module(&repo, "catalog");
    assert_eq!(catalog.kind.as_deref(), Some("domain"));
    assert!(catalog.requires.is_empty());
    assert_eq!(
        catalog.summary.as_deref(),
        Some("Product catalog: items and prices.")
    );
    // A manifest of the wrong shape and a folder with none contribute nothing.
    for name in ["pricing", "audit"] {
        let m = module(&repo, name);
        assert_eq!((&m.kind, &m.summary), (&None, &None), "{name}");
        assert!(m.requires.is_empty() && m.uses.is_empty(), "{name}");
    }
    assert_eq!(
        repo.module_of("apps/web/src/modules/cart/CartView.tsx")
            .unwrap()
            .name,
        "cart"
    );
    assert!(repo.module_of("src/lib/util.ts").is_none());
}

#[test]
fn manifest_shapes() {
    let m = read_manifest(
        "m.ts",
        "export default { kind: \"ui\", requires: [\"a\", { module: 'b' }, 3, { name: 'c' }], uses: 'x' };",
    );
    assert_eq!(m.kind.as_deref(), Some("ui"));
    assert_eq!(m.requires, ["a", "b"]);
    assert!(m.uses.is_empty());
    let m = read_manifest(
        "m.ts",
        "export default make({ 'kind': `tpl`, uses: [\"z\"] });",
    );
    assert_eq!((m.kind, m.uses), (None, vec!["z".to_string()]));
    assert_eq!(
        read_manifest("m.ts", "const x = { kind: 'a' };\nexport { x };"),
        Default::default()
    );
    assert_eq!(
        read_manifest("m.ts", "export default 42;"),
        Default::default()
    );
    assert_eq!(
        summary("/** First line\n * goes on. Second. */"),
        Some("First line goes on.".into())
    );
    assert_eq!(summary("export const a = 1; /* late */"), None);
    let long = format!("/* {} */", "word ".repeat(60));
    assert_eq!(summary(&long).unwrap().chars().count(), 160);
}

#[test]
fn directory_adapter() {
    let (_dir, root, home) = setup("directory", MODULAR);
    write(
        &root,
        ".beacon.toml",
        "[modules]\nadapter = \"directory\"\nroots = [\"apps/*/src/modules/*\"]\n",
    );
    let mut store = open(&home);
    let (_c, repo) = refresh(&mut store, &home, &root);
    assert_eq!(
        names(&repo),
        ["audit", "cart", "catalog", "command_center", "pricing"]
    );
    let cart = module(&repo, "cart");
    assert_eq!(
        cart.members,
        ["apps/api/src/modules/cart/", "apps/web/src/modules/cart/"]
    );
    assert_eq!((&cart.kind, &cart.summary), (&None, &None));
    assert!(cart.requires.is_empty());
    assert!(repo.module_of("tests/cart/cart.test.ts").is_none());
}

const WORKSPACE: &[(&str, &str)] = &[
    (
        "pnpm-workspace.yaml",
        "# workspace\npackages:\n  - 'apps/*'\n  - \"packages/*\" # libraries\n  - '!packages/skip'\ncatalog:\n  - react\n",
    ),
    (
        "apps/web/package.json",
        r#"{"name": "@shop/web", "description": "The storefront.",
            "dependencies": {"@shop/ui": "workspace:*", "react": "18"},
            "devDependencies": {"@shop/tools": "*"}}"#,
    ),
    (
        "apps/web/src/title.ts",
        "export function storefrontTitle(a: number) {}\n",
    ),
    ("packages/ui/package.json", r#"{"name": "@shop/ui"}"#),
    ("packages/ui/src/button.ts", "export function button() {}\n"),
    (
        "packages/tools/package.json",
        r#"{"name": "@shop/tools", "peerDependencies": {"@shop/ui": "*"}}"#,
    ),
    ("packages/skip/package.json", r#"{"name": "@shop/skip"}"#),
    ("apps/nopkg/x.ts", "export const x = 1;\n"),
    ("lib/title.ts", "export function storefrontTitle() {}\n"),
];

#[test]
fn workspaces_adapter_from_pnpm() {
    let (_dir, root, home) = setup("pnpm", WORKSPACE);
    write(
        &root,
        ".beacon.toml",
        "[modules]\nadapter = \"workspaces\"\n",
    );
    let mut store = open(&home);
    let (_c, repo) = refresh(&mut store, &home, &root);
    assert_eq!(names(&repo), ["@shop/tools", "@shop/ui", "@shop/web"]);
    assert_eq!(
        module(&repo, "@shop/web"),
        &Module {
            name: "@shop/web".into(),
            kind: None,
            summary: Some("The storefront.".into()),
            requires: vec!["@shop/ui".into()],
            uses: vec!["@shop/tools".into()],
            members: vec!["apps/web/".into()],
        }
    );
    assert_eq!(module(&repo, "@shop/tools").uses, ["@shop/ui"]);
}

#[test]
fn workspaces_adapter_from_package_json() {
    let (_dir, root, home) = setup(
        "npm",
        &[
            (
                "package.json",
                r#"{"name": "root", "workspaces": {"packages": ["libs/*"]}}"#,
            ),
            ("libs/core/package.json", r#"{"name": "core"}"#),
            (
                "libs/app/package.json",
                r#"{"name": "app", "dependencies": {"core": "1"}}"#,
            ),
        ],
    );
    write(
        &root,
        ".beacon.toml",
        "[modules]\nadapter = \"workspaces\"\n",
    );
    let mut store = open(&home);
    let (_c, repo) = refresh(&mut store, &home, &root);
    assert_eq!(names(&repo), ["app", "core"]);
    assert_eq!(module(&repo, "app").requires, ["core"]);
}

// --- What uses them ---

#[test]
fn locate_inside_a_module() {
    let (_dir, root, home) = setup("in-module", MODULAR);
    write(&root, ".beacon.toml", MANIFEST_PROFILE);
    let mut store = open(&home);
    let (c, repo) = refresh(&mut store, &home, &root);
    let all = locate(&store, &c, &repo, &query("cart")).unwrap();
    assert!(all.contains("src/lib/util.ts"), "{all}");
    let inside = locate(&store, &c, &repo, &in_module("cart", "cart")).unwrap();
    assert!(!inside.starts_with("modules:"), "{inside}");
    assert!(
        inside
            .lines()
            .all(|l| l.starts_with("apps/api/src/modules/cart/")
                || l.starts_with("apps/web/src/modules/cart/")),
        "{inside}"
    );
    assert!(inside.contains("cartTotal"), "{inside}");
    let tests = Query {
        kind: Some(Kind::Tests),
        ..in_module("cart", "cart")
    };
    let tests = locate(&store, &c, &repo, &tests).unwrap();
    assert!(tests.starts_with("tests/cart/cart.test.ts:"), "{tests}");
    // A file under no module is never returned with --module.
    let none = locate(&store, &c, &repo, &in_module("cartHelper", "catalog")).unwrap();
    assert_eq!(none, "nothing found for \"cartHelper\"");
    // An unknown name answers for the whole repo, saying so (decision 0045).
    let out = locate(&store, &c, &repo, &in_module("cart", "nope")).unwrap();
    assert_eq!(
        out.lines().next().unwrap(),
        "no module named nope; answered for the whole repo (modules: audit, cart, catalog, command_center, pricing)"
    );
}

#[test]
fn picked_modules_get_a_header_and_rise() {
    let (_dir, root, home) = setup("picked", WORKSPACE);
    let mut store = open(&home);
    let (c, plain) = refresh(&mut store, &home, &root);
    let before = locate(&store, &c, &plain, &query("storefront")).unwrap();
    assert!(before.starts_with("lib/title.ts:1-1"), "{before}");

    write(
        &root,
        ".beacon.toml",
        "[modules]\nadapter = \"workspaces\"\n",
    );
    let (c, repo) = refresh(&mut store, &home, &root);
    let after = locate(&store, &c, &repo, &query("storefront")).unwrap();
    let lines: Vec<&str> = after.lines().collect();
    assert_eq!(lines[0], "modules: @shop/web", "{after}");
    assert!(lines[1].starts_with("apps/web/src/title.ts:1-1"), "{after}");
    assert!(lines[2].starts_with("lib/title.ts:1-1"), "{after}");
}

#[test]
fn two_words_pick_a_module_named_with_an_underscore() {
    let (_dir, root, home) = setup("two-words", MODULAR);
    write(&root, ".beacon.toml", MANIFEST_PROFILE);
    let mut store = open(&home);
    let (c, repo) = refresh(&mut store, &home, &root);
    let out = locate(&store, &c, &repo, &query("command center panel")).unwrap();
    assert!(out.starts_with("modules: command_center\n"), "{out}");
    let out = locate(&store, &c, &repo, &query("listItems")).unwrap();
    assert!(!out.starts_with("modules:"), "{out}");
}

#[test]
fn a_repo_without_modules_answers_as_before() {
    let (_dir, root, home) = setup("plain", MODULAR);
    let mut store = open(&home);
    let (c, _) = refresh(&mut store, &home, &root);
    let before = locate(&store, &c, &Repo::default(), &query("cart command")).unwrap();
    write(&root, ".beacon.toml", "[repo]\nname = \"plain\"\n");
    let (c, repo) = refresh(&mut store, &home, &root);
    assert!(repo.modules.is_empty());
    assert_eq!(
        locate(&store, &c, &repo, &query("cart command")).unwrap(),
        before
    );
    let out = locate(&store, &c, &repo, &in_module("cart", "cart")).unwrap();
    assert_eq!(
        out.lines().next().unwrap(),
        "this repo has no modules (no profile with a module adapter); answered for the whole repo"
    );
}

#[test]
fn exclusions() {
    let (_dir, root, home) = setup(
        "exclude",
        &[
            ("src/app.ts", "export function appMain() {}\n"),
            ("vendor/lib.ts", "export function vendorThing() {}\n"),
            ("src/secrets/keys.ts", "export function secretKey() {}\n"),
        ],
    );
    write(&root, ".env.local", "TOKEN=1\n");
    write(
        &root,
        ".beacon.toml",
        "[exclude]\nsearch = [\"vendor/**\"]\nnever_index = [\".env*\", \"**/secrets/**\"]\n",
    );
    let mut store = open(&home);
    let (c, repo) = refresh(&mut store, &home, &root);

    assert_eq!(
        locate(&store, &c, &repo, &query("vendorThing")).unwrap(),
        "nothing found for \"vendorThing\""
    );
    let target = |t: &str| Target {
        target: t.to_string(),
        ..Target::default()
    };
    let vendor = read(&store, &c, &repo, &target("vendor/lib.ts:1-1")).unwrap();
    assert!(
        vendor.ends_with("export function vendorThing() {}"),
        "{vendor}"
    );

    assert_eq!(
        locate(&store, &c, &repo, &query("secretKey")).unwrap(),
        "nothing found for \"secretKey\""
    );
    let id = store.worktree_id(&c.root).unwrap().unwrap();
    let secret = store::files(&store, id)
        .unwrap()
        .into_iter()
        .find(|f| f.path == "src/secrets/keys.ts")
        .unwrap();
    assert!(!secret.indexed);
    assert!(
        store::symbols_of(&store, secret.blob_id)
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        read(&store, &c, &repo, &target("src/secrets/keys.ts:1-1"))
            .unwrap_err()
            .to_string(),
        "src/secrets/keys.ts is excluded by the profile"
    );
    let by_symbol = Target {
        symbol: Some("secretKey".into()),
        ..target("src/secrets/keys.ts")
    };
    assert_eq!(
        read(&store, &c, &repo, &by_symbol).unwrap_err().to_string(),
        "src/secrets/keys.ts is excluded by the profile"
    );
    assert_eq!(
        read(&store, &c, &repo, &target(".env.local:1-1"))
            .unwrap_err()
            .to_string(),
        ".env.local is excluded by the profile"
    );
}

#[test]
fn the_answer_budget_is_the_default_cut() {
    let src: String = (0..60)
        .map(|i| format!("export const item{i} = {i};\n"))
        .collect();
    let (_dir, root, home) = setup("budget", &[("src/items.ts", &src)]);
    write(&root, ".beacon.toml", "[budgets]\nanswer = 40\n");
    let mut store = open(&home);
    let (c, repo) = refresh(&mut store, &home, &root);
    let out = locate(&store, &c, &repo, &query("item")).unwrap();
    assert!(out.ends_with("(budget 40)"), "{out}");
    let read_out = read(
        &store,
        &c,
        &repo,
        &Target {
            target: "src/items.ts:1-60".into(),
            ..Target::default()
        },
    )
    .unwrap();
    assert!(read_out.lines().count() < 20, "{read_out}");
    let given = Query {
        budget: Some(5000),
        ..query("item")
    };
    assert!(
        !locate(&store, &c, &repo, &given)
            .unwrap()
            .contains("(budget")
    );
}

// --- Through the daemon ---

fn beacon(dir: &Path, home: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_beacon"))
        .args(args)
        .current_dir(dir)
        .env("BEACON_HOME", home)
        .env("BEACON_REFRESH_MS", "0")
        .output()
        .unwrap()
}

fn status_line(repo: &Path, home: &Path, key: &str) -> String {
    let status = stdout(&beacon(repo, home, &["status"]));
    status
        .lines()
        .find_map(|l| l.strip_prefix(key))
        .unwrap_or_else(|| panic!("no {key} in {status}"))
        .to_string()
}

#[test]
fn the_daemon_follows_profile_edits() {
    let (_dir, root, home) = setup("daemon", MODULAR);
    let _guard = Guard(home.clone());
    stdout(&beacon(&root, &home, &["index"]));
    assert_eq!(status_line(&root, &home, "profile: "), "none");
    assert_eq!(status_line(&root, &home, "modules: "), "none");

    let file = home.join("profiles").join("repo.toml");
    write(
        &home,
        "profiles/repo.toml",
        "[modules]\nadapter = \"directory\"\nroots = [\"apps/web/src/modules/*\"]\n",
    );
    assert_eq!(
        status_line(&root, &home, "profile: "),
        file.display().to_string()
    );
    assert_eq!(status_line(&root, &home, "modules: "), "1 (directory)");

    write(
        &home,
        "profiles/repo.toml",
        "[modules]\nadapter = \"directory\"\nroots = [\"apps/*/src/modules/*\"]\n",
    );
    assert_eq!(status_line(&root, &home, "modules: "), "5 (directory)");
    let out = stdout(&beacon(
        &root,
        &home,
        &["locate", "cart", "--module", "cart"],
    ));
    assert!(out.lines().all(|l| l.starts_with("apps/")), "{out}");

    write(
        &home,
        "profiles/repo.toml",
        "[modules]\nadapter = \"folders\"\n",
    );
    let out = beacon(&root, &home, &["locate", "cart"]);
    assert_eq!(out.status.code(), Some(1));
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        err.contains("folders") && err.contains("repo.toml"),
        "{err}"
    );
    assert_eq!(
        beacon(&root, &home, &["status"]).status.code(),
        Some(1),
        "status fails too"
    );

    std::fs::remove_file(&file).unwrap();
    assert_eq!(status_line(&root, &home, "profile: "), "none");
}

#[test]
fn pack_lists_the_modules() {
    let (_dir, root, home) = setup("pack", MODULAR);
    let _guard = Guard(home.clone());
    let out = beacon(&root, &home, &["pack"]);
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(
        String::from_utf8_lossy(&out.stderr).trim(),
        "beacon pack: this repo has no modules (no profile with a module adapter)"
    );
    write(&root, ".beacon.toml", MANIFEST_PROFILE);
    assert_eq!(
        stdout(&beacon(&root, &home, &["pack"])),
        "audit  1 files\n\
         cart  domain  requires: catalog, pricing  uses: audit  4 files  # Shopping cart and totals.\n\
         catalog  domain  3 files  # Product catalog: items and prices.\n\
         command_center  1 files\n\
         pricing  2 files\n"
    );
    let out = stdout(&beacon(&root, &home, &["pack", "cart"]));
    assert!(out.starts_with("module cart (domain)"), "{out}");
}

/// The per-view owner table gives every path the module the member scan gives it.
#[test]
fn the_owner_table_agrees_with_the_member_scan() {
    use beacon::modules::{Module, module_of, owners};
    let module = |name: &str, members: &[&str]| Module {
        name: name.into(),
        members: members.iter().map(|s| s.to_string()).collect(),
        ..Default::default()
    };
    let modules = vec![
        module("cart", &["src/cart/", "tests/cart.test.ts"]),
        module("pay", &["src/cart/pay/", "src/pay/"]),
    ];
    let paths = [
        "src/cart/a.ts",
        "src/cart/pay/b.ts",
        "src/pay/c.ts",
        "tests/cart.test.ts",
        "src/other.ts",
    ];
    let table = owners(&modules, paths.iter().copied());
    for p in paths {
        assert_eq!(
            table[p].map(|i| &modules[i].name),
            module_of(&modules, p).map(|m| &m.name),
            "{p}"
        );
    }
    assert_eq!(table["src/cart/pay/b.ts"], Some(1));
    assert_eq!(table["src/other.ts"], None);
}

#[test]
fn a_manifest_string_cut_inside_a_character_does_not_panic() {
    // No closing quote: the string node ends at the line's end, here right after `é`.
    let m = read_manifest("m.ts", "export default { kind: \"é\n, uses: [\"é\n] };");
    assert!(m.requires.is_empty());
}

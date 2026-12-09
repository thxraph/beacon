//! `impact`: specifier resolution, the import graph, the answer for a file and for a symbol,
//! the budget cut; then through the daemon and the CLI. Everything runs on throwaway git repos
//! with synthetic TypeScript and a temp Beacon home.

use crate::common;

use beacon::git::{self, Checkout};
use beacon::impact::{Graph, Target, impact, resolve};
use beacon::ops::Ops;
use beacon::profile::Repo;
use beacon::store::{self, Store};
use beacon::symgraph::SymbolGraph;
use common::{Guard, git, stdout, write};
use serde_json::json;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::Instant;

/// A fresh folder holding `repo/` (with `files` committed) and `home/`.
fn setup(name: &str, files: &[(&str, &str)]) -> (PathBuf, PathBuf, PathBuf) {
    let (dir, repo) = common::repo("impact", name);
    for (path, content) in files {
        write(&repo, path, content);
    }
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "one"]);
    let home = dir.join("home");
    std::fs::create_dir_all(&home).unwrap();
    (dir, repo, home)
}

/// Syncs and indexes the worktree, loads its profile and modules, and builds its graph.
fn refresh(store: &mut Store, home: &Path, root: &Path) -> (Checkout, Repo, Graph) {
    let c = git::discover(root).unwrap();
    store::sync(store, &c).unwrap();
    beacon::index::index_worktree(store, &c).unwrap();
    let repo = Repo::load(home, store, &c).unwrap();
    let graph = Graph::build(store, &c).unwrap();
    (c, repo, graph)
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

const UTIL: &str = "export function helper(): number {\n  return 1;\n}\n";

/// The files of the main fixture: a workspace, every relative form, and three kinds of test.
fn project() -> Vec<(&'static str, &'static str)> {
    vec![
        ("pnpm-workspace.yaml", "packages:\n  - 'packages/*'\n"),
        (
            "packages/shared/package.json",
            "{\"name\": \"@acme/shared\"}\n",
        ),
        ("packages/shared/src/index.ts", "export const shared = 1;\n"),
        (
            "packages/shared-extra/package.json",
            "{\"name\": \"@acme/shared-extra\"}\n",
        ),
        (
            "packages/shared-extra/index.ts",
            "export const extra = 1;\n",
        ),
        (
            "apps/web/main.ts",
            "import { shared } from '@acme/shared';\nexport const m = shared;\n",
        ),
        (
            "apps/web/sub.ts",
            "import { thing } from '@acme/shared/sub/thing';\nexport const s = thing;\n",
        ),
        ("src/lib/util.ts", UTIL),
        ("src/lib/index.ts", "export * from './util';\n"),
        (
            "src/a.ts",
            "import { helper } from './lib/util.js';\nexport const a = helper();\n",
        ),
        (
            "src/b.ts",
            "import { helper } from './lib/util';\nexport const b = helper();\n",
        ),
        (
            "src/c.ts",
            "import * as lib from './lib';\nexport const c = lib;\n",
        ),
        (
            "src/deep/d.ts",
            "import { helper } from '../lib/util';\nexport const d = helper();\n",
        ),
        ("src/deep/other.test.ts", "test('other', () => {});\n"),
        (
            "src/e.ts",
            "import _ from 'lodash';\nimport { gone } from './missing';\nimport { d } from './deep/d';\nexport const e = [_, gone, d];\n",
        ),
        ("src/lib/util.spec.ts", "test('spec', () => {});\n"),
        (
            "src/lib/util.test.ts",
            "import { helper } from './util';\ntest('u', () => helper());\n",
        ),
        (
            "src/lib/helper-usage.test.ts",
            "import { helper } from './util';\ntest('h', () => helper());\n",
        ),
        (
            "tests/a.test.ts",
            "import { a } from '../src/a';\ntest('a', () => a);\n",
        ),
        (
            "tests/c.test.ts",
            "import { c } from '../src/c';\ntest('c', () => c);\n",
        ),
    ]
}

const PROFILE: &str = "[modules]\nadapter = \"directory\"\nroots = [\"src/*\"]\n\n[tests]\ncommand = \"pnpm exec vitest run {files}\"\n";

// --- Resolution ---

#[test]
fn resolution_of_each_specifier_form() {
    let paths: HashSet<&str> = [
        "src/lib/util.ts",
        "src/lib/view.tsx",
        "src/lib/index.ts",
        "src/old.js",
        "src/m.mjs",
        "packages/shared/src/index.ts",
    ]
    .into_iter()
    .collect();
    let entries: HashMap<String, String> = [(
        "@acme/shared".to_string(),
        "packages/shared/src/index.ts".to_string(),
    )]
    .into_iter()
    .collect();
    let r = |from: &str, spec: &str| {
        resolve(from, spec, &paths, &entries, &mut String::new()).map(str::to_string)
    };
    assert_eq!(
        r("src/a.ts", "./lib/util.js").as_deref(),
        Some("src/lib/util.ts")
    );
    assert_eq!(
        r("src/a.ts", "./lib/view.jsx").as_deref(),
        Some("src/lib/view.tsx")
    );
    assert_eq!(
        r("src/a.ts", "./lib/view.js").as_deref(),
        Some("src/lib/view.tsx")
    );
    assert_eq!(
        r("src/a.ts", "./lib/util").as_deref(),
        Some("src/lib/util.ts")
    );
    assert_eq!(r("src/a.ts", "./old.js").as_deref(), Some("src/old.js"));
    assert_eq!(r("src/a.ts", "./m").as_deref(), Some("src/m.mjs"));
    assert_eq!(r("src/a.ts", "./lib").as_deref(), Some("src/lib/index.ts"));
    assert_eq!(
        r("src/lib/util.ts", ".").as_deref(),
        Some("src/lib/index.ts")
    );
    assert_eq!(
        r("src/x/y/z.ts", "../../lib/util").as_deref(),
        Some("src/lib/util.ts")
    );
    assert_eq!(r("src/a.ts", "../../outside"), None);
    assert_eq!(
        r("apps/w.ts", "@acme/shared").as_deref(),
        Some("packages/shared/src/index.ts")
    );
    assert_eq!(
        r("apps/w.ts", "@acme/shared/deep/path").as_deref(),
        Some("packages/shared/src/index.ts")
    );
    assert_eq!(r("apps/w.ts", "@acme/shared-extra"), None);
    assert_eq!(r("src/a.ts", "lodash"), None);
    assert_eq!(r("src/a.ts", "@/lib/util"), None);
    assert_eq!(r("src/a.ts", "./missing"), None);
}

/// Fourth audit L1: under `moduleResolution: node16` an `.mts` file is imported as `.mjs` and
/// a `.cts` file as `.cjs`, as a `.ts` file is imported as `.js`.
#[test]
fn mjs_and_cjs_specifiers_resolve_to_mts_and_cts_files() {
    let paths: HashSet<&str> = ["src/b.mts", "src/c.cts", "src/plain.mjs"]
        .into_iter()
        .collect();
    let entries = HashMap::new();
    let r = |spec: &str| {
        resolve("src/a.mts", spec, &paths, &entries, &mut String::new()).map(str::to_string)
    };
    assert_eq!(r("./b.mjs").as_deref(), Some("src/b.mts"));
    assert_eq!(r("./c.cjs").as_deref(), Some("src/c.cts"));
    assert_eq!(r("./b.mts").as_deref(), Some("src/b.mts"));
    assert_eq!(r("./plain.mjs").as_deref(), Some("src/plain.mjs"));
    assert_eq!(r("./c.mjs"), None);

    // Through the graph: the importer is seen.
    let (_dir, repo, home) = setup(
        "mts",
        &[
            ("src/b.mts", UTIL),
            (
                "src/a.mts",
                "import { helper } from './b.mjs';\nexport const a = helper();\n",
            ),
            ("src/c.cts", UTIL),
            (
                "src/d.cts",
                "import { helper } from './c.cjs';\nexport const d = helper();\n",
            ),
        ],
    );
    let mut store = open(&home);
    let (_, _, graph) = refresh(&mut store, &home, &repo);
    assert_eq!(graph.importers("src/b.mts"), ["src/a.mts"]);
    assert_eq!(graph.importers("src/c.cts"), ["src/d.cts"]);
}

#[test]
fn a_sub_path_of_a_workspace_package_resolves_inside_its_folder() {
    let paths: HashSet<&str> = [
        "packages/shared/src/index.ts",
        "packages/shared/src/deep.ts",
        "packages/shared/src/util/index.ts",
        "packages/shared/both.ts",
        "packages/shared/src/both.ts",
        "packages/flat/index.js",
        "packages/flat/lib/x.js",
    ]
    .into_iter()
    .collect();
    let entries: HashMap<String, String> = [
        ("@acme/shared", "packages/shared/src/index.ts"),
        ("flat", "packages/flat/index.js"),
    ]
    .into_iter()
    .map(|(a, b)| (a.to_string(), b.to_string()))
    .collect();
    let r = |spec: &str| {
        resolve("apps/w.ts", spec, &paths, &entries, &mut String::new()).map(str::to_string)
    };
    assert_eq!(
        r("@acme/shared/src/deep").as_deref(),
        Some("packages/shared/src/deep.ts")
    );
    assert_eq!(
        r("@acme/shared/src/deep.js").as_deref(),
        Some("packages/shared/src/deep.ts")
    );
    assert_eq!(
        r("@acme/shared/src/util").as_deref(),
        Some("packages/shared/src/util/index.ts")
    );
    assert_eq!(r("flat/lib/x").as_deref(), Some("packages/flat/lib/x.js"));
    // Not in the package's folder: under its `src/` (an `exports` map pointing at built files).
    assert_eq!(
        r("@acme/shared/deep").as_deref(),
        Some("packages/shared/src/deep.ts")
    );
    assert_eq!(
        r("@acme/shared/util").as_deref(),
        Some("packages/shared/src/util/index.ts")
    );
    // The package's folder first.
    assert_eq!(
        r("@acme/shared/both").as_deref(),
        Some("packages/shared/both.ts")
    );
    // No such file: the package's entry, as before.
    assert_eq!(
        r("@acme/shared/src/gone").as_deref(),
        Some("packages/shared/src/index.ts")
    );
}

#[test]
fn the_graph_from_a_repo() {
    let (_dir, repo, home) = setup("graph", &project());
    let mut store = open(&home);
    let (_, _, graph) = refresh(&mut store, &home, &repo);
    assert_eq!(
        graph.importers("src/lib/util.ts"),
        [
            "src/a.ts",
            "src/b.ts",
            "src/deep/d.ts",
            "src/lib/helper-usage.test.ts",
            "src/lib/index.ts",
            "src/lib/util.test.ts",
        ]
    );
    assert_eq!(graph.importers("src/lib/index.ts"), ["src/c.ts"]);
    assert_eq!(
        graph.importers("packages/shared/src/index.ts"),
        ["apps/web/main.ts", "apps/web/sub.ts"]
    );
    assert!(graph.importers("packages/shared-extra/index.ts").is_empty());
    assert_eq!(graph.importers("src/deep/d.ts"), ["src/e.ts"]);
}

// --- tsconfig path aliases ---

/// A root `tsconfig.json` with comments and trailing commas, a nested app with its own, one
/// that extends the root's, a `jsconfig.json` with `baseUrl` alone, a broken one, and a
/// workspace package whose name an alias shadows.
fn alias_project() -> Vec<(&'static str, &'static str)> {
    vec![
        (
            "tsconfig.json",
            "// The root config.
{
  \"compilerOptions\": {
    /* aliases */
    \"paths\": {
      \"@/*\": [\"./src/*\"],
      \"~/*\": [\"./lib/*\",],
      \"config\": [\"./src/config/main.ts\"],
      \"#gen/*\": [\"./generated/*\", \"./src/gen/*\"],
      \"outside/*\": [\"../outside/*\"],
      \"@acme/ui/*\": [\"./src/ui/*\"],
    },
  },
}
",
        ),
        (
            "src/app.ts",
            "import { Button } from '@/components/button';
import { util } from '~/util';
import { config } from 'config';
import { types } from '#gen/types';
import { thing } from 'outside/thing';
import { widget } from '@acme/ui/widget';
import { ui } from '@acme/ui';
import { page } from '@/page';
export function main() {
  return [Button(), util, config, types, thing, widget, ui, page];
}
",
        ),
        (
            "src/components/button.ts",
            "export function Button() {\n  return 1;\n}\n",
        ),
        ("src/page.ts", "export const page = 'root';\n"),
        ("lib/util.ts", "export const util = 1;\n"),
        ("src/config/main.ts", "export const config = 1;\n"),
        ("src/gen/types.ts", "export const types = 1;\n"),
        ("src/ui/widget.ts", "export const widget = 1;\n"),
        // Inside the repo, but `../outside/*` from the root names a folder above it.
        ("outside/thing.ts", "export const thing = 1;\n"),
        ("pnpm-workspace.yaml", "packages:\n  - 'packages/*'\n"),
        ("packages/ui/package.json", "{\"name\": \"@acme/ui\"}\n"),
        ("packages/ui/src/index.ts", "export const ui = 1;\n"),
        ("packages/ui/src/widget.ts", "export const widget = 2;\n"),
        // A nested app with its own config: its `@/` is its own `src/`.
        (
            "apps/web/tsconfig.json",
            "{\"compilerOptions\": {\"paths\": {\"@/*\": [\"./src/*\"]}}}\n",
        ),
        ("apps/web/src/page.ts", "export const page = 'web';\n"),
        (
            "apps/web/src/main.ts",
            "import { page } from '@/page';\nexport const m = page;\n",
        ),
        // Extends the root config: its `paths`, relative to the root's folder.
        (
            "apps/admin/tsconfig.json",
            "{\"extends\": \"../../tsconfig\"}\n",
        ),
        (
            "apps/admin/main.ts",
            "import { Button } from '@/components/button';\nexport const a = Button;\n",
        ),
        // `baseUrl` alone, in a `jsconfig.json`.
        (
            "tools/jsconfig.json",
            "{\"compilerOptions\": {\"baseUrl\": \"./src\"}}\n",
        ),
        ("tools/src/helpers/fmt.js", "export const fmt = 1;\n"),
        (
            "tools/src/run.js",
            "import { fmt } from 'helpers/fmt';\nexport const r = fmt;\n",
        ),
        // A config that does not parse is absent: the root's applies.
        (
            "broken/tsconfig.json",
            "{ \"compilerOptions\": { \"paths\": \n",
        ),
        (
            "broken/x.ts",
            "import { Button } from '@/components/button';\nexport const x = Button;\n",
        ),
    ]
}

#[test]
fn tsconfig_path_aliases_resolve() {
    let (_dir, repo, home) = setup("aliases", &alias_project());
    let mut store = open(&home);
    let (_, _, graph) = refresh(&mut store, &home, &repo);
    // `@/*`, `~/*`, an exact pattern, a second target when the first has no file, an alias
    // before a workspace package of the same name, and the package itself; not `../outside`.
    assert_eq!(
        graph.imports("src/app.ts"),
        [
            "lib/util.ts",
            "packages/ui/src/index.ts",
            "src/components/button.ts",
            "src/config/main.ts",
            "src/gen/types.ts",
            "src/page.ts",
            "src/ui/widget.ts",
        ]
    );
    assert!(graph.importers("outside/thing.ts").is_empty());
    assert!(graph.importers("packages/ui/src/widget.ts").is_empty());
    // The nested app's own config, not the root's.
    assert_eq!(
        graph.imports("apps/web/src/main.ts"),
        ["apps/web/src/page.ts"]
    );
    assert_eq!(graph.importers("src/page.ts"), ["src/app.ts"]);
    // `extends`, `baseUrl` alone, and a broken config treated as absent.
    assert_eq!(
        graph.importers("src/components/button.ts"),
        ["apps/admin/main.ts", "broken/x.ts", "src/app.ts"]
    );
    assert_eq!(
        graph.imports("tools/src/run.js"),
        ["tools/src/helpers/fmt.js"]
    );
}

#[test]
fn a_symbol_imported_through_an_alias_has_its_user() {
    let (_dir, repo, home) = setup("alias_symbol", &alias_project());
    let mut store = open(&home);
    let (c, r, graph) = refresh(&mut store, &home, &repo);
    let out = ask(&store, &c, &r, &graph, "Button");
    assert!(
        out.contains(
            "3 uses in 3 files:\n  apps/admin/main.ts:2-2  a\n  broken/x.ts:2-2  x\n  src/app.ts:9-11  main"
        ),
        "{out}"
    );
}

// --- A file ---

#[test]
fn a_file_with_importers_and_three_kinds_of_test() {
    let (_dir, repo, home) = setup("file", &project());
    write(&home, "profiles/repo.toml", PROFILE);
    let mut store = open(&home);
    let (c, r, graph) = refresh(&mut store, &home, &repo);
    let expected = "src/lib/util.ts  (module lib)
imported by 6 files, 2 of them tests:
  src/a.ts
  src/b.ts
  src/deep/d.ts
  src/lib/index.ts
  src/lib/helper-usage.test.ts
  src/lib/util.test.ts
tests to run (4):
  src/lib/util.spec.ts  same name
  src/lib/util.test.ts  same name
  src/lib/helper-usage.test.ts  imports it
  tests/a.test.ts  imports an importer
run: pnpm exec vitest run src/lib/util.spec.ts src/lib/util.test.ts src/lib/helper-usage.test.ts tests/a.test.ts";
    assert_eq!(ask(&store, &c, &r, &graph, "src/lib/util.ts"), expected);
    // Also with `\`, a leading `./`, or as a pointer line.
    assert_eq!(
        ask(&store, &c, &r, &graph, ".\\src\\lib\\util.ts"),
        expected
    );
    assert_eq!(
        ask(
            &store,
            &c,
            &r,
            &graph,
            "src/lib/util.ts:1-3  function helper(): number  [abcdef1]"
        ),
        expected
    );

    // Imported, no test: the module line.
    assert_eq!(
        ask(&store, &c, &r, &graph, "src/deep/d.ts"),
        "src/deep/d.ts  (module deep)
imported by 1 file:
  src/e.ts
no test imports it; module deep has 1 test files (pack deep)"
    );
    // Nothing imports it and no test covers it; outside every module.
    assert_eq!(
        ask(&store, &c, &r, &graph, "src/e.ts"),
        "src/e.ts\nnothing imports src/e.ts and no test covers it"
    );

    // Without a test command there is no run line.
    std::fs::remove_file(home.join("profiles/repo.toml")).unwrap();
    let r = Repo::load(&home, &store, &c).unwrap();
    let out = ask(&store, &c, &r, &graph, "src/lib/util.ts");
    assert!(
        out.starts_with("src/lib/util.ts\nimported by 6 files"),
        "{out}"
    );
    assert!(
        out.ends_with("  tests/a.test.ts  imports an importer"),
        "{out}"
    );
}

#[test]
fn more_than_twenty_tests() {
    let mut files: Vec<(String, String)> = vec![("src/many.ts".into(), UTIL.into())];
    for i in 0..23 {
        files.push((
            format!("tests/t{i:02}.test.ts"),
            "import { helper } from '../src/many';\ntest('t', () => helper());\n".into(),
        ));
    }
    let refs: Vec<(&str, &str)> = files
        .iter()
        .map(|(a, b)| (a.as_str(), b.as_str()))
        .collect();
    let (_dir, repo, home) = setup("many", &refs);
    write(
        &home,
        "profiles/repo.toml",
        "[tests]\ncommand = \"vitest {files}\"\n",
    );
    let mut store = open(&home);
    let (c, r, graph) = refresh(&mut store, &home, &repo);
    let t = Target {
        target: "src/many.ts".into(),
        budget: Some(5000),
        ..Default::default()
    };
    let out = impact(&store, &c, &r, &graph, &t).unwrap();
    let lines: Vec<&str> = out.lines().collect();
    let at = lines
        .iter()
        .position(|l| *l == "tests to run (23):")
        .expect(&out);
    assert_eq!(lines[at + 1], "  tests/t00.test.ts  imports it");
    assert_eq!(lines[at + 20], "  tests/t19.test.ts  imports it");
    assert_eq!(lines[at + 21], "  … 3 more");
    let run = lines[at + 22];
    assert!(run.starts_with("run: vitest tests/t00.test.ts "), "{run}");
    assert!(run.ends_with(" tests/t19.test.ts"), "{run}");
    assert_eq!(run.split(' ').count(), 2 + 20);
}

#[test]
fn the_budget_cut_keeps_the_tests_and_the_run_line() {
    let mut files: Vec<(String, String)> = vec![("src/core.ts".into(), UTIL.into())];
    for i in 0..40 {
        files.push((
            format!("src/features/some_rather_long_feature_name_{i:02}.ts"),
            "import { helper } from '../core';\nexport const x = helper();\n".into(),
        ));
    }
    files.push((
        "src/core.test.ts".into(),
        "import { helper } from './core';\n".into(),
    ));
    let refs: Vec<(&str, &str)> = files
        .iter()
        .map(|(a, b)| (a.as_str(), b.as_str()))
        .collect();
    let (_dir, repo, home) = setup("budget", &refs);
    write(
        &home,
        "profiles/repo.toml",
        "[tests]\ncommand = \"vitest {files}\"\n",
    );
    let mut store = open(&home);
    let (c, r, graph) = refresh(&mut store, &home, &repo);
    let t = Target {
        target: "src/core.ts".into(),
        budget: Some(150),
        ..Default::default()
    };
    let out = impact(&store, &c, &r, &graph, &t).unwrap();
    assert!(beacon::budget::tokens(&out) <= 150, "{out}");
    assert!(
        out.contains("imported by 41 files, 1 of them tests:\n"),
        "{out}"
    );
    assert!(
        out.contains("\n  src/features/some_rather_long_feature_name_00.ts\n"),
        "{out}"
    );
    assert!(
        out.contains(" more\ntests to run (1):\n  src/core.test.ts  same name\n"),
        "{out}"
    );
    assert!(out.ends_with("\nrun: vitest src/core.test.ts"), "{out}");
}

#[test]
fn an_uncommitted_test_is_listed_after_the_next_refresh() {
    let (_dir, repo, home) = setup("overlay", &project());
    let mut store = open(&home);
    let (c, r, graph) = refresh(&mut store, &home, &repo);
    assert!(!ask(&store, &c, &r, &graph, "src/b.ts").contains("b.test.ts"));
    write(
        &repo,
        "src/fresh.test.ts",
        "import { b } from './b';\ntest('b', () => b);\n",
    );
    let (c, r, graph) = refresh(&mut store, &home, &repo);
    assert_eq!(
        ask(&store, &c, &r, &graph, "src/b.ts"),
        "src/b.ts
imported by 1 file, 1 of them tests:
  src/fresh.test.ts
tests to run (1):
  src/fresh.test.ts  imports it"
    );
}

// --- A symbol ---

const MONEY: &str = "/** Formats an amount. */
export function format(x: number): string {
  return String(x);
}

export function parse(s: string): number {
  return Number(s);
}

export class Wallet {
  total(): number {
    return 0;
  }
}
";

fn symbols_project() -> Vec<(&'static str, &'static str)> {
    vec![
        ("src/money.ts", MONEY),
        (
            "src/dates.ts",
            "function format(d: Date): string {\n  return d.toISOString();\n}\n",
        ),
        (
            "src/cart.ts",
            "import { format } from './money';\nexport const show = () => format(1);\n",
        ),
        (
            "src/other.ts",
            "import { parse } from './money';\nexport const p = parse('1');\n",
        ),
        (
            "src/pay.ts",
            "import { Wallet } from './money';\nexport const t = new Wallet().total();\n",
        ),
        (
            "src/money.test.ts",
            "import { parse } from './money';\ntest('p', () => parse('2'));\n",
        ),
        (
            "src/cart.test.ts",
            "import { show } from './cart';\ntest('c', () => show());\n",
        ),
        (
            "src/other.test.ts",
            "import { p } from './other';\ntest('o', () => p);\n",
        ),
    ]
}

const RESOLVED: &str = "from resolved imports and re-exports; not seen: uses through an object other than a namespace import (a method's through an instance are looked for only in the files that use its class), aliases not in a tsconfig or jsconfig, external packages";

#[test]
fn a_symbol_defined_in_two_files() {
    let (_dir, repo, home) = setup("symbol", &symbols_project());
    let mut store = open(&home);
    let (c, r, graph) = refresh(&mut store, &home, &repo);
    let money = &git(&repo, &["hash-object", "src/money.ts"])[..7];
    let dates = &git(&repo, &["hash-object", "src/dates.ts"])[..7];
    assert_eq!(
        ask(&store, &c, &r, &graph, "format"),
        format!(
            "{RESOLVED}
src/money.ts:2-4  function format(x: number): string  # Formats an amount.  [{money}]
1 use in 1 file:
  src/cart.ts:2-2  show
tests to run (2):
  src/money.test.ts  same name
  src/cart.test.ts  imports a user
src/dates.ts:1-3  function format(d: Date): string  [{dates}]
nothing uses it and no test covers it; no file mentions the name outside its definitions"
        )
    );
    assert_eq!(
        ask(&store, &c, &r, &graph, "Wallet.total"),
        format!(
            "approximate: users of its class that mention total, and its uses through this, super and the class's name, its subclasses' included, and as a member of any other value (x.m) in the files that use its class; {RESOLVED}
src/money.ts:11-13  Wallet.total(): number  [{money}]
1 use in 1 file:
  src/pay.ts:2-2  t
tests to run (1):
  src/money.test.ts  same name"
        )
    );
    assert_eq!(
        ask(&store, &c, &r, &graph, "nothingNamedThis"),
        "no file or symbol matches nothingNamedThis"
    );
    assert_eq!(
        ask(&store, &c, &r, &graph, "src/gone.ts"),
        "no file or symbol matches src/gone.ts"
    );
}

#[test]
fn a_test_reaching_a_symbol_through_a_destructured_dynamic_import() {
    let (_dir, repo, home) = setup(
        "dynamic",
        &[
            (
                "src/core/price.ts",
                "export function price(n: number) {
  return n;
}
",
            ),
            (
                "src/core/index.ts",
                "export * from './price';
",
            ),
            (
                "tests/price.test.ts",
                "vi.mock('../src/core/tax');
const { price } = await import('../src/core/index.js');

test('p', () => {
  expect(price(1)).toBe(1);
});
",
            ),
        ],
    );
    let mut store = open(&home);
    let (c, r, graph) = refresh(&mut store, &home, &repo);
    let h = &git(&repo, &["hash-object", "src/core/price.ts"])[..7];
    assert_eq!(
        ask(&store, &c, &r, &graph, "price"),
        format!(
            "{RESOLVED}
src/core/price.ts:1-3  function price(n: number)  [{h}]
1 use in 1 file, 1 of them tests:
  tests/price.test.ts
tests to run (1):
  tests/price.test.ts  uses it"
        )
    );
}

#[test]
fn a_symbol_used_only_through_a_barrel() {
    let (_dir, repo, home) = setup(
        "barrel",
        &[
            (
                "src/core/price.ts",
                "export function price(n: number) {\n  return n;\n}\n",
            ),
            ("src/core/index.ts", "export * from './price';\n"),
            (
                "src/shop/cart.ts",
                "import { price } from '../core';\n\nexport function total() {\n  return price(2);\n}\n",
            ),
            (
                "src/shop/cart.test.ts",
                "import { total } from './cart';\ntest('t', () => total());\n",
            ),
            (
                "tests/price.test.ts",
                "import { price } from '../src/core';\ntest('p', () => price(1));\n",
            ),
            // Imports the defining file and contains the word, but uses nothing.
            (
                "src/label.ts",
                "import './core/price';\nexport const label = 'price';\n",
            ),
        ],
    );
    let _guard = Guard(home.clone());
    let mut store = open(&home);
    let (c, r, graph) = refresh(&mut store, &home, &repo);
    let h = &git(&repo, &["hash-object", "src/core/price.ts"])[..7];
    let expected = format!(
        "{RESOLVED}
src/core/price.ts:1-3  function price(n: number)  [{h}]
2 uses in 2 files, 1 of them tests:
  src/shop/cart.ts:3-5  total
  tests/price.test.ts
tests to run (2):
  tests/price.test.ts  uses it
  src/shop/cart.test.ts  imports a user"
    );
    assert_eq!(ask(&store, &c, &r, &graph, "price"), expected);
    drop(store);
    // The daemon answers the same from the symbol graph it keeps.
    let out = stdout(&beacon(&repo, &home, &["impact", "price"]));
    assert_eq!(out, format!("{expected}\n"));
}

/// Builds the graph of a generated repo of 10,000 files and 40,000 import edges. Run with
/// `cargo test --release --test it impact:: -- --ignored --nocapture`.
#[test]
#[ignore]
fn graph_build_timing() {
    let (_dir, repo, home) = setup("timing", &[("README.md", "x\n")]);
    for i in 0..10_000 {
        let mut text = String::new();
        for k in 1..=4 {
            let j = (i * 7 + k * 131) % 10_000;
            let spec = match k % 4 {
                0 => format!("../d{}/f{j}", j / 100),
                1 => format!("../d{}/f{j}.js", j / 100),
                2 => format!("@scope/missing{j}"),
                _ => format!("../d{}/f{j}", j / 100),
            };
            text.push_str(&format!("import {{ v{k} }} from '{spec}';\n"));
        }
        text.push_str(&format!("export const v{i} = 1;\n"));
        write(&repo, &format!("src/d{}/f{i}.ts", i / 100), &text);
    }
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "many"]);
    let mut store = open(&home);
    let c = git::discover(&repo).unwrap();
    store::sync(&mut store, &c).unwrap();
    let stats = beacon::index::index_worktree(&mut store, &c).unwrap();
    println!("{} import edges", stats.import_edges);
    let mut times: Vec<f64> = (0..5)
        .map(|_| {
            let start = Instant::now();
            Graph::build(&store, &c).unwrap();
            start.elapsed().as_secs_f64() * 1000.0
        })
        .collect();
    times.sort_by(f64::total_cmp);
    println!(
        "graph build: median {:.1} ms over 5 (min {:.1}, max {:.1})",
        times[2], times[0], times[4]
    );
}

// --- Through the daemon and the CLI ---

fn beacon(dir: &Path, home: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_beacon"))
        .args(args)
        .current_dir(dir)
        .env("BEACON_HOME", home)
        .env("BEACON_REFRESH_MS", "0")
        // Files are written here without the hooks: every refresh walks for them (0047).
        .env("BEACON_WALK_MS", "0")
        .output()
        .unwrap()
}

#[test]
fn impact_through_the_cli() {
    let (_dir, repo, home) = setup("cli", &project());
    let _guard = Guard(home.clone());
    write(&home, "profiles/repo.toml", PROFILE);
    let out = stdout(&beacon(&repo, &home, &["impact", "src\\b.ts"]));
    assert_eq!(
        out,
        "src/b.ts\nnothing imports src/b.ts and no test covers it\n"
    );

    // A new uncommitted test is seen by the daemon's cached graph on the next call.
    write(
        &repo,
        "src/b.test.ts",
        "import { b } from './b';\ntest('b', () => b);\n",
    );
    let out = stdout(&beacon(
        &repo,
        &home,
        &["impact", "src/b.ts", "--budget", "400"],
    ));
    assert_eq!(
        out,
        "src/b.ts
imported by 1 file, 1 of them tests:
  src/b.test.ts
tests to run (1):
  src/b.test.ts  same name
run: pnpm exec vitest run src/b.test.ts
"
    );
    let ledger = stdout(&beacon(&repo, &home, &["ledger"]));
    // The command line's calls, counted apart from the agents'.
    assert!(
        ledger.contains("command line: 2 calls, ") && ledger.contains("| impact | 2 | "),
        "{ledger}"
    );
}

#[test]
fn a_same_name_test_matches_the_whole_name_before_the_extension() {
    let (_dir, root, home) = setup(
        "same_name_whole",
        &[
            ("src/core/user.service.ts", "export const service = 1;\n"),
            ("src/core/user.service.spec.ts", "test('s', () => {});\n"),
            (
                "src/core/user.controller.ts",
                "export const controller = 1;\n",
            ),
            ("src/core/user.controller.spec.ts", "test('c', () => {});\n"),
            ("src/core/user.ts", "export const user = 1;\n"),
            ("src/core/user.test.ts", "test('u', () => {});\n"),
        ],
    );
    write(
        &home,
        "profiles/repo.toml",
        "[tests]\ncommand = \"vitest run {files}\"\n",
    );
    let mut store = open(&home);
    let (c, repo, graph) = refresh(&mut store, &home, &root);
    assert_eq!(
        ask(&store, &c, &repo, &graph, "src/core/user.service.ts"),
        "src/core/user.service.ts
nothing imports it
tests to run (1):
  src/core/user.service.spec.ts  same name
run: vitest run src/core/user.service.spec.ts"
    );
    let user = ask(&store, &c, &repo, &graph, "src/core/user.ts");
    assert!(
        user.contains("  src/core/user.test.ts  same name"),
        "{user}"
    );
}

/// G5 (second audit): `impact Class.method` leaves out the method itself and matches the name
/// on identifier boundaries, so `prune` is no user of `run`.
#[test]
fn a_method_is_not_its_own_user_and_names_match_whole() {
    let (_dir, root, home) = setup(
        "method_users",
        &[
            (
                "src/svc.ts",
                "export class Svc {\n  static make() {\n    return new Svc();\n  }\n  run() {\n    return Svc.make();\n  }\n  other() {\n    return 1;\n  }\n}\n",
            ),
            (
                "src/use.ts",
                "import { Svc } from './svc';\nexport function go() {\n  return new Svc().run();\n}\nexport function prune() {\n  return Svc.make();\n}\n",
            ),
        ],
    );
    let mut store = open(&home);
    let (c, repo, graph) = refresh(&mut store, &home, &root);
    let run = ask(&store, &c, &repo, &graph, "Svc.run");
    assert!(
        run.contains("\n1 use in 1 file:\n  src/use.ts:2-4  go"),
        "{run}"
    );
    let make = ask(&store, &c, &repo, &graph, "Svc.make");
    assert!(
        make.contains("\n2 uses in 2 files:\n  src/svc.ts:5-7  Svc.run\n  src/use.ts:5-7  prune"),
        "{make}"
    );
}

/// A class calling its own methods through `this`, and its base class's through `super`,
/// across an import (decision 0051).
fn turns_project() -> Vec<(&'static str, &'static str)> {
    vec![
        (
            "src/base.ts",
            "export class Base {
  start() {
    return 1;
  }
}
",
        ),
        (
            "src/turns.ts",
            "import { Base } from './base';

export function restartReason(n: number) {
  return n;
}

export class Turns extends Base {
  handle(n: number) {
    const later = () => this.restartReason(n);
    return later() + super.start();
  }
  restartReason(n: number) {
    return restartReason(n) + 1;
  }
  nested() {
    function inner() {
      return this.restartReason(1);
    }
    return inner;
  }
  missing() {
    return this.notDeclared() + super.notInBase();
  }
}
",
        ),
        (
            "src/app.ts",
            "import { Turns } from './turns';\nexport function boot() {\n  return new Turns().handle(1);\n}\n",
        ),
        (
            "src/turns.test.ts",
            "import { Turns } from './turns';\ntest('t', () => new Turns().missing());\n",
        ),
    ]
}

#[test]
fn methods_used_through_this_and_super() {
    let (_dir, root, home) = setup("this_uses", &turns_project());
    let mut store = open(&home);
    let (c, repo, graph) = refresh(&mut store, &home, &root);
    let turns = &git(&root, &["hash-object", "src/turns.ts"])[..7];
    let base = &git(&root, &["hash-object", "src/base.ts"])[..7];
    let approximate = |name: &str| {
        format!(
            "approximate: users of its class that mention {name}, and its uses through this, super and the class's name, its subclasses' included, and as a member of any other value (x.m) in the files that use its class; {RESOLVED}"
        )
    };
    // Through `this` in an arrow function; not from the nested function's `this`.
    assert_eq!(
        ask(&store, &c, &repo, &graph, "Turns.restartReason"),
        format!(
            "{}
src/turns.ts:12-14  Turns.restartReason(n: number)  [{turns}]
1 use in 1 file:
  src/turns.ts:8-11  Turns.handle
tests to run (1):
  src/turns.test.ts  same name",
            approximate("restartReason")
        )
    );
    // `super.start()` reaches the base class's method across the import. `Turns` uses `Base`,
    // but only its method mentions `start` and that method is listed: the class is not
    // (twelfth audit T4).
    assert_eq!(
        ask(&store, &c, &repo, &graph, "Base.start"),
        format!(
            "{}
src/base.ts:2-4  Base.start()  [{base}]
1 use in 1 file:
  src/turns.ts:8-11  Turns.handle
tests to run (1):
  src/turns.test.ts  imports a user",
            approximate("start")
        )
    );
    // The function of the same name is used by the method that calls it, not by `this.…`.
    assert_eq!(
        ask(&store, &c, &repo, &graph, "restartReason"),
        format!(
            "{RESOLVED}
src/turns.ts:3-5  function restartReason(n: number)  [{turns}]
1 use in 1 file:
  src/turns.ts:12-14  Turns.restartReason
tests to run (1):
  src/turns.test.ts  same name"
        )
    );
    // The approximate users stay: `boot` uses the class and mentions `handle`.
    assert_eq!(
        ask(&store, &c, &repo, &graph, "Turns.handle"),
        format!(
            "{}
src/turns.ts:8-11  Turns.handle(n: number)  [{turns}]
1 use in 1 file:
  src/app.ts:2-4  boot
tests to run (1):
  src/turns.test.ts  same name",
            approximate("handle")
        )
    );
    // A member the class does not declare, and one its base does not: `Turns.missing` uses
    // nothing (twelfth audit T6); its user is the test.
    let sg = SymbolGraph::build(&store, &c, &graph).unwrap();
    let at = sg.file_of("src/turns.ts").unwrap();
    let k = sg.files()[at]
        .symbols()
        .position(|s| s.name == "missing")
        .unwrap();
    assert!(sg.uses(sg.symbol_node(at, k)).is_empty());
    let missing = ask(&store, &c, &repo, &graph, "Turns.missing");
    assert!(
        missing.contains("\n1 use in 1 file, 1 of them tests:\n  src/turns.test.ts\n"),
        "{missing}"
    );
    let nested = ask(&store, &c, &repo, &graph, "Turns.nested");
    assert!(nested.contains("\nnothing uses it"), "{nested}");
}

/// Decision 0082: a TypeScript method read as a member of a value (`deps.cart.total()`,
/// `this.cart.total()`) in a file that uses its class, an `import type` and the class's own
/// file included, is used by the symbol holding that line. A same-named method of a class the
/// file does not use, `this.total()` of another class, a spread and a comment are not uses.
#[test]
fn methods_used_through_an_instance_in_files_using_the_class() {
    let files = [
        (
            "src/cart.ts",
            "export class Cart {
  total(): number {
    return 1;
  }
  close(): void {}
}

export function audit(c: Cart) {
  return c.total();
}
",
        ),
        (
            "src/session.ts",
            "import type { Cart } from './cart';

interface Deps {
  cart: Cart;
}

export function pay(deps: Deps) {
  // deps.cart.close() is not called here
  return deps.cart?.total();
}
",
        ),
        (
            "src/shop.ts",
            "import type { Cart } from './cart';

export class Shop {
  constructor(private readonly cart: Cart) {}
  sum() {
    return this.cart
      .total();
  }
  total() {
    return 2;
  }
  again(x: { total: number }) {
    return [this.total(), { ...total }, x];
  }
}

const total = {};
",
        ),
        (
            "src/till.ts",
            "export class Till {
  total() {
    return 3;
  }
  close() {}
}

export function count(t: Till) {
  t.close();
  return t.total();
}
",
        ),
    ];
    let (_dir, root, home) = setup("instance_uses", &files);
    let mut store = open(&home);
    let (c, repo, graph) = refresh(&mut store, &home, &root);
    let hash = |p: &str| git(&root, &["hash-object", p])[..7].to_string();
    let first = |name: &str| {
        format!(
            "approximate: users of its class that mention {name}, and its uses through this, super and the class's name, its subclasses' included, and as a member of any other value (x.m) in the files that use its class; {RESOLVED}"
        )
    };
    assert_eq!(
        ask(&store, &c, &repo, &graph, "Cart.total"),
        format!(
            "{}
src/cart.ts:2-4  Cart.total(): number  [{}]
3 uses in 3 files:
  src/cart.ts:8-10  audit
  src/session.ts:7-10  pay
  src/shop.ts:5-8  Shop.sum
no test uses it",
            first("total"),
            hash("src/cart.ts")
        )
    );
    assert_eq!(
        ask(&store, &c, &repo, &graph, "Cart.close"),
        format!(
            "{}
src/cart.ts:5-5  Cart.close(): void  [{}]
no resolved uses and no test covers it; the name appears outside its definition in 2 files (by text, not resolved): src/session.ts (1), src/till.ts (2)",
            first("close"),
            hash("src/cart.ts")
        )
    );
}

/// The fixture of decision 0083: `checkout` is defined in `src/cart.ts` and nothing imports
/// it, but files name it by text; `pay` is imported and called.
fn by_text_project() -> Vec<(&'static str, &'static str)> {
    vec![
        (
            ".beacon.toml",
            "[exclude]\nsearch = [\"vendor/**\"]\nnever_index = [\"generated/**\"]\n",
        ),
        (
            "src/cart.ts",
            "export function checkout(): number {\n  return 1;\n}\n// checkout is called by name from the routes\nexport function pay(): number {\n  return 2;\n}\n",
        ),
        (
            "src/shop.ts",
            "import { pay } from './cart';\nexport function run(call: (n: string) => void) {\n  call('checkout');\n  call('checkout');\n  return pay();\n}\n",
        ),
        ("src/routes.json", "{\"handler\": \"checkout\"}\n"),
        ("docs/flow.md", "# Flow\n\nThen checkout runs.\n"),
        (
            "src/other.ts",
            "export const checkoutAll = 1;\nexport const precheckout = 2;\n",
        ),
        ("vendor/lib.ts", "export const v = 'checkout';\n"),
        (
            "src/vend.ts",
            "export function vendored(): number {\n  return 4;\n}\n",
        ),
        ("vendor/use.ts", "export const u = vendored();\n"),
        ("generated/out.ts", "export const g = 'checkout';\n"),
        (
            "src/lonely.ts",
            "export function lonely(): number {\n  return 3;\n}\n",
        ),
    ]
}

/// Decision 0083: when nothing resolved uses a symbol, `impact` looks for its name as a whole
/// word in the view's text, outside its definition, leaving out the files the profile excludes
/// from search or from the index, and lists the files with a count each, code and tests first.
/// A symbol with resolved users gets no such line; one no file names says so.
#[test]
fn a_symbol_nothing_resolves_is_looked_for_by_text() {
    let (_dir, repo, home) = setup("by_text", &by_text_project());
    let mut store = open(&home);
    let (c, r, graph) = refresh(&mut store, &home, &repo);
    let out = ask(&store, &c, &r, &graph, "checkout");
    assert!(
        out.ends_with("\nno resolved uses and no test covers it; the name appears outside its definition in 4 files (by text, not resolved; 3 files not searched): src/cart.ts (1), src/shop.ts (2), docs/flow.md (1), src/routes.json (1)"),
        "{out}"
    );
    // Resolved users: the answer is the one it always was, with no text search.
    let out = ask(&store, &c, &r, &graph, "pay");
    assert!(
        out.contains("1 use in 1 file:\n  src/shop.ts:2-6  run"),
        "{out}"
    );
    assert!(
        !out.contains("by text") && !out.contains("mentions"),
        "{out}"
    );
    // No searched line names it; the files the profile keeps out count as not searched
    // (audit 52 L1), and a name used only there reads so.
    for name in ["lonely", "vendored"] {
        let out = ask(&store, &c, &r, &graph, name);
        assert!(
            out.ends_with(
                "\nnothing uses it and no test covers it; no searched file mentions the name outside its definition (3 files not searched: excluded by the profile, over 4 MB or unreadable)"
            ),
            "{name}: {out}"
        );
    }
}

/// Audit 52, second look (WO-2): binary files are skipped but not counted as not searched; a
/// file `exclude.search` matches is.
#[test]
fn binary_files_are_not_counted_as_not_searched() {
    let solo = "export function solo(): number {\n  return 1;\n}\n";
    let binaries = [
        ("assets/a.png", "PNG\0solo\0"),
        ("assets/b.png", "PNG\0\0solo"),
        ("assets/c.woff", "\0\0\0solo"),
    ];
    let ask_solo = |name: &str, extra: &[(&str, &str)]| {
        let mut files = vec![("src/solo.ts", solo)];
        files.extend(binaries);
        files.extend(extra);
        let (_dir, repo, home) = setup(name, &files);
        let mut store = open(&home);
        let (c, r, graph) = refresh(&mut store, &home, &repo);
        ask(&store, &c, &r, &graph, "solo")
    };
    let out = ask_solo(
        "by_text_binary_excluded",
        &[
            (".beacon.toml", "[exclude]\nsearch = [\"vendor/**\"]\n"),
            ("vendor/v.ts", "export const v = solo();\n"),
        ],
    );
    assert!(
        out.ends_with(
            "\nnothing uses it and no test covers it; no searched file mentions the name outside its definition (1 file not searched: excluded by the profile, over 4 MB or unreadable)"
        ),
        "{out}"
    );
    let out = ask_solo("by_text_binary_only", &[]);
    assert!(
        out.ends_with(
            "\nnothing uses it and no test covers it; no file mentions the name outside its definition"
        ),
        "{out}"
    );
}

/// Audit 52 M1: a name that starts or ends with a letter outside ASCII is found by text.
#[test]
fn a_name_with_letters_outside_ascii_is_found_by_text() {
    let (_dir, repo, home) = setup(
        "by_text_unicode",
        &[
            (
                "src/geo.ts",
                "export function été(): number {\n  return 1;\n}\nexport function café(): number {\n  return 2;\n}\n",
            ),
            ("src/use.ts", "export const x = () => [été(), café()];\n"),
            ("src/routes.json", "{\"a\": \"été\", \"b\": \"café\"}\n"),
        ],
    );
    let mut store = open(&home);
    let (c, r, graph) = refresh(&mut store, &home, &repo);
    for name in ["été", "café"] {
        let out = ask(&store, &c, &r, &graph, name);
        assert!(
            out.ends_with(
                "in 2 files (by text, not resolved): src/use.ts (1), src/routes.json (1)"
            ),
            "{name}: {out}"
        );
    }
}

/// `impact` with a budget, as `ask` without one.
fn ask_within(
    store: &Store,
    c: &Checkout,
    repo: &Repo,
    graph: &Graph,
    target: &str,
    budget: usize,
) -> String {
    let t = Target {
        target: target.to_string(),
        budget: Some(budget),
        ..Default::default()
    };
    impact(store, c, repo, graph, &t).unwrap()
}

/// The files of audit 52's M2: `load` defined in five files, the first two used by 30 files
/// each, and with `named`, ten JSON files naming it.
fn many_definers(named: bool) -> Vec<(String, String)> {
    let mut files = Vec::new();
    for d in ["a", "b", "c", "d", "e"] {
        files.push((
            format!("src/{d}/load.ts"),
            "export function load(): number {\n  return 1;\n}\n".to_string(),
        ));
    }
    for d in ["a", "b"] {
        for i in 0..30 {
            files.push((
                format!("src/{d}/user{i:02}.ts"),
                format!("import {{ load }} from './load';\nexport const u{i} = () => load();\n"),
            ));
        }
    }
    if named {
        for i in 0..10 {
            files.push((
                format!("config/some/rather/long/folder/name/for/the/routes/table{i:02}.json"),
                "{\"handler\": \"load\"}\n".to_string(),
            ));
        }
    }
    files
}

/// Audit 52 M2: the by-text list is written once, on the first definition without users, the
/// others pointing up; it takes at most a quarter of the budget and only what the resolved
/// users' lists leave, so those are cut exactly as without it.
#[test]
fn the_by_text_list_is_written_once_within_the_budget() {
    let answer = |named: bool, budget: usize| {
        let files = many_definers(named);
        let files: Vec<(&str, &str)> = files
            .iter()
            .map(|(p, t)| (p.as_str(), t.as_str()))
            .collect();
        let (_dir, repo, home) = setup(
            if named {
                "by_text_once"
            } else {
                "by_text_none"
            },
            &files,
        );
        let mut store = open(&home);
        let (c, r, graph) = refresh(&mut store, &home, &repo);
        ask_within(&store, &c, &r, &graph, "load", budget)
    };
    let users = |out: &str| -> Vec<String> {
        out.lines()
            .filter(|l| l.starts_with("  "))
            .map(str::to_string)
            .collect()
    };
    for budget in [200, 800, 3000] {
        let with = answer(true, budget);
        let without = answer(false, budget);
        assert_eq!(with.matches("(by text, not resolved").count(), 1, "{with}");
        assert_eq!(
            with.matches("no resolved uses and no test covers it; by text: see above")
                .count(),
            2,
            "{with}"
        );
        // The users' lists are cut as they are with no file to name by text.
        assert_eq!(
            users(&with),
            users(&without),
            "{budget}: {with}\n---\n{without}"
        );
        // The list: within a quarter of the budget, its count honest.
        let line = with
            .lines()
            .find(|l| l.contains("(by text, not resolved"))
            .unwrap();
        let (_, list) = line.split_once("):").unwrap();
        assert!(
            list.len() <= budget + " … 10 more".len(),
            "{budget}: {line}"
        );
        let shown = list.matches(".json (1)").count();
        let more = list.rsplit_once("… ").map_or(0, |(_, m)| {
            m.trim_end_matches(" more").parse::<usize>().unwrap()
        });
        assert_eq!(shown + more, 10, "{budget}: {line}");
        assert!(
            line.contains("outside its definitions in 10 files"),
            "{line}"
        );
    }
}

/// Decision 0083: a common name lists at most 10 files and says how many more there are.
#[test]
fn a_common_name_by_text_is_cut() {
    let mut files: Vec<(String, String)> = vec![(
        "src/ids.ts".to_string(),
        "export function id(): number {\n  return 0;\n}\n".to_string(),
    )];
    for i in 0..12 {
        files.push((
            format!("src/m{i:02}.ts"),
            format!("export const m{i} = {{ id: {i} }};\n"),
        ));
    }
    let files: Vec<(&str, &str)> = files
        .iter()
        .map(|(p, t)| (p.as_str(), t.as_str()))
        .collect();
    let (_dir, repo, home) = setup("by_text_cut", &files);
    let mut store = open(&home);
    let (c, r, graph) = refresh(&mut store, &home, &repo);
    let out = ask(&store, &c, &r, &graph, "id");
    let listed: Vec<String> = (0..10).map(|i| format!("src/m{i:02}.ts (1)")).collect();
    assert!(
        out.ends_with(&format!(
            "\nno resolved uses and no test covers it; the name appears outside its definition in 12 files (by text, not resolved): {}, … 2 more",
            listed.join(", ")
        )),
        "{out}"
    );
}

/// Decision 0082: the names a destructuring binds from a namespace binding, and those a
/// destructured dynamic import binds and nothing uses, make their files users of the symbol.
#[test]
fn names_destructured_from_a_module_are_uses() {
    let files = [
        (
            "src/db.ts",
            "export async function withTx() {
  return 1;
}
",
        ),
        (
            "src/boot.test.ts",
            "const db = await import('./db');
const { withTx } = db;
await withTx();
",
        ),
        (
            "src/probe.ts",
            "export async function probe() {
  const { withTx } = await import('./db');
  return 0;
}
",
        ),
    ];
    let (_dir, root, home) = setup("destructured_uses", &files);
    let mut store = open(&home);
    let (c, repo, graph) = refresh(&mut store, &home, &root);
    let db = &git(&root, &["hash-object", "src/db.ts"])[..7];
    assert_eq!(
        ask(&store, &c, &repo, &graph, "withTx"),
        format!(
            "{RESOLVED}
src/db.ts:1-3  async function withTx()  [{db}]
2 uses in 2 files, 1 of them tests:
  src/probe.ts:1-4  probe
  src/boot.test.ts
tests to run (1):
  src/boot.test.ts  uses it"
        )
    );
}

/// Twelfth audit T4: a class using the method's class stays among the approximate users when a
/// member that is not listed on its own mentions the method (an inherited `this.start` read, not
/// called, which no edge reaches), or when its own lines do. Since decision 0078 the inherited
/// call `this.start()` of `Inherits.go` reaches `Base.start`: the method is listed, its class
/// is not.
#[test]
fn a_class_user_stays_for_a_mention_no_listed_member_holds() {
    let files = [
        (
            "src/base.ts",
            "export class Base {\n  start() {\n    return 1;\n  }\n}\n",
        ),
        (
            "src/users.ts",
            "import { Base } from './base';
export class Inherits extends Base {
  go() {
    return this.start();
  }
}
export class Field extends Base {
  first = 'start';
}
export class Reads extends Base {
  go() {
    return this.start;
  }
}
export class Quiet extends Base {
  go() {
    return 2;
  }
}
",
        ),
    ];
    let (_dir, root, home) = setup("class_user", &files);
    let mut store = open(&home);
    let (c, repo, graph) = refresh(&mut store, &home, &root);
    let answer = ask(&store, &c, &repo, &graph, "Base.start");
    assert!(
        answer.contains(
            "\n3 uses in 1 file:\n  src/users.ts:3-5  Inherits.go\n  src/users.ts:7-9  Field\n  src/users.ts:10-14  Reads\n"
        ),
        "{answer}"
    );
}

/// Twelfth audit T5: a method defined in a TypeScript class and in a Python class; the uses
/// through this, super and the class's name are said to be TypeScript's, those through self,
/// cls, super() and the class's name Python's (decision 0069), in the order the files are shown.
#[test]
fn the_first_line_names_typescript_beside_another_language() {
    let files = [
        (
            "src/cart.ts",
            "export class Cart {\n  total() {\n    return 1;\n  }\n}\n",
        ),
        (
            "src/cart.py",
            "class Cart:\n    def total(self):\n        return 1\n",
        ),
    ];
    let (_dir, root, home) = setup("mixed_first_line", &files);
    let mut store = open(&home);
    let (c, repo, graph) = refresh(&mut store, &home, &root);
    let answer = ask(&store, &c, &repo, &graph, "Cart.total");
    let first = answer.lines().next().unwrap();
    assert!(
        first.starts_with(
            "approximate: users of its class that mention total, and in Python its uses through self, cls, super() and the class's name, its subclasses' included, and in TypeScript its uses through this, super and the class's name, its subclasses' included, and as a member of any other value (x.m) in the files that use its class; from resolved imports"
        ),
        "{answer}"
    );
    assert!(answer.contains("src/cart.ts:2-4") && answer.contains("src/cart.py:2-3"));
}

// --- The uncommitted change (`impact --changed`) ---

/// `impact --changed` through the in-process daemon handler.
fn changed(ops: &Ops, root: &Path, budget: Option<usize>) -> String {
    let params = json!({"cwd": root.to_string_lossy(), "target": "--changed", "budget": budget});
    ops.handle("impact", params)
        .unwrap()
        .as_str()
        .unwrap()
        .to_string()
}

#[test]
fn a_changed_function_with_users_and_tests_an_added_and_a_removed_symbol() {
    let (_dir, repo, home) = setup("changed_symbols", &symbols_project());
    write(&home, "profiles/repo.toml", PROFILE);
    // `format` changed, `parse` removed, `round` added; `Wallet` moved but is the same.
    write(
        &repo,
        "src/money.ts",
        "/** Formats an amount. */
export function format(x: number): string {
  return String(x) + '!';
}

export function round(x: number): number {
  return Math.round(x);
}

export class Wallet {
  total(): number {
    return 0;
  }
}
",
    );
    let ops = Ops::open(&home).unwrap();
    let h = &git(&repo, &["hash-object", "src/money.ts"])[..7];
    assert_eq!(
        changed(&ops, &repo, None),
        format!(
            "1 file changed against HEAD: 1 symbol changed, 1 added, 1 removed
src/money.ts:2-4  function format(x: number): string  # Formats an amount.  [{h}]
changed, 1 use in 1 file:
  src/cart.ts:2-2  show
src/money.ts:6-8  function round(x: number): number  [{h}]
added, nothing uses it
src/money.ts
imported by 4 files, 1 of them tests:
  src/cart.ts
  src/other.ts
  src/pay.ts
  src/money.test.ts
removed: parse (src/money.ts)
tests to run (3):
  src/money.test.ts  same name
  src/cart.test.ts  imports a user
  src/other.test.ts  imports an importer
run: pnpm exec vitest run src/money.test.ts src/cart.test.ts src/other.test.ts"
        )
    );
}

/// Audit 14 E1: a changed file one side of which (`HEAD` or the working tree) is deeper than
/// `index::MAX_DEPTH` has no symbols to compare on that side; it is answered as a file, as one
/// over the size limit is (`"indexed": false`), never with every symbol added or removed.
#[test]
fn a_changed_file_over_the_depth_limit_on_one_side_is_answered_as_a_file_e1() {
    let deep = format!(
        "{MONEY}\nexport const table = {}1{};\n",
        "[".repeat(2_500),
        "]".repeat(2_500)
    );
    let (_dir, repo, home) = setup("changed_deep", &symbols_project());
    write(&home, "profiles/repo.toml", PROFILE);
    let ops = Ops::open(&home).unwrap();
    let check = |ops: &Ops| {
        assert_eq!(
            changed(ops, &repo, None),
            "1 file changed against HEAD: 0 symbols changed, 0 added, 0 removed
src/money.ts
imported by 4 files, 1 of them tests:
  src/cart.ts
  src/other.ts
  src/pay.ts
  src/money.test.ts
tests to run (3):
  src/money.test.ts  same name
  src/cart.test.ts  imports an importer
  src/other.test.ts  imports an importer
run: pnpm exec vitest run src/money.test.ts src/cart.test.ts src/other.test.ts"
        );
        let params = json!({"cwd": repo.to_string_lossy(), "target": "--changed", "json": true});
        let v = ops.handle("impact", params).unwrap();
        assert_eq!(
            v["files"],
            json!([{"path": "src/money.ts", "status": "modified", "indexed": false}]),
            "{v}"
        );
        assert_eq!(v["symbols"], json!([]), "{v}");
    };
    // A shallow `HEAD`, a working tree over the limit.
    write(&repo, "src/money.ts", &deep);
    check(&ops);
    // The reverse: `HEAD` over the limit, the working tree shallow again.
    git(&repo, &["commit", "-q", "-am", "deep"]);
    write(&repo, "src/money.ts", MONEY);
    check(&ops);
}

#[test]
fn changed_files_of_every_kind() {
    let mut files = symbols_project();
    files.push(("README.md", "# Shop\n"));
    let (_dir, repo, home) = setup("changed_kinds", &files);
    // Staged: a symbol changed in the index.
    write(
        &repo,
        "src/dates.ts",
        "function format(d: Date): string {\n  return d.toUTCString();\n}\n",
    );
    git(&repo, &["add", "src/dates.ts"]);
    // A change outside every symbol: the import line.
    write(
        &repo,
        "src/cart.ts",
        "import { format } from './money.js';\nexport const show = () => format(1);\n",
    );
    // An untracked new file, a deleted one, a changed test file, a changed Markdown file.
    write(
        &repo,
        "src/fresh.ts",
        "import { show } from './cart';\n\nexport function fresh() {\n  return show();\n}\n",
    );
    std::fs::remove_file(repo.join("src/other.ts")).unwrap();
    write(
        &repo,
        "src/money.test.ts",
        "import { parse } from './money';\ntest('p', () => parse('3'));\n",
    );
    write(&repo, "README.md", "# Shop\n\nMore.\n");
    let ops = Ops::open(&home).unwrap();
    let dates = &git(&repo, &["hash-object", "src/dates.ts"])[..7];
    let fresh = &git(&repo, &["hash-object", "src/fresh.ts"])[..7];
    assert_eq!(
        changed(&ops, &repo, None),
        format!(
            "6 files changed against HEAD: 1 symbol changed, 1 added, 1 removed
src/dates.ts:1-3  function format(d: Date): string  [{dates}]
changed, nothing uses it and no test covers it
src/fresh.ts:3-5  function fresh()  [{fresh}]
added, nothing uses it and no test covers it
src/cart.ts
imported by 2 files, 1 of them tests:
  src/fresh.ts
  src/cart.test.ts
src/other.ts
deleted, imported by 1 file, 1 of them tests:
  src/other.test.ts
removed: p (src/other.ts)
not TS/JS code: README.md
tests to run (3):
  src/money.test.ts  changed
  src/cart.test.ts  same name
  src/other.test.ts  same name"
        )
    );
}

#[test]
fn a_clean_tree_has_nothing_changed() {
    let (_dir, repo, home) = setup("changed_clean", &symbols_project());
    let ops = Ops::open(&home).unwrap();
    assert_eq!(changed(&ops, &repo, None), "nothing changed against HEAD");
}

#[test]
fn the_changed_answer_is_cut_to_the_budget() {
    // Thirty functions, each used by its own file with its own test; then all thirty changed.
    let mut files: Vec<(String, String)> = Vec::new();
    let mut core = String::new();
    for i in 0..30 {
        core.push_str(&format!(
            "export function fn{i:02}() {{\n  return {i};\n}}\n"
        ));
        files.push((
            format!("src/users/a_rather_long_user_file_name_{i:02}.ts"),
            format!("import {{ fn{i:02} }} from '../core';\nexport const u{i:02} = fn{i:02}();\n"),
        ));
        files.push((
            format!("tests/u{i:02}.test.ts"),
            format!("import {{ u{i:02} }} from '../src/users/a_rather_long_user_file_name_{i:02}';\ntest('u', () => u{i:02});\n"),
        ));
    }
    files.push(("src/core.ts".into(), core.clone()));
    files.push((
        "src/core.test.ts".into(),
        "import { fn00 } from './core';\ntest('c', () => fn00());\n".into(),
    ));
    let refs: Vec<(&str, &str)> = files
        .iter()
        .map(|(a, b)| (a.as_str(), b.as_str()))
        .collect();
    let (_dir, repo, home) = setup("changed_budget", &refs);
    write(
        &home,
        "profiles/repo.toml",
        "[tests]\ncommand = \"vitest {files}\"\n",
    );
    let removed: Vec<String> = (0..10)
        .map(|i| format!("export const gone{i:02} = {i};\n"))
        .collect();
    write(
        &repo,
        "src/core.ts",
        &(core.replace("return", "return 1 +") + &removed.concat()),
    );
    git(&repo, &["add", "src/core.ts"]);
    git(&repo, &["commit", "-q", "-m", "gone"]);
    write(&repo, "src/core.ts", &core);
    for i in 0..6 {
        write(&repo, &format!("docs/page_{i}.md"), "# changed\n");
    }
    let ops = Ops::open(&home).unwrap();
    let out = changed(&ops, &repo, Some(450));
    assert!(beacon::budget::tokens(&out) <= 450, "{out}");
    assert!(
        out.starts_with("7 files changed against HEAD: 30 symbols changed, 0 added, 10 removed\nsrc/core.ts:1-3  function fn00()"),
        "{out}"
    );
    assert!(out.contains("more changed symbols and files\n"), "{out}");
    assert!(out.contains("\nremoved: "), "{out}");
    assert!(out.contains("\nnot TS/JS code: "), "{out}");
    assert!(
        out.contains(" more\ntests to run (31):\n  src/core.test.ts  same name\n"),
        "{out}"
    );
    assert!(
        out.contains("\n  … 11 more\nrun: vitest src/core.test.ts "),
        "{out}"
    );
}

#[test]
fn impact_changed_through_the_cli() {
    let (_dir, repo, home) = setup("changed_cli", &symbols_project());
    let _guard = Guard(home.clone());
    let out = stdout(&beacon(&repo, &home, &["impact", "--changed"]));
    assert_eq!(out, "nothing changed against HEAD\n");
    write(
        &repo,
        "src/other.ts",
        "import { parse } from './money';\nexport const p = parse('2');\n",
    );
    let out = stdout(&beacon(
        &repo,
        &home,
        &["impact", "--changed", "--budget", "400"],
    ));
    assert!(
        out.starts_with("1 file changed against HEAD: 1 symbol changed, 0 added, 0 removed\nsrc/other.ts:2-2  const p"),
        "{out}"
    );
    assert!(
        out.ends_with("tests to run (1):\n  src/other.test.ts  same name\n"),
        "{out}"
    );
    let ledger = stdout(&beacon(&repo, &home, &["ledger"]));
    // The command line's calls, counted apart from the agents'.
    assert!(
        ledger.contains("command line: 2 calls, ") && ledger.contains("| impact | 2 | "),
        "{ledger}"
    );
    // A target and `--changed` together are refused.
    let both = beacon(&repo, &home, &["impact", "src/money.ts", "--changed"]);
    assert!(!both.status.success());
}

/// Decision 0055: a repeated `impact --changed` with nothing changed is served the answer kept
/// for it (the trace's `cached=1`); an edit of a tracked file, a new untracked file and its
/// deletion, a commit, a moved base, a profile change and other options each get a fresh one
/// (`cached=0`). Every call is in the ledger.
#[test]
fn impact_changed_keeps_its_answer_until_something_changes() {
    let (_dir, repo, home) = setup("changed_cache", &symbols_project());
    let _guard = Guard(home.clone());
    let calls = std::cell::Cell::new(0);
    // Each call's answer, and whether the daemon's trace says it came from the cache.
    let changed = |args: &[&str]| -> (String, bool) {
        let mut all = vec!["impact", "--changed"];
        all.extend(args);
        let out = Command::new(env!("CARGO_BIN_EXE_beacon"))
            .args(&all)
            .current_dir(&repo)
            .env("BEACON_HOME", &home)
            .env("BEACON_REFRESH_MS", "0")
            .env("BEACON_WALK_MS", "0")
            .env("BEACON_TRACE", "1")
            .output()
            .unwrap();
        calls.set(calls.get() + 1);
        let log = std::fs::read_to_string(home.join("daemon.log")).unwrap();
        let lines: Vec<&str> = log
            .lines()
            .filter(|l| l.contains(" trace impact "))
            .collect();
        assert_eq!(lines.len(), calls.get(), "{log}");
        let last = lines[lines.len() - 1];
        assert!(last.contains(" cached="), "{last}");
        (stdout(&out), last.contains(" cached=1"))
    };
    let fresh = |args: &[&str]| {
        let (out, cached) = changed(args);
        assert!(!cached, "{args:?}: {out}");
        let (again, cached) = changed(args);
        assert!(cached, "{args:?}: {again}");
        assert_eq!(again, out);
        out
    };
    write(
        &repo,
        "src/other.ts",
        "import { parse } from './money';\nexport const p = parse('2');\n",
    );
    let text = fresh(&[]);
    assert!(text.starts_with("1 file changed against HEAD"), "{text}");
    assert!(!text.contains("run: "), "{text}");
    // Other options: each answer kept for itself, even when its text is the same.
    assert_eq!(fresh(&["--budget", "400"]), text);
    let json = fresh(&["--json"]);
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&json).unwrap()["v"],
        1
    );
    assert_eq!(changed(&[]), (text.clone(), true));
    // A profile change.
    write(
        &home,
        "profiles/repo.toml",
        "[tests]\ncommand = \"npx vitest run\"\n",
    );
    let text = fresh(&[]);
    assert!(text.contains("run: npx vitest run"), "{text}");
    // An edit of a tracked file.
    write(
        &repo,
        "src/cart.ts",
        "import { format } from './money';\nexport const show = () => format(2);\n",
    );
    let text = fresh(&[]);
    assert!(text.starts_with("2 files changed against HEAD"), "{text}");
    // A new untracked file.
    write(&repo, "src/fresh.ts", "export const fresh = 1;\n");
    let text = fresh(&[]);
    assert!(text.starts_with("3 files changed against HEAD"), "{text}");
    // The untracked file deleted again.
    std::fs::remove_file(repo.join("src/fresh.ts")).unwrap();
    let text = fresh(&[]);
    assert!(text.starts_with("2 files changed against HEAD"), "{text}");
    // A commit moves `HEAD`; the view stays the same.
    git(&repo, &["branch", "base"]);
    let base = fresh(&["--base", "base"]);
    assert!(base.starts_with("2 files changed against base"), "{base}");
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "two"]);
    assert_eq!(fresh(&[]), "nothing changed against HEAD\n");
    // The base's answer was kept under the old `HEAD`: worked out again, the same.
    assert_eq!(fresh(&["--base", "base"]), base);
    // A moved base.
    git(&repo, &["branch", "-f", "base", "HEAD"]);
    assert_eq!(fresh(&["--base", "base"]), "nothing changed against base\n");
    let ledger = stdout(&beacon(&repo, &home, &["ledger"]));
    assert!(
        ledger.contains(&format!("| impact | {} |", calls.get())),
        "{ledger}"
    );
}

/// A class is changed only when its own lines outside its methods changed: a change inside a
/// method, or a method added, reports the method alone; a new field reports the class.
#[test]
fn a_class_is_changed_only_by_its_own_lines() {
    let svc = "export class Svc {\n  run() {\n    return 1;\n  }\n}\n";
    let (_dir, repo, home) = setup(
        "changed_class",
        &[
            ("src/svc.ts", svc),
            (
                "src/use.ts",
                "import { Svc } from './svc';\nexport function go() {\n  return new Svc().run();\n}\n",
            ),
            (
                "src/other.ts",
                "import { Svc } from './svc';\nexport const make = () => new Svc();\n",
            ),
        ],
    );
    write(
        &repo,
        "src/svc.ts",
        "export class Svc {\n  run() {\n    return 2;\n  }\n\n  stop() {\n    return 0;\n  }\n}\n",
    );
    let out = changed(&Ops::open(&home).unwrap(), &repo, None);
    assert!(
        out.starts_with(
            "1 file changed against HEAD: 1 symbol changed, 1 added, 0 removed\nsrc/svc.ts:2-4  Svc.run()"
        ),
        "{out}"
    );
    assert!(
        out.contains("\nchanged, 1 use in 1 file:\n  src/use.ts:2-4  go\n"),
        "{out}"
    );
    assert!(out.contains("\nsrc/svc.ts:6-8  Svc.stop()"), "{out}");
    assert!(!out.contains("class Svc"), "{out}");

    // A new field is the class's own text.
    write(
        &repo,
        "src/svc.ts",
        "export class Svc {\n  count = 0;\n  run() {\n    return 1;\n  }\n}\n",
    );
    let out = changed(&Ops::open(&home).unwrap(), &repo, None);
    assert!(
        out.starts_with(
            "1 file changed against HEAD: 1 symbol changed, 0 added, 0 removed\nsrc/svc.ts:1-6  class Svc"
        ),
        "{out}"
    );
    assert!(
        out.contains(
            "\nchanged, 2 uses in 2 files:\n  src/other.ts:2-2  make\n  src/use.ts:2-4  go\n"
        ),
        "{out}"
    );
    assert!(!out.contains("Svc.run"), "{out}");
}

// --- The third audit: removed symbols, deleted files, `never_index`, configs ---

/// R1: a symbol removed from a file that others still import. The file's own tests and the
/// tests reaching it through its importers are named, as `impact src/money.ts` names them.
#[test]
fn a_removed_symbol_still_gets_its_files_tests() {
    let (_dir, repo, home) = setup("changed_removed", &symbols_project());
    write(
        &repo,
        "src/money.ts",
        &MONEY.replace(
            "export function parse(s: string): number {\n  return Number(s);\n}\n\n",
            "",
        ),
    );
    assert_eq!(
        changed(&Ops::open(&home).unwrap(), &repo, None),
        "1 file changed against HEAD: 0 symbols changed, 0 added, 1 removed
src/money.ts
imported by 4 files, 1 of them tests:
  src/cart.ts
  src/other.ts
  src/pay.ts
  src/money.test.ts
removed: parse (src/money.ts)
tests to run (3):
  src/money.test.ts  same name
  src/cart.test.ts  imports an importer
  src/other.test.ts  imports an importer"
    );
}

/// R1: the same for a file that no longer parses (its symbols count as removed).
#[test]
fn a_file_that_no_longer_parses_still_gets_its_tests() {
    let (_dir, repo, home) = setup("changed_unparsed", &symbols_project());
    write(
        &repo,
        "src/money.ts",
        "export function format( {\n  return 1;\n",
    );
    assert_eq!(
        changed(&Ops::open(&home).unwrap(), &repo, None),
        "1 file changed against HEAD: 0 symbols changed, 0 added, 4 removed
src/money.ts
imported by 4 files, 1 of them tests:
  src/cart.ts
  src/other.ts
  src/pay.ts
  src/money.test.ts
removed: format (src/money.ts), parse (src/money.ts), Wallet (src/money.ts), Wallet.total (src/money.ts)
tests to run (3):
  src/money.test.ts  same name
  src/cart.test.ts  imports an importer
  src/other.test.ts  imports an importer"
    );
}

/// R1: a deleted file names its same-name test and the files whose imports named it at
/// `HEAD`; a renamed one (`git mv`) is a deleted path and an added one.
#[test]
fn a_deleted_or_renamed_file_names_its_importers_and_tests() {
    let (_dir, repo, home) = setup("changed_deleted", &symbols_project());
    git(&repo, &["mv", "src/money.ts", "src/cash.ts"]);
    let h = &git(&repo, &["hash-object", "src/cash.ts"])[..7];
    let none = "added, nothing uses it and no test covers it";
    assert_eq!(
        changed(&Ops::open(&home).unwrap(), &repo, None),
        format!(
            "2 files changed against HEAD: 0 symbols changed, 4 added, 4 removed
src/cash.ts:2-4  function format(x: number): string  # Formats an amount.  [{h}]
{none}
src/cash.ts:6-8  function parse(s: string): number  [{h}]
{none}
src/cash.ts:10-14  class Wallet  [{h}]
{none}
src/cash.ts:11-13  Wallet.total(): number  [{h}]
{none}
src/money.ts
deleted, imported by 4 files, 1 of them tests:
  src/cart.ts
  src/other.ts
  src/pay.ts
  src/money.test.ts
removed: format (src/money.ts), parse (src/money.ts), Wallet (src/money.ts), Wallet.total (src/money.ts)
tests to run (3):
  src/money.test.ts  same name
  src/cart.test.ts  imports an importer
  src/other.test.ts  imports an importer"
        )
    );
}

/// R3: `never_index` content is never read. A tracked file of such a folder is untracked
/// again (`git rm --cached`); its symbol names stay out of the answer.
#[test]
fn never_index_names_stay_out_of_the_changed_answer() {
    let (_dir, repo, home) = setup(
        "changed_never",
        &[
            ("src/a.ts", "export const a = 1;\n"),
            (
                "src/secrets/keys.ts",
                "export const STRIPE_LIVE_KEY = 'sk_live_x';\nexport function rotateMasterPassword() {\n  return 1;\n}\n",
            ),
        ],
    );
    write(
        &home,
        "profiles/repo.toml",
        "[exclude]\nnever_index = [\"**/secrets/**\"]\n",
    );
    git(&repo, &["rm", "-q", "--cached", "src/secrets/keys.ts"]);
    // The path alone: nothing of its content is read.
    assert_eq!(
        changed(&Ops::open(&home).unwrap(), &repo, None),
        "1 file changed against HEAD: 0 symbols changed, 0 added, 0 removed
src/secrets/keys.ts
deleted, nothing imports src/secrets/keys.ts and no test covers it
no test covers the change"
    );
}

/// R6: create-vue's and Vite's layout: the folder's `tsconfig.json` only references
/// `tsconfig.app.json`, which sets `paths`. `tsc -b` resolves `@/lib/util` there.
#[test]
fn paths_of_a_referenced_config_resolve() {
    let (_dir, repo, home) = setup(
        "alias_references",
        &[
            (
                "tsconfig.json",
                "{\n  \"files\": [],\n  \"references\": [{ \"path\": \"./tsconfig.node.json\" }, { \"path\": \"./tsconfig.app.json\" }]\n}\n",
            ),
            (
                "tsconfig.app.json",
                "{\n  \"compilerOptions\": { \"paths\": { \"@/*\": [\"./src/*\"] } },\n  \"include\": [\"src\"]\n}\n",
            ),
            (
                "tsconfig.node.json",
                "{\"include\": [\"vite.config.ts\"]}\n",
            ),
            ("src/lib/util.ts", "export const util = 1;\n"),
            (
                "src/main.ts",
                "import { util } from '@/lib/util';\nexport const m = util;\n",
            ),
        ],
    );
    let mut store = open(&home);
    let (_, _, graph) = refresh(&mut store, &home, &repo);
    assert_eq!(graph.imports("src/main.ts"), ["src/lib/util.ts"]);
}

/// R7: a `paths` pattern matched and none of its targets is a file: TypeScript reports
/// TS2307 and does not try `baseUrl`.
#[test]
fn a_matched_pattern_without_a_file_does_not_go_on_to_base_url() {
    let (_dir, repo, home) = setup(
        "alias_matched",
        &[
            (
                "tsconfig.json",
                "{\"compilerOptions\": {\"baseUrl\": \".\", \"paths\": {\"lib/*\": [\"./nowhere/*\"]}}}\n",
            ),
            ("lib/util.ts", "export const util = 1;\n"),
            (
                "main.ts",
                "import { util } from 'lib/util';\nimport { other } from 'other';\nexport const m = util + other;\n",
            ),
            ("other.ts", "export const other = 1;\n"),
        ],
    );
    let mut store = open(&home);
    let (_, _, graph) = refresh(&mut store, &home, &repo);
    // `other` matches no pattern and still resolves under `baseUrl`.
    assert_eq!(graph.imports("main.ts"), ["other.ts"]);
}

// --- TypeScript answers pinned ---

/// Fifth audit R7: whole answers for a small TypeScript repo (a file, a function through a
/// barrel, a method, `graph.symbol` and `impact --changed`), pinned. The repo also holds a
/// `Cargo.toml` and a Rust file, so Rust's context is read beside TypeScript's. The same
/// expectations pass on `dev` before Rust had imports and uses.
#[test]
fn typescript_answers_are_pinned_r7() {
    let (_dir, repo, home) = setup(
        "pinned",
        &[
            ("Cargo.toml", "[package]\nname = \"side\"\n"),
            ("src/lib.rs", "pub fn side() {}\n"),
            (
                "web/src/money.ts",
                "export function format(x: number): string {\n  return String(x);\n}\nexport const ZERO = 0;\n",
            ),
            (
                "web/src/index.ts",
                "export * from './money';\nexport { format as fmt } from './money';\n",
            ),
            (
                "web/src/cart.ts",
                "import { fmt, ZERO } from './index';\nexport class Cart {\n  total(): string {\n    return fmt(ZERO);\n  }\n}\n",
            ),
            (
                "web/src/money.test.ts",
                "import { format } from './money';\ntest('f', () => format(2));\n",
            ),
            (
                "web/src/cart.spec.ts",
                "import { Cart } from './cart';\ntest('c', () => new Cart().total());\n",
            ),
        ],
    );
    write(
        &home,
        "profiles/repo.toml",
        "[tests]\ncommand = \"vitest run {files}\"\n",
    );
    let ops = Ops::open(&home).unwrap();
    let ask = |target: &str| -> String {
        let params = json!({"cwd": repo.to_string_lossy(), "target": target});
        ops.handle("impact", params)
            .unwrap()
            .as_str()
            .unwrap()
            .to_string()
    };
    const SEEN: &str = "from resolved imports and re-exports; not seen: uses through an object other than a namespace import (a method's through an instance are looked for only in the files that use its class), aliases not in a tsconfig or jsconfig, external packages";
    assert_eq!(
        ask("web/src/money.ts"),
        "web/src/money.ts
imported by 2 files, 1 of them tests:
  web/src/index.ts
  web/src/money.test.ts
tests to run (1):
  web/src/money.test.ts  same name
run: vitest run web/src/money.test.ts"
    );
    assert_eq!(
        ask("format"),
        format!(
            "{SEEN}
web/src/money.ts:1-3  function format(x: number): string  [d52c590]
2 uses in 2 files, 1 of them tests:
  web/src/cart.ts:3-5  Cart.total
  web/src/money.test.ts
tests to run (2):
  web/src/money.test.ts  same name
  web/src/cart.spec.ts  imports a user
run: vitest run web/src/money.test.ts web/src/cart.spec.ts"
        )
    );
    assert_eq!(
        ask("Cart.total"),
        format!(
            "approximate: users of its class that mention total, and its uses through this, super and the class's name, its subclasses' included, and as a member of any other value (x.m) in the files that use its class; {SEEN}
web/src/cart.ts:3-5  Cart.total(): string  [e8b2be1]
1 use in 1 file, 1 of them tests:
  web/src/cart.spec.ts
tests to run (1):
  web/src/cart.spec.ts  same name
run: vitest run web/src/cart.spec.ts"
        )
    );
    assert_eq!(
        ask("ZERO"),
        format!(
            "{SEEN}
web/src/money.ts:4-4  const ZERO = 0;  [d52c590]
1 use in 1 file:
  web/src/cart.ts:3-5  Cart.total
tests to run (2):
  web/src/money.test.ts  same name
  web/src/cart.spec.ts  imports a user
run: vitest run web/src/money.test.ts web/src/cart.spec.ts"
        )
    );
    let symbol = ops
        .handle(
            "graph.symbol",
            json!({"cwd": repo.to_string_lossy(), "target": "format"}),
        )
        .unwrap();
    let pointers = |v: &serde_json::Value| -> Vec<String> {
        v.as_array()
            .unwrap()
            .iter()
            .map(|x| x["pointer"].as_str().unwrap().to_string())
            .collect()
    };
    assert_eq!(
        pointers(&symbol["used_by"]),
        [
            "web/src/cart.ts:3-5  Cart.total(): string  [e8b2be1]",
            "web/src/money.test.ts"
        ]
    );
    assert!(pointers(&symbol["uses"]).is_empty());
    write(
        &repo,
        "web/src/money.ts",
        "export function format(x: number): string {\n  return String(x * 2);\n}\nexport const ZERO = 0;\nexport function round(x: number): number {\n  return x;\n}\n",
    );
    assert_eq!(
        changed(&ops, &repo, None),
        "1 file changed against HEAD: 1 symbol changed, 1 added, 0 removed
web/src/money.ts:1-3  function format(x: number): string  [47b0d87]
changed, 2 uses in 2 files, 1 of them tests:
  web/src/cart.ts:3-5  Cart.total
  web/src/money.test.ts
web/src/money.ts:5-7  function round(x: number): number  [47b0d87]
added, nothing uses it
tests to run (2):
  web/src/money.test.ts  same name
  web/src/cart.spec.ts  imports a user
run: vitest run web/src/money.test.ts web/src/cart.spec.ts"
    );
}

/// Sixth audit P7 and H2: the `run:` line keeps each test in its own runner's command, in both
/// directions, for every pair of Cargo, Python, PHP and the other runners (TypeScript's): a
/// name each language defines, with a test each, under one command of each kind.
#[test]
fn the_run_line_keeps_each_test_in_its_own_runner_p7_h2() {
    let (_dir, repo, home) = setup(
        "run_matrix",
        &[
            ("Cargo.toml", "[package]\nname = \"kit\"\n"),
            ("src/lib.rs", "pub mod tokens;\n"),
            ("src/tokens.rs", "pub fn tokens() -> usize {\n    1\n}\n"),
            (
                "tests/tokens.rs",
                "#[test]\nfn t() {\n    kit::tokens::tokens();\n}\n",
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
            (
                "composer.json",
                r#"{"autoload": {"psr-4": {"App\\": "php/src/"}}}"#,
            ),
            (
                "php/src/Tokens.php",
                "<?php\n\nnamespace App;\n\nfunction tokens(): int\n{\n    return 1;\n}\n",
            ),
            (
                "php/tests/TokensTest.php",
                "<?php\n\nnamespace App\\Tests;\n\nuse function App\\tokens;\n\nfinal class TokensTest\n{\n    public function testIt(): void\n    {\n        tokens();\n    }\n}\n",
            ),
        ],
    );
    let ops = Ops::open(&home).unwrap();
    let ends = |command: &str| {
        write(
            &home,
            "profiles/repo.toml",
            &format!("[tests]\ncommand = \"{command}\"\n"),
        );
        let params = json!({"cwd": repo.to_string_lossy(), "target": "tokens"});
        let got = ops
            .handle("impact", params)
            .unwrap()
            .as_str()
            .unwrap()
            .to_string();
        got[got.find("\nrun").expect(&got) + 1..].to_string()
    };
    const RUST: &str = "run the Rust tests: cargo test --test tokens";
    const PY: &str = "run the Python tests: pytest py/tests/test_tokens.py";
    const PHP: &str = "run the PHP tests: vendor/bin/phpunit php/tests/TokensTest.php";
    const TS: &str = "run the other tests with their own runner: web/src/tokens.test.ts";
    assert_eq!(
        ends("cargo test"),
        format!("run: cargo test\n{PY}\n{PHP}\n{TS}")
    );
    assert_eq!(
        ends("pytest {files}"),
        format!("run: pytest py/tests/test_tokens.py\n{RUST}\n{PHP}\n{TS}")
    );
    assert_eq!(
        ends("vendor/bin/phpunit {files}"),
        format!("run: vendor/bin/phpunit php/tests/TokensTest.php\n{RUST}\n{PY}\n{TS}")
    );
    assert_eq!(
        ends("npx vitest run {files}"),
        format!("run: npx vitest run web/src/tokens.test.ts\n{RUST}\n{PY}\n{PHP}")
    );
    // A command of no language's runner without `{files}` may run any of them, and is kept.
    assert_eq!(
        ends("just test"),
        format!("run: just test\n{RUST}\n{PY}\n{PHP}")
    );
}

/// A4: a symbol named as `Type::item`, `Class#m`, `$obj->m` or `Ns\Class` is found as
/// `Class.method` and `name` are (the split `locate` uses).
#[test]
fn qualified_names_find_the_same_symbols() {
    let (_dir, root, home) = setup(
        "qualified",
        &[
            (
                "src/svc.ts",
                "export class Svc {\n  static make() {\n    return new Svc();\n  }\n  run() {\n    return Svc.make();\n  }\n}\n",
            ),
            (
                "src/use.ts",
                "import { Svc } from './svc';\nexport function go() {\n  return new Svc().run();\n}\n",
            ),
        ],
    );
    let mut store = open(&home);
    let (c, repo, graph) = refresh(&mut store, &home, &root);
    let run = ask(&store, &c, &repo, &graph, "Svc.run");
    assert!(run.contains("src/use.ts:2-4  go"), "{run}");
    for q in ["Svc::run", "Svc#run", "Svc->run", "Lib\\Svc.run"] {
        assert_eq!(ask(&store, &c, &repo, &graph, q), run, "{q}");
    }
    assert_eq!(
        ask(&store, &c, &repo, &graph, "App\\Svc"),
        ask(&store, &c, &repo, &graph, "Svc")
    );
    assert_eq!(
        ask(&store, &c, &repo, &graph, "Nope::run"),
        "no file or symbol matches Nope::run"
    );
}

/// Audit 14 N2: a `#` that starts a part belongs to the name, so TypeScript's private members
/// are found by `P.#secret` and `#secret`.
#[test]
fn a_private_member_is_found_by_its_name() {
    let (_dir, root, home) = setup(
        "private",
        &[(
            "src/p.ts",
            "export class P {\n  #secret() {\n    return 1;\n  }\n  run() {\n    return this.#secret();\n  }\n}\n",
        )],
    );
    let mut store = open(&home);
    let (c, repo, graph) = refresh(&mut store, &home, &root);
    for q in ["P.#secret", "#secret"] {
        let out = ask(&store, &c, &repo, &graph, q);
        assert!(out.contains("src/p.ts:2-4  P.#secret()"), "{q}: {out}");
        assert!(out.contains("  src/p.ts:5-7  P.run"), "{q}: {out}");
    }
}

/// Decision 0083, through the daemon: the text it searches is the view's as it is now (its
/// contents are kept by hash, so an edit is read again), and the answer for a symbol nothing
/// resolves no longer names a file that stopped naming it.
#[test]
fn impact_by_text_through_the_daemon_follows_an_edit() {
    let (_dir, repo, home) = setup("by_text_cli", &by_text_project());
    let _guard = Guard(home.clone());
    let out = stdout(&beacon(&repo, &home, &["impact", "checkout"]));
    assert!(
        out.contains("in 4 files (by text, not resolved; 3 files not searched): src/cart.ts (1), src/shop.ts (2), "),
        "{out}"
    );
    write(
        &repo,
        "src/shop.ts",
        "import { pay } from './cart';\nexport function run() {\n  return pay();\n}\n",
    );
    let out = stdout(&beacon(&repo, &home, &["impact", "checkout"]));
    assert!(
        out.contains("in 3 files (by text, not resolved; 3 files not searched): src/cart.ts (1), docs/flow.md (1), src/routes.json (1)\n"),
        "{out}"
    );
}

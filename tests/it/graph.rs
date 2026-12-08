//! The symbol graph: resolution through bindings and re-exports, following edits and
//! worktrees, the cache of four; the `graph.*` methods in-process, through the CLI; and the
//! build timing (ignored). Everything runs on throwaway git repos with synthetic TypeScript.

use crate::common;

use beacon::git::{self, Checkout};
use beacon::impact::Graph;
use beacon::ops::Ops;
use beacon::store::{self, Store};
use beacon::symgraph::{Cache, SymbolGraph};
use common::{Guard, git, stdout, write};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::Instant;

/// A fresh folder holding `repo/` (with `files` committed) and `home/`.
fn setup(name: &str, files: &[(&str, &str)]) -> (PathBuf, PathBuf, PathBuf) {
    let (dir, repo) = common::repo("graph", name);
    for (path, content) in files {
        write(&repo, path, content);
    }
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "one"]);
    let home = dir.join("home");
    std::fs::create_dir_all(&home).unwrap();
    (dir, repo, home)
}

/// Syncs and indexes the worktree and builds both graphs.
fn build(store: &mut Store, root: &Path) -> (Checkout, SymbolGraph) {
    let c = git::discover(root).unwrap();
    store::sync(store, &c).unwrap();
    beacon::index::index_worktree(store, &c).unwrap();
    let graph = Graph::build(store, &c).unwrap();
    let sg = SymbolGraph::build(store, &c, &graph).unwrap();
    (c, sg)
}

/// A node as `path#name`, `path#Class.name`, or `path` for a file's own node.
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

/// What the top-level symbol `name` of `path` uses (or the file itself, for `None`).
fn uses(sg: &SymbolGraph, path: &str, name: Option<&str>) -> Vec<String> {
    let i = sg.file_of(path).expect(path);
    let id = match name {
        Some(name) => {
            let k = sg.files()[i]
                .symbols()
                .position(|s| s.name == name && s.parent.is_none())
                .expect(name);
            sg.symbol_node(i, k)
        }
        None => sg.file_node(i),
    };
    sg.uses(id).iter().map(|&t| label(sg, t)).collect()
}

fn resolution_project() -> Vec<(&'static str, &'static str)> {
    vec![
        ("pnpm-workspace.yaml", "packages:\n  - 'packages/*'\n"),
        ("packages/kit/package.json", "{\"name\": \"@acme/kit\"}\n"),
        (
            "packages/kit/src/index.ts",
            "export { tool } from './tool';\n",
        ),
        (
            "packages/kit/src/tool.ts",
            "export function tool() {\n  return 1;\n}\n",
        ),
        (
            "src/lib/a.ts",
            "export function alpha() {\n  return 1;\n}\nexport class Beta {}\n",
        ),
        ("src/lib/b.ts", "export const bravo = 2;\n"),
        (
            "src/lib/g.ts",
            "export default function gamma() {\n  return 3;\n}\n",
        ),
        (
            "src/lib/index.ts",
            "export { alpha } from './a';\nexport * from './b';\nexport { default as gammaFn } from './g';\n",
        ),
        ("src/top/index.ts", "export * from '../lib';\n"),
        ("src/cycle/one.ts", "export * from './two';\n"),
        ("src/cycle/two.ts", "export * from './one';\n"),
        ("src/plain.ts", "export const nothingHere = 1;\n"),
        (
            "src/dyn.ts",
            "const kit = await import('./lib/a.js');
const { bravo: b } = require('./lib');
export function viaDynamic() { return kit.alpha() + b; }
",
        ),
        (
            "src/users.ts",
            "import { alpha } from './lib/a';
import { alpha as viaBarrel, bravo } from './lib';
import { alpha as viaTwo } from './top';
import g from './lib/g';
import { gammaFn } from './lib';
import * as A from './lib/a';
import { tool } from '@acme/kit';
import { loop } from './cycle/one';
import { readFile } from 'node:fs';
import { missing } from './plain';
import * as P from './plain';

export function direct() { return alpha(); }
export function oneBarrel() { return viaBarrel() + bravo; }
export function twoBarrels() { return viaTwo(); }
export function defaults() { return g() + gammaFn(); }
export function member() { return new A.Beta(); }
export function workspace() { return tool(); }
export function cycle() { return loop; }
export function external() { return readFile; }
export function fileEdge() { return missing; }
export function bare() { return P; }
export function local() { return direct(); }
direct();
",
        ),
    ]
}

/// A barrel of twelve `export *` whose last file defines `w11`, and a chain of ten files each
/// re-exporting the next, the last defining `deep`.
fn wide_and_deep() -> Vec<(String, String)> {
    let mut files = Vec::new();
    let mut barrel = String::new();
    for i in 0..12 {
        barrel.push_str(&format!(
            "export * from './w{i}';
"
        ));
        files.push((
            format!("src/wide/w{i}.ts"),
            format!(
                "export const w{i} = {i};
"
            ),
        ));
    }
    files.push(("src/wide/index.ts".to_string(), barrel));
    for i in 0..9 {
        files.push((
            format!("src/chain/c{i}.ts"),
            format!(
                "export * from './c{}';
",
                i + 1
            ),
        ));
    }
    files.push((
        "src/chain/c9.ts".to_string(),
        "export const deep = 1;
"
        .to_string(),
    ));
    files.push((
        "src/far.ts".to_string(),
        "import { w11 } from './wide';
import { deep as eight } from './chain/c1';
import { deep as nine } from './chain/c0';
export function wide() { return w11; }
export function eightHops() { return eight; }
export function nineHops() { return nine; }
"
        .to_string(),
    ));
    files
}

#[test]
fn each_use_resolves_through_bindings_and_re_exports() {
    let extra = wide_and_deep();
    let mut files = resolution_project();
    files.extend(extra.iter().map(|(a, b)| (a.as_str(), b.as_str())));
    let (_dir, repo, home) = setup("resolve", &files);
    let mut store = Store::open(&home.join("index.db")).unwrap();
    let (_, sg) = build(&mut store, &repo);
    let u = |name: &str| uses(&sg, "src/users.ts", Some(name));
    assert_eq!(u("direct"), ["src/lib/a.ts#alpha"]);
    // A renamed import through one barrel, and `export *`.
    assert_eq!(u("oneBarrel"), ["src/lib/a.ts#alpha", "src/lib/b.ts#bravo"]);
    // Through two barrels.
    assert_eq!(u("twoBarrels"), ["src/lib/a.ts#alpha"]);
    // A default export under another local name, directly and re-exported by name.
    assert_eq!(u("defaults"), ["src/lib/g.ts#gamma"]);
    // A namespace member.
    assert_eq!(u("member"), ["src/lib/a.ts#Beta"]);
    // A workspace package's entry re-exports it.
    assert_eq!(u("workspace"), ["packages/kit/src/tool.ts#tool"]);
    // A cycle of barrels ends at the file found.
    assert_eq!(u("cycle"), ["src/cycle/one.ts"]);
    // An external package is dropped.
    assert!(u("external").is_empty());
    // A file found but no such export, and a namespace used bare: the file.
    assert_eq!(u("fileEdge"), ["src/plain.ts"]);
    assert_eq!(u("bare"), ["src/plain.ts"]);
    // A top-level symbol of the same file, and a use outside every symbol.
    assert_eq!(u("local"), ["src/users.ts#direct"]);
    assert_eq!(uses(&sg, "src/users.ts", None), ["src/users.ts#direct"]);
    // A dynamic import's binding wins over the top-level const it declares.
    assert_eq!(
        uses(&sg, "src/dyn.ts", Some("viaDynamic")),
        ["src/lib/a.ts#alpha", "src/lib/b.ts#bravo"]
    );
    // Every `export *` of a wide barrel is looked at; at most 8 re-exports deep.
    let far = |name: &str| uses(&sg, "src/far.ts", Some(name));
    assert_eq!(far("wide"), ["src/wide/w11.ts#w11"]);
    assert_eq!(far("eightHops"), ["src/chain/c9.ts#deep"]);
    assert_eq!(far("nineHops"), ["src/chain/c0.ts"]);
    // Users are the reverse edges.
    let a = sg.file_of("src/lib/a.ts").unwrap();
    let users: Vec<String> = sg
        .used_by(sg.symbol_node(a, 0))
        .iter()
        .map(|&t| label(&sg, t))
        .collect();
    assert_eq!(
        users,
        [
            "src/dyn.ts#viaDynamic",
            "src/users.ts#direct",
            "src/users.ts#oneBarrel",
            "src/users.ts#twoBarrels"
        ]
    );
}

/// Decision 0051: `this.m`, `super.m` and `C.m` reach the class's methods of that name.
#[test]
fn members_through_this_super_and_the_class_name_reach_methods() {
    let files = [
        (
            "src/base.ts",
            "export class Base {\n  start() {\n    return 1;\n  }\n}\nexport function start() {\n  return 0;\n}\n",
        ),
        (
            "src/shape.ts",
            "import { Base } from './base';
export interface Shape {
  area(): number;
}
export class Shape extends Base {
  scale = this.unit();
  unit() {
    return 1;
  }
  get size() {
    return this.area();
  }
  set size(v: number) {
    this.area();
  }
  area() {
    return this.size + super.start() + Shape.make();
  }
  static make() {
    return this.build();
  }
  static build() {
    return 2;
  }
}
class Local {
  run() {}
}
export class Child extends Local {
  run() {
    return super.run() + this.size;
  }
}
",
        ),
        (
            "src/plain.js",
            "export default class {\n  first() {\n    return this.second();\n  }\n  second() {}\n}\n",
        ),
    ];
    let (_dir, repo, home) = setup("members", &files);
    let mut store = Store::open(&home.join("index.db")).unwrap();
    let (_, sg) = build(&mut store, &repo);
    // The node of `Class.name` (the first of the name) in `path`.
    let method = |path: &str, class: &str, name: &str| {
        let i = sg.file_of(path).expect(path);
        let k = sg.files()[i]
            .symbols()
            .position(|s| s.name == name && s.parent.as_deref() == Some(class))
            .expect(name);
        sg.symbol_node(i, k)
    };
    let labels = |ids: &[u32]| ids.iter().map(|&t| label(&sg, t)).collect::<Vec<_>>();
    let shape = |name: &str| labels(sg.uses(method("src/shape.ts", "Shape", name)));
    // A field initializer is the class's; `interface Shape` before the class changes nothing.
    let i = sg.file_of("src/shape.ts").unwrap();
    let class = sg.files()[i]
        .symbols()
        .position(|s| s.name == "Shape" && s.kind == "class")
        .unwrap();
    assert_eq!(
        labels(sg.uses(sg.symbol_node(i, class))),
        ["src/base.ts#Base", "src/shape.ts#Shape.unit"]
    );
    // A read of an accessor reaches the getter and the setter; `Shape.make()` is a use of the
    // class too.
    assert_eq!(shape("size"), ["src/shape.ts#Shape.area"]);
    assert_eq!(
        shape("area"),
        [
            "src/base.ts#Base.start",
            "src/shape.ts#Shape",
            "src/shape.ts#Shape.size",
            "src/shape.ts#Shape.size",
            "src/shape.ts#Shape.make"
        ]
    );
    // Static methods through `this` and through the class's name.
    assert_eq!(shape("make"), ["src/shape.ts#Shape.build"]);
    // `super.run()` of a class of the file; `this.size` is no member of `Child`.
    assert_eq!(
        labels(sg.uses(method("src/shape.ts", "Child", "run"))),
        ["src/shape.ts#Local.run"]
    );
    // JavaScript, an anonymous default class.
    assert_eq!(
        labels(sg.uses(method("src/plain.js", "default", "first"))),
        ["src/plain.js#default.second"]
    );
    // The function `start` is not reached by `super.start()`.
    let base = sg.file_of("src/base.ts").unwrap();
    assert!(sg.used_by(sg.symbol_node(base, 2)).is_empty());
}

/// Twelfth audit T1: a method that binds its class's name, or the name its class extends,
/// through a dynamic import does not send `this.m` or `super.m` into the imported file. Since
/// decision 0078 `super.m` is read from the class's own base, as the language reads it, so the
/// method's binding does not change it: `super.shared()` reaches this file's `Local.shared`.
#[test]
fn a_method_binding_the_class_name_takes_no_member_use_elsewhere() {
    let files = [
        (
            "src/other.ts",
            "export class Shadow {\n  a() {}\n}\nexport class Local {\n  shared() {}\n}\n",
        ),
        (
            "src/cases.ts",
            "class Local {
  shared() {}
}
export class Shadow extends Local {
  a() {}
  async b() {
    const { Shadow } = await import('./other');
    return [Shadow, this.a()];
  }
  async c() {
    const { Local } = await import('./other');
    return [Local, super.shared()];
  }
}
",
        ),
    ];
    let (_dir, repo, home) = setup("shadow", &files);
    let mut store = Store::open(&home.join("index.db")).unwrap();
    let (_, sg) = build(&mut store, &repo);
    let i = sg.file_of("src/cases.ts").unwrap();
    let method = |name: &str| {
        let k = sg.files()[i]
            .symbols()
            .position(|s| s.name == name && s.parent.as_deref() == Some("Shadow"))
            .expect(name);
        let ids = sg.uses(sg.symbol_node(i, k));
        ids.iter().map(|&t| label(&sg, t)).collect::<Vec<_>>()
    };
    // Only the bare read of the binding reaches the other file.
    assert_eq!(method("b"), ["src/other.ts#Shadow"]);
    assert_eq!(
        method("c"),
        ["src/cases.ts#Local.shared", "src/other.ts#Local"]
    );
    let other = sg.file_of("src/other.ts").unwrap();
    for k in [1, 3] {
        assert!(sg.used_by(sg.symbol_node(other, k)).is_empty());
    }
}

/// Decision 0078: a TypeScript or JavaScript project whose classes inherit methods across files.
fn inherited_project() -> Vec<(&'static str, &'static str)> {
    vec![
        (
            "src/base.ts",
            "export class Root {
  deep() {
    return 0;
  }
  static create() {
    return 1;
  }
}
export class Base extends Root {
  fee() {
    return 1;
  }
  total() {
    return 2;
  }
}
export class Other {
  fee() {
    return 3;
  }
}
",
        ),
        (
            "src/cart.ts",
            "import { Base } from './base';
import * as shop from './base';
import { Widget } from 'widgets';

export class Cart extends Base {
  handler = () => this.fee();
  total() {
    return this.fee() + this.deep() + super.total();
  }
  static make() {
    return this.create() + Cart.create();
  }
}
export class Override extends Base {
  fee() {
    return 9;
  }
  go() {
    return this.fee();
  }
}
export class Arrow extends Base {
  fee = () => 4;
  go() {
    return this.fee();
  }
}
export class Sized extends shop.Base {
  go() {
    return this.fee();
  }
}
export class Component extends Widget {
  mount() {
    return this.setState();
  }
}
class Ping extends Pong {
  go() {
    return this.loop();
  }
}
class Pong extends Ping {
  back() {
    return this.loop();
  }
}
",
        ),
        (
            "src/grand.ts",
            "import { Cart } from './cart';
export class Grand extends Cart {
  go() {
    return super.fee() + super.total();
  }
}
",
        ),
        (
            "src/merged.ts",
            "export interface Merged {
  fee(): number;
}
export class Merged {
  fee() {
    return 1;
  }
}
",
        ),
        (
            "src/user.ts",
            "import { Merged } from './merged';
export class Uses extends Merged {
  go() {
    return this.fee();
  }
}
",
        ),
        (
            "src/tool.js",
            "import { Base } from './base';
export class Tool extends Base {
  go() {
    return this.deep();
  }
}
export default class extends Base {
  run() {
    return this.fee();
  }
}
",
        ),
    ]
}

/// Decision 0078: a call through `this` (or the class's name) of a member the class does not
/// declare reaches the nearest base class declaring it, across files and in JavaScript: through
/// an imported base, a namespace's (`extends shop.Base`), a base's base, a static method through
/// a static `this`, a field initializer's arrow function, and `super.m` past a base that does
/// not declare `m`. The class's own method wins over its base's, and so does its own field (an
/// arrow function), with no edge; an unrelated class with a `fee` gets none; a base imported from
/// a package and a cycle of bases give nothing. A base whose name first reaches an interface
/// merged with a class of that name is the class.
#[test]
fn inherited_methods_reach_the_nearest_base_class() {
    let (_dir, repo, home) = setup("inherited", &inherited_project());
    let mut store = Store::open(&home.join("index.db")).unwrap();
    let (_, sg) = build(&mut store, &repo);
    let node = |path: &str, class: &str, name: Option<&str>| {
        let i = sg.file_of(path).expect(path);
        let k = sg.files()[i]
            .symbols()
            .position(|s| match name {
                Some(name) => s.name == name && s.parent.as_deref() == Some(class),
                None => s.name == class && s.parent.is_none(),
            })
            .expect(class);
        sg.symbol_node(i, k)
    };
    let labels = |ids: &[u32]| ids.iter().map(|&t| label(&sg, t)).collect::<Vec<_>>();
    let used = |path: &str, class: &str, name: &str| labels(sg.uses(node(path, class, Some(name))));
    let c = "src/cart.ts";
    assert_eq!(
        labels(sg.uses(node(c, "Cart", None))),
        ["src/base.ts#Base", "src/base.ts#Base.fee"]
    );
    assert_eq!(
        used(c, "Cart", "total"),
        [
            "src/base.ts#Root.deep",
            "src/base.ts#Base.fee",
            "src/base.ts#Base.total"
        ]
    );
    assert_eq!(
        used(c, "Cart", "make"),
        ["src/base.ts#Root.create", "src/cart.ts#Cart"]
    );
    assert_eq!(used(c, "Override", "go"), ["src/cart.ts#Override.fee"]);
    assert!(used(c, "Arrow", "go").is_empty());
    assert_eq!(used(c, "Sized", "go"), ["src/base.ts#Base.fee"]);
    assert!(used(c, "Component", "mount").is_empty());
    assert!(used(c, "Ping", "go").is_empty());
    assert!(used(c, "Pong", "back").is_empty());
    assert_eq!(
        used("src/grand.ts", "Grand", "go"),
        ["src/base.ts#Base.fee", "src/cart.ts#Cart.total"]
    );
    assert_eq!(used("src/tool.js", "Tool", "go"), ["src/base.ts#Root.deep"]);
    // A base whose import reaches `interface Merged`, merged with `class Merged`: the class
    // (audit 44 WO3).
    assert_eq!(
        used("src/user.ts", "Uses", "go"),
        ["src/merged.ts#Merged.fee"]
    );
    assert_eq!(
        used("src/tool.js", "default", "run"),
        ["src/base.ts#Base.fee"]
    );
    assert_eq!(
        labels(sg.used_by(node("src/base.ts", "Base", Some("fee")))),
        [
            "src/cart.ts#Cart",
            "src/cart.ts#Cart.total",
            "src/cart.ts#Sized.go",
            "src/grand.ts#Grand.go",
            "src/tool.js#default.run"
        ]
    );
    assert!(
        sg.used_by(node("src/base.ts", "Other", Some("fee")))
            .is_empty()
    );
}

/// Decision 0078: `impact` of a method of a base's base lists the subclasses' methods calling it
/// through `this` in other files, TypeScript and JavaScript, and `impact --changed` names them
/// as the changed method's users.
#[test]
fn impact_of_a_typescript_base_method_lists_its_subclass_callers() {
    let (_dir, repo, home) = setup("inherited_impact", &inherited_project());
    let ops = Ops::open(&home).unwrap();
    let answer = impact_text(&ops, &repo, "Root.deep");
    assert!(
        answer.contains(
            "\n2 uses in 2 files:\n  src/cart.ts:7-9  Cart.total\n  src/tool.js:3-5  Tool.go\n"
        ),
        "{answer}"
    );
    let text = std::fs::read_to_string(repo.join("src/base.ts")).unwrap();
    write(
        &repo,
        "src/base.ts",
        &text.replacen("return 0;", "return 7;", 1),
    );
    let changed = impact_text(&ops, &repo, "--changed");
    assert!(
        changed.contains(
            "\nchanged, 2 uses in 2 files:\n  src/cart.ts:7-9  Cart.total\n  src/tool.js:3-5  Tool.go\n"
        ),
        "{changed}"
    );
}

#[test]
fn a_dynamic_import_inside_a_symbol_binds_the_name_there_only() {
    let files = [
        (
            "src/reg.ts",
            "export function load() { return 1; }
export function local() { return load(); }
export async function lazy() {
  const { load } = await import('./plugin');
  return load();
}
export function handler() {}
export { handler as h };
export async function other() {
  const { handler } = await import('./plugin');
  return handler();
}
",
        ),
        (
            "src/plugin.ts",
            "export function load() { return 2; }
export function handler() {}
",
        ),
        (
            "src/user.ts",
            "import { h } from './reg';
export function u() { return h(); }
",
        ),
    ];
    let (_dir, repo, home) = setup("dyn-owner", &files);
    let mut store = Store::open(&home.join("index.db")).unwrap();
    let (_, sg) = build(&mut store, &repo);
    let u = |name: &str| uses(&sg, "src/reg.ts", Some(name));
    assert_eq!(u("local"), ["src/reg.ts#load"]);
    assert_eq!(u("lazy"), ["src/plugin.ts#load"]);
    assert_eq!(u("other"), ["src/plugin.ts#handler"]);
    // The export of a local name never goes through a binding declared inside a symbol.
    assert_eq!(uses(&sg, "src/user.ts", Some("u")), ["src/reg.ts#handler"]);
}

#[test]
fn a_sub_path_of_a_workspace_package_reaches_the_file_it_names() {
    let files = [
        (
            "pnpm-workspace.yaml",
            "packages:
  - 'packages/*'
",
        ),
        (
            "packages/kit/package.json",
            "{\"name\": \"@acme/kit\"}
",
        ),
        (
            "packages/kit/src/index.ts",
            "export function helper() {}
export function only() {}
export { reexported } from './re';
",
        ),
        (
            "packages/kit/src/re.ts",
            "export function reexported() {}
",
        ),
        (
            "packages/kit/src/sql.ts",
            "export function sql() {}
",
        ),
        (
            "packages/kit/src/deep.ts",
            "export function helper() {}
export function only() {}
",
        ),
        (
            "src/user.ts",
            "import { helper, only } from '@acme/kit/src/deep';
import { reexported } from '@acme/kit/gone';
import { sql } from '@acme/kit/sql';
export function u() { return helper(); }
export function v() { return only(); }
export function w() { return reexported(); }
export function s() { return sql(); }
",
        ),
    ];
    let (_dir, repo, home) = setup("sub-path", &files);
    let mut store = Store::open(&home.join("index.db")).unwrap();
    let (_, sg) = build(&mut store, &repo);
    let u = |name: &str| uses(&sg, "src/user.ts", Some(name));
    assert_eq!(u("u"), ["packages/kit/src/deep.ts#helper"]);
    assert_eq!(u("v"), ["packages/kit/src/deep.ts#only"]);
    // Under the package's `src/`.
    assert_eq!(u("s"), ["packages/kit/src/sql.ts#sql"]);
    // No such file: the name is looked up in the package's entry, through its re-exports.
    assert_eq!(u("w"), ["packages/kit/src/re.ts#reexported"]);
}

/// Wave 10.1: a binding through a tsconfig path alias reaches the symbol, through a barrel too;
/// a specifier the aliases do not name still goes to the workspace package.
#[test]
fn a_binding_through_a_tsconfig_alias_reaches_the_symbol() {
    let files = [
        (
            "tsconfig.json",
            "{\n  \"compilerOptions\": {\n    \"baseUrl\": \".\",\n    // aliases\n    \"paths\": {\"@/*\": [\"src/*\"], \"@kit\": [\"src/kit/index.ts\"],},\n  },\n}\n",
        ),
        ("pnpm-workspace.yaml", "packages:\n  - 'packages/*'\n"),
        ("packages/kit/package.json", "{\"name\": \"@kit/real\"}\n"),
        ("packages/kit/src/index.ts", "export function real() {}\n"),
        ("src/kit/index.ts", "export * from './tool';\n"),
        ("src/kit/tool.ts", "export function tool() {}\n"),
        ("src/lib/a.ts", "export function alpha() {}\n"),
        (
            "src/user.ts",
            "import { alpha } from '@/lib/a';
import { tool } from '@kit';
import { alpha as viaBase } from 'src/lib/a';
import { real } from '@kit/real';
export function u() { return alpha() + tool() + viaBase() + real(); }
",
        ),
    ];
    let (_dir, repo, home) = setup("alias", &files);
    let mut store = Store::open(&home.join("index.db")).unwrap();
    let (_, sg) = build(&mut store, &repo);
    assert_eq!(
        uses(&sg, "src/user.ts", Some("u")),
        [
            "packages/kit/src/index.ts#real",
            "src/kit/tool.ts#tool",
            "src/lib/a.ts#alpha",
        ]
    );
}

#[test]
fn a_binding_to_no_file_of_the_graph_falls_back_to_the_top_level_symbol() {
    let files = [
        (
            "src/cjs.js",
            "const path = require('path');
const cfg = require('./data.json');
function f() { return path.join(cfg.a); }
",
        ),
        (
            "src/data.json",
            "{\"a\": 1}
",
        ),
    ];
    let (_dir, repo, home) = setup("no-file", &files);
    let mut store = Store::open(&home.join("index.db")).unwrap();
    let (_, sg) = build(&mut store, &repo);
    assert_eq!(
        uses(&sg, "src/cjs.js", Some("f")),
        ["src/cjs.js#path", "src/cjs.js#cfg"]
    );
}

#[test]
fn a_file_seen_for_one_name_is_looked_at_again_for_another() {
    let files = [
        (
            "src/barrel.ts",
            "export * from './a';
export * from './b';
",
        ),
        (
            "src/a.ts",
            "export * from './c';
",
        ),
        (
            "src/b.ts",
            "export { baz as bar } from './c';
",
        ),
        (
            "src/c.ts",
            "export const baz = 1;
",
        ),
        (
            "src/user.ts",
            "import { bar } from './barrel';
export function u() { return bar; }
",
        ),
    ];
    let (_dir, repo, home) = setup("per-name", &files);
    let mut store = Store::open(&home.join("index.db")).unwrap();
    let (_, sg) = build(&mut store, &repo);
    assert_eq!(uses(&sg, "src/user.ts", Some("u")), ["src/c.ts#baz"]);
}

#[test]
fn the_first_export_star_offering_a_name_wins() {
    let files = [
        (
            "src/barrel.ts",
            "export * from './plain';
export * from './inner';
export * from './y';
",
        ),
        (
            "src/plain.ts",
            "export const other = 1;
",
        ),
        (
            "src/inner.ts",
            "export * from './x';
",
        ),
        (
            "src/x.ts",
            "export const v = 1;
",
        ),
        (
            "src/y.ts",
            "export const v = 2;
export const w = 3;
",
        ),
        (
            "src/user.ts",
            "import { v, w } from './barrel';
export function u() { return v; }
export function t() { return w; }
",
        ),
    ];
    let (_dir, repo, home) = setup("first-star", &files);
    let mut store = Store::open(&home.join("index.db")).unwrap();
    let (_, sg) = build(&mut store, &repo);
    assert_eq!(uses(&sg, "src/user.ts", Some("u")), ["src/x.ts#v"]);
    assert_eq!(uses(&sg, "src/user.ts", Some("t")), ["src/y.ts#w"]);
}

#[test]
fn an_overloaded_function_is_not_used_by_its_own_file() {
    let files = [
        (
            "src/over.ts",
            "export function over(a: string): string;
export function over(a: number): number;
export function over(a: any) { return a; }
",
        ),
        (
            "src/overuser.ts",
            "import { over } from './over';
export function ou() { return over(1); }
",
        ),
    ];
    let (_dir, repo, home) = setup("overload", &files);
    let mut store = Store::open(&home.join("index.db")).unwrap();
    let (_, sg) = build(&mut store, &repo);
    let f = sg.file_of("src/over.ts").unwrap();
    let users: Vec<String> = sg
        .used_by(sg.symbol_node(f, 0))
        .iter()
        .map(|&t| label(&sg, t))
        .collect();
    assert_eq!(users, ["src/overuser.ts#ou"]);
    assert!(uses(&sg, "src/over.ts", None).is_empty());
}

#[test]
fn at_most_four_symbol_graphs_are_kept() {
    let mut cache: Cache<u32> = Cache::default();
    for (i, root) in ["a", "b", "c", "d"].iter().enumerate() {
        assert_eq!(cache.peek(root, 1), None);
        cache.put(root, 1, std::sync::Arc::new(i as u32));
    }
    // Asking for `a` again makes it the most recent; `e` then drops `b`.
    assert_eq!(cache.peek("a", 1).as_deref(), Some(&0));
    cache.put("e", 1, std::sync::Arc::new(4));
    assert_eq!(cache.roots(), ["c", "d", "a", "e"]);
    // Another view of `c` is not the one kept; the new one replaces it.
    assert_eq!(cache.peek("c", 2), None);
    cache.put("c", 2, std::sync::Arc::new(9));
    assert_eq!(cache.peek("c", 2).as_deref(), Some(&9));
    assert_eq!(cache.roots(), ["d", "a", "e", "c"]);
    cache.forget("a");
    assert_eq!(cache.roots(), ["d", "e", "c"]);
}

// --- The graph.* methods ---

/// Two modules by the manifest adapter (`shop` declares `core`, `admin` declares nothing but
/// imports it, `core` declares `shop` without importing it), and a file in no module.
fn modules_project() -> Vec<(&'static str, &'static str)> {
    vec![
        (
            "src/core/manifest.ts",
            "export default { kind: 'domain', uses: ['shop'] };\n",
        ),
        (
            "src/core/price.ts",
            "export function price(n: number): number {\n  return n;\n}\n",
        ),
        ("src/core/index.ts", "export * from './price';\n"),
        (
            "src/shop/manifest.ts",
            "export default { kind: 'feature', requires: ['core'] };\n",
        ),
        (
            "src/shop/cart.ts",
            "import { price } from '../core';\n\nexport function total(): number {\n  return price(2);\n}\n",
        ),
        (
            "src/shop/cart.test.ts",
            "import { total } from './cart';\ntest('t', () => total());\n",
        ),
        (
            "src/admin/manifest.ts",
            "export default { kind: 'feature' };\n",
        ),
        (
            "src/admin/report.ts",
            "import { price } from '../core/price';\n\nexport const report = () => price(1);\n",
        ),
        (
            "src/loose.ts",
            "// mentions price, imports nothing\nexport const loose = 'price';\n",
        ),
    ]
}

const MANIFEST_PROFILE: &str = "[modules]\nadapter = \"manifest\"\nroots = [\"src/*\"]\n";

fn ask(ops: &Ops, root: &Path, method: &str, mut params: Value) -> Value {
    params["cwd"] = json!(root.to_string_lossy());
    ops.handle(method, params).unwrap()
}

#[test]
fn graph_modules_with_declared_and_undeclared_needs() {
    let (_dir, repo, home) = setup("modules", &modules_project());
    write(&home, "profiles/repo.toml", MANIFEST_PROFILE);
    let ops = Ops::open(&home).unwrap();
    let v = ask(&ops, &repo, "graph.modules", json!({}));
    let root = git::discover(&repo).unwrap().root;
    assert_eq!(
        v,
        json!({
            "worktree": root,
            "adapter": "manifest",
            "modules": [
                {"name": "admin", "kind": "feature", "files": 2, "symbols": 1},
                {"name": "core", "kind": "domain", "files": 3, "symbols": 1},
                {"name": "shop", "kind": "feature", "files": 3, "symbols": 1},
            ],
            "edges": [
                {"from": "admin", "to": "core", "imports": 1, "uses": 1, "declared": false},
                {"from": "core", "to": "shop", "imports": 0, "uses": 0, "declared": true},
                {"from": "shop", "to": "core", "imports": 1, "uses": 1, "declared": true},
            ],
            "unassigned": 1,
        })
    );
    assert_eq!(
        beacon::graph::render("graph.modules", &v),
        "modules (3):
  admin  (feature, 2 code files, 1 symbol)
  core  (domain, 3 code files, 1 symbol)
  shop  (feature, 3 code files, 1 symbol)
edges (3):
  admin -> core  (1 imports, 1 uses)  undeclared
  core -> shop  (0 imports, 0 uses)
  shop -> core  (1 imports, 1 uses)
unassigned: 1 code or test file in no module"
    );

    let m = ask(&ops, &repo, "graph.module", json!({"module": "core"}));
    assert_eq!(
        m,
        json!({
            "module": {"name": "core", "kind": "domain", "files": 3, "symbols": 1},
            "files": [
                {"path": "src/core/index.ts", "kind": "code", "symbols": 0, "in": 1, "out": 1},
                {"path": "src/core/price.ts", "kind": "code", "symbols": 1, "in": 2, "out": 0},
            ],
            "edges": [[0, 1]],
            "outside": [
                {"module": "admin", "in": 1, "out": 0},
                {"module": "shop", "in": 1, "out": 0},
            ],
            "more": 0,
        })
    );
    let err = ops
        .handle(
            "graph.module",
            json!({"cwd": repo.to_string_lossy(), "module": "nope"}),
        )
        .unwrap_err();
    assert!(
        format!("{err:#}").contains("no module named nope; modules: admin, core, shop"),
        "{err:#}"
    );

    let f = ask(
        &ops,
        &repo,
        "graph.file",
        json!({"path": "src\\core\\price.ts"}),
    );
    let hash = git(&repo, &["hash-object", "src/core/price.ts"]);
    assert_eq!(
        f,
        json!({
            "worktree": root, "path": "src/core/price.ts", "module": "core", "kind": "code", "lines": 3,
            "hash": hash, "symbols_total": 1,
            "symbols": [{
                "name": "price", "parent": null, "kind": "function", "start": 1, "end": 3,
                "exported": true, "uses": 0, "used_by": 2,
                "target": "src/core/price.ts:1-3#price",
                "pointer": format!(
                    "src/core/price.ts:1-3  function price(n: number): number  [{}]",
                    &hash[..7]
                ),
            }],
            "imports": [],
            "importers": [
                {"path": "src/admin/report.ts", "module": "admin"},
                {"path": "src/core/index.ts", "module": "core"},
            ],
            "imports_total": 0,
            "importers_total": 2,
        })
    );

    let s = ask(&ops, &repo, "graph.symbol", json!({"target": "price"}));
    assert_eq!(s["symbol"]["path"], json!("src/core/price.ts"));
    assert_eq!(s["matches"].as_array().unwrap().len(), 1);
    let users: Vec<(&str, &str)> = s["used_by"]
        .as_array()
        .unwrap()
        .iter()
        .map(|n| (n["path"].as_str().unwrap(), n["name"].as_str().unwrap()))
        .collect();
    assert_eq!(
        users,
        [
            ("src/admin/report.ts", "report"),
            ("src/shop/cart.ts", "total")
        ]
    );
    assert_eq!(s["used_by_total"], json!(2));
    // A line inside a symbol names it; a test file's own uses are a node without a name.
    let t = ask(
        &ops,
        &repo,
        "graph.symbol",
        json!({"target": "src/shop/cart.ts:4"}),
    );
    assert_eq!(t["symbol"]["name"], json!("total"));
    assert_eq!(
        t["used_by"],
        json!([{
            "name": null, "parent": null, "kind": "file", "path": "src/shop/cart.test.ts",
            "start": null, "end": null, "signature": null, "module": "shop", "exported": false,
            "hash": git(&repo, &["hash-object", "src/shop/cart.test.ts"]),
            "target": "src/shop/cart.test.ts", "pointer": "src/shop/cart.test.ts",
        }])
    );

    let found = ask(&ops, &repo, "graph.find", json!({"query": "PRI"}));
    assert_eq!(found["symbols"][0]["name"], json!("price"));
    assert_eq!(
        found["files"],
        json!([{"path": "src/core/price.ts", "module": "core", "target": "src/core/price.ts"}])
    );
}

#[test]
fn graph_methods_without_a_profile() {
    let (_dir, repo, home) = setup("no_profile", &modules_project());
    let ops = Ops::open(&home).unwrap();
    let v = ask(&ops, &repo, "graph.modules", json!({}));
    assert_eq!(v["modules"], json!([]));
    assert_eq!(v["edges"], json!([]));
    assert_eq!(v["unassigned"], json!(9));
    let err = ops
        .handle(
            "graph.module",
            json!({"cwd": repo.to_string_lossy(), "module": "core"}),
        )
        .unwrap_err();
    assert!(format!("{err:#}").contains("no modules"), "{err:#}");
    let f = ask(
        &ops,
        &repo,
        "graph.file",
        json!({"path": "src/core/price.ts"}),
    );
    assert_eq!(f["module"], Value::Null);
    assert_eq!(f["importers_total"], json!(2));
}

#[test]
fn a_name_several_files_define_gives_matches_to_pick_from() {
    let (_dir, repo, home) = setup(
        "matches",
        &[
            ("src/a.ts", "function run() {}\n"),
            ("src/b.ts", "export function run() {}\n"),
            ("src/c.ts", "export class Job {\n  run() {}\n}\n"),
        ],
    );
    let ops = Ops::open(&home).unwrap();
    let v = ask(&ops, &repo, "graph.symbol", json!({"target": "run"}));
    assert_eq!(v["symbol"], Value::Null);
    let paths: Vec<&str> = v["matches"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["path"].as_str().unwrap())
        .collect();
    // Top-level symbols only, exported first, then by path.
    assert_eq!(paths, ["src/b.ts", "src/a.ts"]);
    let m = ask(&ops, &repo, "graph.symbol", json!({"target": "Job.run"}));
    assert_eq!(m["symbol"]["parent"], json!("Job"));
    let none = ask(&ops, &repo, "graph.symbol", json!({"target": "nothing"}));
    assert_eq!(none["matches"], json!([]));
    assert_eq!(none["symbol"], Value::Null);
}

#[test]
fn graph_symbol_gives_the_chosen_symbols_pointer_line() {
    let (_dir, repo, home) = setup("pointer", &modules_project());
    let ops = Ops::open(&home).unwrap();
    let hash = git(&repo, &["hash-object", "src/core/price.ts"]);
    let s = ask(&ops, &repo, "graph.symbol", json!({"target": "price"}));
    assert_eq!(
        s["symbol"]["pointer"],
        json!(format!(
            "src/core/price.ts:1-3  function price(n: number): number  [{}]",
            &hash[..7]
        ))
    );
    // The line `beacon graph symbol` prints first, and one `read` takes.
    let text = beacon::graph::render("graph.symbol", &s);
    assert_eq!(text.lines().next(), s["symbol"]["pointer"].as_str());
    // A file's own node: its path. Neighbours and matches carry theirs too.
    let f = ask(
        &ops,
        &repo,
        "graph.symbol",
        json!({"target": "src/shop/cart.test.ts"}),
    );
    assert_eq!(f["symbol"]["pointer"], json!("src/shop/cart.test.ts"));
    assert_eq!(
        s["used_by"][0]["pointer"],
        json!(format!(
            "src/admin/report.ts:3-3  const report = () => price(1);  [{}]",
            &git(&repo, &["hash-object", "src/admin/report.ts"])[..7]
        ))
    );
}

#[test]
fn graph_lists_are_capped() {
    let mut files: Vec<(String, String)> = vec![(
        "src/hub/hub.ts".into(),
        "export function hub(): number {\n  return 1;\n}\n".into(),
    )];
    for i in 0..205 {
        files.push((
            format!("src/hub/user{i:03}.ts"),
            format!("import {{ hub }} from './hub';\nexport function user{i:03}() {{\n  return hub();\n}}\n"),
        ));
    }
    let refs: Vec<(&str, &str)> = files
        .iter()
        .map(|(a, b)| (a.as_str(), b.as_str()))
        .collect();
    let (_dir, repo, home) = setup("caps", &refs);
    write(
        &home,
        "profiles/repo.toml",
        "[modules]\nadapter = \"directory\"\nroots = [\"src/*\"]\n",
    );
    let ops = Ops::open(&home).unwrap();
    let m = ask(&ops, &repo, "graph.module", json!({"module": "hub"}));
    assert_eq!(m["files"].as_array().unwrap().len(), 200);
    assert_eq!(m["more"], json!(6));
    assert_eq!(m["files"][0]["path"], json!("src/hub/hub.ts"));
    assert_eq!(m["files"][0]["in"], json!(205));
    let f = ask(&ops, &repo, "graph.file", json!({"path": "src/hub/hub.ts"}));
    assert_eq!(f["importers"].as_array().unwrap().len(), 100);
    assert_eq!(f["importers_total"], json!(205));
    let s = ask(&ops, &repo, "graph.symbol", json!({"target": "hub"}));
    assert_eq!(s["used_by"].as_array().unwrap().len(), 100);
    assert_eq!(s["used_by_total"], json!(205));
    let found = ask(&ops, &repo, "graph.find", json!({"query": "user"}));
    assert_eq!(found["symbols"].as_array().unwrap().len(), 20);
    assert_eq!(found["files"].as_array().unwrap().len(), 20);
    let few = ask(
        &ops,
        &repo,
        "graph.find",
        json!({"query": "user", "limit": 3}),
    );
    assert_eq!(few["symbols"].as_array().unwrap().len(), 3);
}

// --- Through the CLI ---

fn beacon(dir: &Path, home: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_beacon"))
        .args(args)
        .current_dir(dir)
        .env("BEACON_HOME", home)
        .env("BEACON_REFRESH_MS", "0")
        .output()
        .unwrap()
}

#[test]
fn graph_through_the_cli_follows_an_edit() {
    let (_dir, repo, home) = setup("cli", &modules_project());
    let _guard = Guard(home.clone());
    write(&home, "profiles/repo.toml", MANIFEST_PROFILE);
    let text = stdout(&beacon(&repo, &home, &["graph", "modules"]));
    assert!(
        text.contains("\n  admin -> core  (1 imports, 1 uses)  undeclared\n"),
        "{text}"
    );
    let json: Value = serde_json::from_str(&stdout(&beacon(
        &repo,
        &home,
        &["graph", "modules", "--json"],
    )))
    .unwrap();
    assert_eq!(json["unassigned"], json!(1));
    let hash = &git(&repo, &["hash-object", "src/core/price.ts"])[..7];
    assert_eq!(
        stdout(&beacon(&repo, &home, &["graph", "symbol", "price"])),
        format!(
            "src/core/price.ts:1-3  function price(n: number): number  [{hash}]
uses (0):
used by (2):
  src/admin/report.ts:3-3  const report = () => price(1);  [{}]
  src/shop/cart.ts:3-5  function total(): number  [{}]
",
            &git(&repo, &["hash-object", "src/admin/report.ts"])[..7],
            &git(&repo, &["hash-object", "src/shop/cart.ts"])[..7],
        )
    );
    // A use added to an uncommitted file is in the next answer.
    write(
        &repo,
        "src/loose.ts",
        "import { price } from './core';\nexport const loose = price(3);\n",
    );
    let after = stdout(&beacon(&repo, &home, &["graph", "symbol", "price"]));
    assert!(after.contains("used by (3):\n"), "{after}");
    assert!(
        after.contains("\n  src/loose.ts:2-2  const loose"),
        "{after}"
    );
    let file = stdout(&beacon(
        &repo,
        &home,
        &["graph", "file", "src/core/price.ts"],
    ));
    assert!(
        file.starts_with("src/core/price.ts  (module core, code, 3 lines)\nsymbols (1):\n"),
        "{file}"
    );
    let module = stdout(&beacon(&repo, &home, &["graph", "module", "core"]));
    assert!(
        module.starts_with("module core (domain): 3 code files, 1 symbol\n"),
        "{module}"
    );
    let found = stdout(&beacon(&repo, &home, &["graph", "find", "cart"]));
    assert!(
        found.contains("files (2):\n  src/shop/cart.test.ts  (shop)\n  src/shop/cart.ts  (shop)"),
        "{found}"
    );
    // Graph methods are not agent tool calls: no ledger rows.
    let ledger = stdout(&beacon(&repo, &home, &["ledger"]));
    assert!(!ledger.contains("graph"), "{ledger}");
}

#[test]
fn a_second_worktree_gets_its_own_graph() {
    let (dir, repo, home) = setup("worktrees", &modules_project());
    let _guard = Guard(home.clone());
    let wt2 = dir.join("wt2");
    git(
        &repo,
        &["worktree", "add", "-q", "-b", "two", wt2.to_str().unwrap()],
    );
    write(
        &wt2,
        "src/admin/report.ts",
        "export const report = () => 1;\n",
    );
    let users = |root: &Path| -> u64 {
        let out = stdout(&beacon(
            root,
            &home,
            &["graph", "symbol", "price", "--json"],
        ));
        let v: Value = serde_json::from_str(&out).unwrap();
        v["used_by_total"].as_u64().unwrap()
    };
    assert_eq!(users(&repo), 2);
    assert_eq!(users(&wt2), 1);
    assert_eq!(users(&repo), 2);
}

/// Builds the symbol graph of a generated repo of 10,000 files in 100 folders, each folder
/// with a barrel, every file using three symbols of other files (one through a barrel). Run
/// with `cargo test --release --test it graph:: -- --ignored --nocapture`.
#[test]
#[ignore]
fn symbol_graph_build_timing() {
    let (_dir, repo, home) = setup("timing", &[("README.md", "x\n")]);
    for d in 0..100 {
        let mut barrel = String::new();
        for k in 0..100 {
            let i = d * 100 + k;
            barrel.push_str(&format!("export * from './f{i}';\n"));
            let a = (i * 7 + 131) % 10_000;
            let b = (i * 13 + 17) % 10_000;
            let c = (i * 31 + 3) % 10_000;
            let text = format!(
                "import {{ fn{a} }} from '../d{}/f{a}';
import {{ fn{b} }} from '../d{}';
import {{ Type{c} }} from '../d{}/f{c}.js';
import {{ external }} from 'some-package';

export interface Type{i} {{
  id: string;
  next?: Type{c};
}}

export function fn{i}(x: Type{i}): number {{
  const local = fn{a}(x) + fn{b}(x);
  return local + external(x);
}}

export class Service{i} {{
  run(input: Type{i}): number {{
    return fn{i}(input) + fn{b}(input);
  }}
}}
",
                a / 100,
                b / 100,
                c / 100,
            );
            write(&repo, &format!("src/d{d}/f{i}.ts"), &text);
        }
        write(&repo, &format!("src/d{d}/index.ts"), &barrel);
    }
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "many"]);
    let mut store = Store::open(&home.join("index.db")).unwrap();
    let c = git::discover(&repo).unwrap();
    store::sync(&mut store, &c).unwrap();
    let stats = beacon::index::index_worktree(&mut store, &c).unwrap();
    println!(
        "indexed {} files, {} symbols, {} ms",
        stats.indexed, stats.symbols, stats.millis
    );
    let graph = Graph::build(&store, &c).unwrap();
    let mut times = Vec::new();
    let mut sg = SymbolGraph::default();
    // The first build reads the symbols into the store's memory, as a fresh daemon's would.
    for _ in 0..5 {
        let start = Instant::now();
        sg = SymbolGraph::build(&store, &c, &graph).unwrap();
        times.push(start.elapsed().as_secs_f64() * 1000.0);
    }
    println!("first build: {:.1} ms", times[0]);
    let mut warm = times[1..].to_vec();
    warm.sort_by(f64::total_cmp);
    println!(
        "later builds: median {:.1} ms (min {:.1}, max {:.1})",
        warm[1], warm[0], warm[3]
    );
    println!(
        "graph: {} nodes, {} edges, {:.1} MB own, {:.1} MB of symbols shared with the store",
        sg.node_count(),
        sg.edge_count(),
        sg.bytes() as f64 / 1e6,
        sg.symbol_bytes() as f64 / 1e6
    );
}

#[test]
fn a_paused_repo_is_refused() {
    let (_dir, repo, home) = setup("paused", &modules_project());
    let ops = Ops::open(&home).unwrap();
    let cwd = repo.to_string_lossy().to_string();
    ops.handle("repo.add", json!({"cwd": cwd, "path": cwd}))
        .unwrap();
    ops.handle("repo.pause", json!({"cwd": cwd, "repo": cwd}))
        .unwrap();
    let err = ops
        .handle("graph.modules", json!({ "cwd": cwd }))
        .unwrap_err();
    assert!(
        format!("{err:#}").contains("Beacon is paused for this repository"),
        "{err:#}"
    );
}

/// The generated repo of `symbol_graph_build_timing`: 10,000 files in 100 folders with a
/// barrel each, every file using three symbols of other files, one through a barrel.
fn timing_corpus(name: &str) -> (PathBuf, PathBuf, PathBuf) {
    let (dir, repo, home) = setup(name, &[("README.md", "x\n")]);
    for d in 0..100 {
        let mut barrel = String::new();
        for k in 0..100 {
            let i = d * 100 + k;
            barrel.push_str(&format!("export * from './f{i}';\n"));
            let (a, b, c) = (
                (i * 7 + 131) % 10_000,
                (i * 13 + 17) % 10_000,
                (i * 31 + 3) % 10_000,
            );
            let text = format!(
                "import {{ fn{a} }} from '../d{}/f{a}';
import {{ fn{b} }} from '../d{}';
import {{ Type{c} }} from '../d{}/f{c}.js';
import {{ external }} from 'some-package';

export interface Type{i} {{
  id: string;
  next?: Type{c};
}}

export function fn{i}(x: Type{i}): number {{
  const local = fn{a}(x) + fn{b}(x);
  return local + external(x);
}}

export class Service{i} {{
  run(input: Type{i}): number {{
    return fn{i}(input) + fn{b}(input);
  }}
}}
",
                a / 100,
                b / 100,
                c / 100,
            );
            write(&repo, &format!("src/d{d}/f{i}.ts"), &text);
        }
        write(&repo, &format!("src/d{d}/index.ts"), &barrel);
    }
    write(
        &home,
        "profiles/repo.toml",
        "[modules]\nadapter = \"directory\"\nroots = [\"src/*\"]\n",
    );
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "many"]);
    (dir, repo, home)
}

/// The median of `runs` calls of `f`, in milliseconds.
fn median_ms(runs: usize, mut f: impl FnMut()) -> f64 {
    let mut times: Vec<f64> = (0..runs)
        .map(|_| {
            let start = Instant::now();
            f();
            start.elapsed().as_secs_f64() * 1000.0
        })
        .collect();
    times.sort_by(f64::total_cmp);
    times[runs / 2]
}

/// Per call times of the graph methods and `impact` on the corpus of `timing_corpus`, through
/// an in-process daemon handler that does not refresh between calls, and the import graph's
/// rebuild. Run alone, with
/// `cargo test --release --test it graph::graph_methods_timing -- --ignored --nocapture`.
#[test]
#[ignore]
fn graph_methods_timing() {
    // SAFETY: an ignored test run on its own; nothing else reads the environment meanwhile.
    unsafe { std::env::set_var("BEACON_REFRESH_MS", "600000") };
    let (_dir, repo, home) = timing_corpus("methods_timing");
    let ops = Ops::open(&home).unwrap();
    let start = Instant::now();
    ask(&ops, &repo, "index", json!({}));
    println!("index: {:.0} ms", start.elapsed().as_secs_f64() * 1000.0);
    let start = Instant::now();
    ask(&ops, &repo, "graph.symbol", json!({"target": "fn5000"}));
    println!(
        "first graph.symbol (both graphs built): {:.1} ms",
        start.elapsed().as_secs_f64() * 1000.0
    );
    let runs = 21;
    let ms = median_ms(runs, || {
        ask(&ops, &repo, "graph.modules", json!({}));
    });
    println!("graph.modules: median {ms:.1} ms");
    for q in ["f", "fn", "service", "fn500", "zzzz"] {
        let ms = median_ms(runs, || {
            ask(&ops, &repo, "graph.find", json!({ "query": q }));
        });
        println!("graph.find {q:?}: median {ms:.1} ms");
    }
    for t in ["fn5000", "Service42.run", "src/d50/f5000.ts"] {
        let ms = median_ms(runs, || {
            ask(&ops, &repo, "impact", json!({ "target": t }));
        });
        println!("impact {t:?}: median {ms:.1} ms");
    }
    let ms = median_ms(runs, || {
        ask(&ops, &repo, "graph.symbol", json!({"target": "fn5000"}));
    });
    println!("graph.symbol \"fn5000\": median {ms:.1} ms");
    let store = Store::open(&home.join("index.db")).unwrap();
    let c = git::discover(&repo).unwrap();
    let ms = median_ms(5, || {
        Graph::build(&store, &c).unwrap();
    });
    println!("import graph rebuild: median {ms:.1} ms");
}

/// `graph.map` on the corpus of `timing_corpus` (10,100 code files): the first answer, the
/// warm one, and the size of its JSON. Run alone, with
/// `cargo test --release --test it graph::graph_map_timing -- --ignored --nocapture`.
#[test]
#[ignore]
fn graph_map_timing() {
    // SAFETY: an ignored test run on its own; nothing else reads the environment meanwhile.
    unsafe { std::env::set_var("BEACON_REFRESH_MS", "600000") };
    let (_dir, repo, home) = timing_corpus("map_timing");
    let ops = Ops::open(&home).unwrap();
    ask(&ops, &repo, "index", json!({}));
    let start = Instant::now();
    let v = ask(&ops, &repo, "graph.map", json!({}));
    println!(
        "first graph.map (both graphs built): {:.1} ms",
        start.elapsed().as_secs_f64() * 1000.0
    );
    println!(
        "{} files, {} links, {} more",
        v["files"].as_array().unwrap().len(),
        v["links"].as_array().unwrap().len() / 2,
        v["more"]
    );
    let ms = median_ms(21, || {
        ask(&ops, &repo, "graph.map", json!({}));
    });
    println!("graph.map: median {ms:.1} ms");
    let ms = median_ms(21, || {
        serde_json::to_string(&ask(&ops, &repo, "graph.map", json!({}))).unwrap();
    });
    println!("graph.map with its JSON written: median {ms:.1} ms");
    println!(
        "answer: {} bytes of JSON (compact), {} pretty-printed (`--json`)",
        serde_json::to_string(&v).unwrap().len(),
        serde_json::to_string_pretty(&v).unwrap().len()
    );
}

/// `impact --changed` on the corpus of `timing_corpus` after changing five files: two
/// functions edited (one staged), a function added, a file deleted, an untracked file. Run
/// alone, with
/// `cargo test --release --test it graph::impact_changed_timing -- --ignored --nocapture`.
#[test]
#[ignore]
fn impact_changed_timing() {
    // SAFETY: an ignored test run on its own; nothing else reads the environment meanwhile.
    unsafe { std::env::set_var("BEACON_REFRESH_MS", "600000") };
    let (_dir, repo, home) = timing_corpus("changed_timing");
    let ops = Ops::open(&home).unwrap();
    ask(&ops, &repo, "index", json!({}));
    let edit = |path: &str, from: &str, to: &str| {
        let full = repo.join(path);
        let text = std::fs::read_to_string(&full).unwrap();
        std::fs::write(&full, text.replacen(from, to, 1)).unwrap();
    };
    edit("src/d50/f5000.ts", "return local +", "return 1 + local +");
    edit("src/d12/f1234.ts", "return local +", "return 2 + local +");
    git(&repo, &["add", "src/d12/f1234.ts"]);
    edit(
        "src/d70/f7000.ts",
        "export class Service7000",
        "export function extra7000() {\n  return 0;\n}\n\nexport class Service7000",
    );
    std::fs::remove_file(repo.join("src/d99/f9999.ts")).unwrap();
    write(
        &repo,
        "src/d1/fresh.ts",
        "import { fn100 } from './f100';\nexport function fresh() {\n  return fn100({ id: 'x' });\n}\n",
    );
    ask(&ops, &repo, "index", json!({}));
    let call = || ask(&ops, &repo, "impact", json!({"target": "--changed"}));
    let start = Instant::now();
    let out = call();
    println!(
        "first impact --changed (both graphs built): {:.1} ms",
        start.elapsed().as_secs_f64() * 1000.0
    );
    println!("{}", out.as_str().unwrap().lines().next().unwrap());
    let ms = median_ms(21, || {
        call();
    });
    println!("impact --changed: median {ms:.1} ms");
}

/// Decision 0055: `impact --changed` on the corpus of `timing_corpus` with 2,000 files changed,
/// as text, as JSON and as JSON against a base: the first call, then the median of repeated
/// calls with nothing changed, and how long the answer takes to turn into the line the daemon
/// writes. Prints the daemon's trace lines of the calls.
#[test]
#[ignore]
fn impact_changed_repeat_timing() {
    // SAFETY: an ignored test run on its own; nothing else reads the environment meanwhile.
    unsafe {
        std::env::set_var("BEACON_REFRESH_MS", "600000");
        std::env::set_var("BEACON_TRACE", "1");
    }
    let (_dir, repo, home) = timing_corpus("changed_repeat");
    let ops = Ops::open(&home).unwrap();
    ask(&ops, &repo, "index", json!({}));
    for i in (0..10_000).step_by(5) {
        let full = repo.join(format!("src/d{}/f{i}.ts", i / 100));
        let text = std::fs::read_to_string(&full).unwrap();
        std::fs::write(
            &full,
            text.replacen("return local +", "return 1 + local +", 1),
        )
        .unwrap();
    }
    ask(&ops, &repo, "index", json!({}));
    for (what, params) in [
        ("text", json!({"target": "--changed"})),
        ("json", json!({"target": "--changed", "json": true})),
        (
            "json --base HEAD",
            json!({"target": "--changed", "json": true, "base": "HEAD"}),
        ),
    ] {
        let call = || ask(&ops, &repo, "impact", params.clone());
        let start = Instant::now();
        let out = call();
        let first = start.elapsed().as_secs_f64() * 1000.0;
        let start = Instant::now();
        let line = out.to_string();
        let write = start.elapsed().as_secs_f64() * 1000.0;
        let repeat = median_ms(5, || {
            call();
        });
        println!(
            "{what}: first {first:.1} ms, repeated median {repeat:.1} ms, answer {} bytes \
             serialized in {write:.1} ms",
            line.len()
        );
    }
    let log = std::fs::read_to_string(home.join("daemon.log")).unwrap();
    for l in log.lines().filter(|l| l.contains(" trace impact ")) {
        println!("{}", l.split_once(" trace ").unwrap().1);
    }
}

// --- The second audit: graphs follow the indexed state, and what is kept with them ---

/// `src/a.ts` defines `alpha`; `src/b.ts` and `src/secret/c.ts` use it, and `c.ts` also
/// defines `gammaOnly`.
fn secret_project() -> Vec<(&'static str, &'static str)> {
    vec![
        ("src/a.ts", "export function alpha() {\n  return 1;\n}\n"),
        (
            "src/b.ts",
            "import { alpha } from './a';\nexport function useB() {\n  return alpha();\n}\n",
        ),
        (
            "src/secret/c.ts",
            "import { alpha } from '../a';\nexport function useC() {\n  return alpha();\n}\nexport function gammaOnly() {\n  return 2;\n}\n",
        ),
    ]
}

const NEVER_SECRET: &str = "[exclude]\nnever_index = [\"src/secret/**\"]\n";

/// `impact` of `target` through the in-process handler.
fn impact_text(ops: &Ops, root: &Path, target: &str) -> String {
    ask(ops, root, "impact", json!({ "target": target }))
        .as_str()
        .unwrap()
        .to_string()
}

/// G1: a `never_index` pattern added after the graphs were built takes the excluded file out
/// of both graphs.
#[test]
fn graphs_follow_a_never_index_pattern_added() {
    let (_dir, repo, home) = setup("never_added", &secret_project());
    let ops = Ops::open(&home).unwrap();
    ask(&ops, &repo, "index", json!({}));
    assert!(impact_text(&ops, &repo, "alpha").contains("2 uses in 2 files"));
    assert_eq!(
        ask(&ops, &repo, "graph.symbol", json!({"target": "alpha"}))["used_by_total"],
        json!(2)
    );
    write(&home, "profiles/repo.toml", NEVER_SECRET);
    ask(&ops, &repo, "index", json!({}));
    let text = impact_text(&ops, &repo, "alpha");
    assert!(text.contains("1 use in 1 file:"), "{text}");
    assert!(!text.contains("src/secret/c.ts"), "{text}");
    assert_eq!(
        ask(&ops, &repo, "graph.symbol", json!({"target": "alpha"}))["used_by_total"],
        json!(1)
    );
    let file = impact_text(&ops, &repo, "src/a.ts");
    assert!(file.contains("imported by 1 file:"), "{file}");
    let c = ask(
        &ops,
        &repo,
        "graph.file",
        json!({"path": "src/secret/c.ts"}),
    );
    assert_eq!(c["symbols_total"], json!(0), "{c}");
}

/// G1: a `never_index` pattern taken out brings the file back into both graphs.
#[test]
fn graphs_follow_a_never_index_pattern_removed() {
    let (_dir, repo, home) = setup("never_removed", &secret_project());
    write(&home, "profiles/repo.toml", NEVER_SECRET);
    let ops = Ops::open(&home).unwrap();
    ask(&ops, &repo, "index", json!({}));
    assert!(impact_text(&ops, &repo, "alpha").contains("1 use in 1 file:"));
    assert!(impact_text(&ops, &repo, "src/a.ts").contains("imported by 1 file:"));
    std::fs::remove_file(home.join("profiles/repo.toml")).unwrap();
    ask(&ops, &repo, "index", json!({}));
    let text = impact_text(&ops, &repo, "alpha");
    assert!(text.contains("2 uses in 2 files"), "{text}");
    assert!(text.contains("src/secret/c.ts:2-4  useC"), "{text}");
    assert_eq!(
        ask(&ops, &repo, "graph.symbol", json!({"target": "alpha"}))["used_by_total"],
        json!(2)
    );
    let file = impact_text(&ops, &repo, "src/a.ts");
    assert!(file.contains("imported by 2 files:"), "{file}");
}

/// G1: a file whose content could not be read is left pending; once it is indexed, the graphs
/// built without it are not served again.
#[test]
fn graphs_follow_a_file_left_pending_and_indexed_later() {
    let (_dir, repo, home) = setup("pending", &secret_project());
    // The blob of `c.ts` goes missing from the object database, as in a partial clone.
    let hash = git(&repo, &["hash-object", "src/secret/c.ts"]);
    let object = repo.join(".git/objects").join(&hash[..2]).join(&hash[2..]);
    std::fs::remove_file(&object).unwrap();
    let ops = Ops::open(&home).unwrap();
    let report = ask(&ops, &repo, "index", json!({}));
    assert!(
        report.as_str().unwrap().contains("1 left pending"),
        "{report}"
    );
    assert!(impact_text(&ops, &repo, "alpha").contains("1 use in 1 file:"));
    git(&repo, &["hash-object", "-w", "src/secret/c.ts"]);
    let report = ask(&ops, &repo, "index", json!({}));
    assert!(
        report.as_str().unwrap().contains("0 left pending"),
        "{report}"
    );
    let text = impact_text(&ops, &repo, "alpha");
    assert!(text.contains("2 uses in 2 files"), "{text}");
    assert_eq!(
        ask(&ops, &repo, "graph.symbol", json!({"target": "alpha"}))["used_by_total"],
        json!(2)
    );
}

/// G2: `graph.find` while a file is excluded, then the pattern taken out: the file's symbols
/// are found again by `graph.find` and `impact`.
#[test]
fn graph_find_on_an_excluded_file_leaves_no_trace() {
    let (_dir, repo, home) = setup("find_excluded", &secret_project());
    let ops = Ops::open(&home).unwrap();
    ask(&ops, &repo, "index", json!({}));
    ask(&ops, &repo, "graph.symbol", json!({"target": "alpha"}));
    write(&home, "profiles/repo.toml", NEVER_SECRET);
    ask(&ops, &repo, "index", json!({}));
    let found = ask(&ops, &repo, "graph.find", json!({"query": "gammaOnly"}));
    assert_eq!(found["symbols"], json!([]), "{found}");
    std::fs::remove_file(home.join("profiles/repo.toml")).unwrap();
    ask(&ops, &repo, "index", json!({}));
    let found = ask(&ops, &repo, "graph.find", json!({"query": "gammaOnly"}));
    assert_eq!(found["symbols"][0]["name"], json!("gammaOnly"), "{found}");
    let text = impact_text(&ops, &repo, "gammaOnly");
    assert!(text.contains("src/secret/c.ts:5-7"), "{text}");
}

/// G2: the store keeps no symbols in memory for a blob that is not indexed yet, so its
/// symbols are found once it is.
#[test]
fn the_symbol_cache_keeps_nothing_for_a_blob_not_indexed() {
    let (_dir, repo, home) = setup("symbol_cache", &secret_project());
    let mut store = Store::open(&home.join("index.db")).unwrap();
    let c = git::discover(&repo).unwrap();
    store::sync(&mut store, &c).unwrap();
    let id = store.worktree_id(&c.root).unwrap().unwrap();
    let blobs: Vec<i64> = store::files(&store, id)
        .unwrap()
        .iter()
        .map(|f| f.blob_id)
        .collect();
    assert!(
        store::symbols_named_like_in(&store, &blobs, "alpha")
            .unwrap()
            .is_empty()
    );
    beacon::index::index_worktree(&mut store, &c).unwrap();
    let found = store::symbols_named_like_in(&store, &blobs, "alpha").unwrap();
    assert_eq!(found.len(), 1);
}

/// G18: `impact` and `graph.symbol` look a name up the same way, so they name the same
/// symbols in the same order, also for methods and for several matches in one file.
#[test]
fn impact_and_graph_symbol_agree_on_what_a_name_names() {
    let (_dir, repo, home) = setup(
        "agree",
        &[
            ("src/a.ts", "function run() {}\n"),
            ("src/b.ts", "export function run() {}\n"),
            ("src/c.ts", "export class Job {\n  run() {}\n}\n"),
            (
                "src/d.ts",
                "class One {\n  go() {}\n}\nexport class Two {\n  go() {}\n}\n",
            ),
            ("src/e.ts", "class Three {\n  go() {}\n}\n"),
        ],
    );
    let ops = Ops::open(&home).unwrap();
    for name in ["run", "Job.run", "go", "Two.go"] {
        let text = impact_text(&ops, &repo, name);
        let heads: Vec<String> = text
            .lines()
            .filter(|l| !l.starts_with(' ') && l.ends_with(']'))
            .map(|l| l.split("  ").next().unwrap().to_string())
            .collect();
        let v = ask(&ops, &repo, "graph.symbol", json!({ "target": name }));
        let mut firsts: Vec<String> = Vec::new();
        for m in v["matches"].as_array().unwrap() {
            let path = m["path"].as_str().unwrap();
            if !firsts.iter().any(|f| f.starts_with(&format!("{path}:"))) {
                firsts.push(format!("{path}:{}-{}", m["start"], m["end"]));
            }
        }
        assert_eq!(heads, firsts, "{name}: {text}\n{v}");
        if firsts.len() == 1 {
            let s = &v["symbol"];
            assert_eq!(
                format!(
                    "{}:{}-{}",
                    s["path"].as_str().unwrap(),
                    s["start"],
                    s["end"]
                ),
                firsts[0]
            );
        }
    }
}

/// U1 (daemon side): every node of every `graph.*` answer carries a `target` that names that
/// node alone, also when symbols share a line range or a name or path holds odd characters.
#[test]
fn every_node_has_a_target_that_names_it_alone() {
    let (_dir, repo, home) = setup(
        "targets",
        &[
            ("pkg/pair.ts", "export const aa = 1, bb = 2;\n"),
            (
                "pkg/oneline.ts",
                "export class OneLine { m(): number { return 1; } }\n",
            ),
            ("pkg/two.ts", "class A { m() {} } class B { m() {} }\n"),
            (
                "odd dir/my#file é+%.ts",
                "export function $weird_é() {\n  return 1;\n}\nexport class P {\n  #secret() {\n    return 1;\n  }\n  run() {\n    return this.#secret() + $weird_é();\n  }\n}\n",
            ),
            (
                "pkg/use.ts",
                "import { aa, bb } from './pair';\nimport { $weird_é } from '../odd dir/my#file é+%';\nexport function both() {\n  return aa + bb + $weird_é();\n}\n",
            ),
        ],
    );
    let ops = Ops::open(&home).unwrap();
    let mut nodes: Vec<Value> = Vec::new();
    for path in [
        "pkg/pair.ts",
        "pkg/oneline.ts",
        "pkg/two.ts",
        "odd dir/my#file é+%.ts",
        "pkg/use.ts",
    ] {
        let f = ask(&ops, &repo, "graph.file", json!({ "path": path }));
        let symbols = f["symbols"].as_array().unwrap().clone();
        assert!(!symbols.is_empty(), "{f}");
        for mut s in symbols {
            s["path"] = json!(path);
            nodes.push(s);
        }
        // A file's own node: its path.
        let own = ask(&ops, &repo, "graph.symbol", json!({ "target": path }));
        assert_eq!(own["symbol"]["kind"], json!("file"), "{own}");
        assert_eq!(own["symbol"]["target"], json!(path));
    }
    let both = ask(&ops, &repo, "graph.symbol", json!({"target": "both"}));
    nodes.extend(both["uses"].as_array().unwrap().iter().cloned());
    nodes.push(both["symbol"].clone());
    let found = ask(&ops, &repo, "graph.find", json!({"query": "m"}));
    nodes.extend(found["symbols"].as_array().unwrap().iter().cloned());
    let found = ask(&ops, &repo, "graph.find", json!({"query": "odd"}));
    assert_eq!(found["files"][0]["target"], json!("odd dir/my#file é+%.ts"));
    let mut targets = std::collections::HashSet::new();
    for n in &nodes {
        let target = n["target"].as_str().unwrap_or_else(|| panic!("{n}"));
        targets.insert(target.to_string());
        let v = ask(&ops, &repo, "graph.symbol", json!({ "target": target }));
        let s = &v["symbol"];
        assert_eq!(
            (
                &s["path"],
                &s["name"],
                &s["parent"],
                &s["start"],
                &s["target"]
            ),
            (
                &n["path"],
                &n["name"],
                &n["parent"],
                &n["start"],
                &json!(target)
            ),
            "{target}: {v}"
        );
        assert!(
            s["pointer"].as_str().unwrap().contains("  ["),
            "{target}: {v}"
        );
    }
    // aa and bb, OneLine and OneLine.m, A.m and B.m each have their own target.
    for t in [
        "pkg/pair.ts:1-1#aa",
        "pkg/pair.ts:1-1#bb",
        "pkg/oneline.ts:1-1#OneLine",
        "pkg/oneline.ts:1-1#OneLine.m",
        "pkg/two.ts:1-1#A.m",
        "pkg/two.ts:1-1#B.m",
    ] {
        assert!(targets.contains(t), "{t}: {targets:?}");
    }
}

/// G8: several matches in one file are named; `matches` and `graph.find` give totals.
#[test]
fn graph_symbol_and_find_give_totals_and_name_other_matches() {
    let mut files: Vec<(String, String)> = vec![(
        "src/two.ts".into(),
        "class One {\n  run() {}\n}\nclass Two {\n  run() {}\n}\n".into(),
    )];
    for i in 0..5 {
        files.push((
            format!("src/user{i}.ts"),
            format!("export function user{i}() {{}}\n"),
        ));
    }
    let refs: Vec<(&str, &str)> = files
        .iter()
        .map(|(a, b)| (a.as_str(), b.as_str()))
        .collect();
    let (_dir, repo, home) = setup("totals", &refs);
    let ops = Ops::open(&home).unwrap();
    let v = ask(&ops, &repo, "graph.symbol", json!({"target": "run"}));
    assert_eq!(v["symbol"]["parent"], json!("One"));
    assert_eq!(v["matches_total"], json!(2));
    let text = beacon::graph::render("graph.symbol", &v);
    let two = v["matches"][1]["pointer"].as_str().unwrap();
    assert!(two.contains("Two.run"), "{v}");
    assert!(
        text.ends_with(&format!("other matches in this file (1):\n  {two}")),
        "{text}"
    );
    let found = ask(
        &ops,
        &repo,
        "graph.find",
        json!({"query": "user", "limit": 2}),
    );
    assert_eq!(found["symbols"].as_array().unwrap().len(), 2);
    assert_eq!(found["symbols_total"], json!(5));
    assert_eq!(found["files_total"], json!(5));
    let text = beacon::graph::render("graph.find", &found);
    assert!(text.starts_with("symbols (5):\n"), "{text}");
    assert!(text.contains("\n  … 3 more\nfiles (5):\n"), "{text}");
}

/// G11: a pointer whose hash is not the file's is answered and said to be stale; `limit` is
/// capped at 100.
#[test]
fn a_stale_pointer_is_answered_and_said_to_be_stale() {
    let mut files: Vec<(String, String)> = vec![(
        "src/a.ts".into(),
        "export function alpha() {\n  return 1;\n}\n".into(),
    )];
    for i in 0..120 {
        files.push((
            format!("src/x{i:03}.ts"),
            format!("export const x{i:03} = 1;\n"),
        ));
    }
    let refs: Vec<(&str, &str)> = files
        .iter()
        .map(|(a, b)| (a.as_str(), b.as_str()))
        .collect();
    let (_dir, repo, home) = setup("stale_pointer", &refs);
    let ops = Ops::open(&home).unwrap();
    let fresh = ask(&ops, &repo, "graph.symbol", json!({"target": "alpha"}));
    let pointer = fresh["symbol"]["pointer"].as_str().unwrap().to_string();
    let v = ask(&ops, &repo, "graph.symbol", json!({ "target": pointer }));
    assert_eq!(v["stale"], json!(false));
    let old = format!("{}[0000000]", &pointer[..pointer.len() - 9]);
    let v = ask(&ops, &repo, "graph.symbol", json!({ "target": old }));
    assert_eq!(v["symbol"]["name"], json!("alpha"));
    assert_eq!(v["stale"], json!(true));
    let text = beacon::graph::render("graph.symbol", &v);
    assert_eq!(
        text.lines().next(),
        Some(
            "stale pointer: src/a.ts changed since it was made; answered for the lines it names now"
        )
    );
    let all = ask(
        &ops,
        &repo,
        "graph.find",
        json!({"query": "x", "limit": u64::MAX}),
    );
    assert_eq!(all["symbols"].as_array().unwrap().len(), 100);
    assert_eq!(all["files"].as_array().unwrap().len(), 100);
}

/// G9: with no modules the text says whether there is no adapter or which one found none.
/// G10: the text counts code files (tests included), not every file as `pack` does.
#[test]
fn the_module_text_names_the_adapter_and_counts_code_files() {
    let (_dir, repo, home) = setup(
        "no_modules_adapter",
        &[
            ("src/a.ts", "export const a = 1;\n"),
            ("src/a.test.ts", "test('a', () => {});\n"),
        ],
    );
    let ops = Ops::open(&home).unwrap();
    let v = ask(&ops, &repo, "graph.modules", json!({}));
    assert_eq!(v["adapter"], Value::Null);
    assert_eq!(
        beacon::graph::render("graph.modules", &v),
        "no modules (no profile with a module adapter); 2 code and test files"
    );
    write(
        &home,
        "profiles/repo.toml",
        "[modules]\nadapter = \"directory\"\nroots = [\"src/*\"]\n",
    );
    let v = ask(&ops, &repo, "graph.modules", json!({}));
    assert_eq!(v["adapter"], json!("directory"));
    assert_eq!(
        beacon::graph::render("graph.modules", &v),
        "no modules (the directory adapter found none); 2 code and test files"
    );
    write(
        &home,
        "profiles/repo.toml",
        "[modules]\nadapter = \"directory\"\nroots = [\"src\"]\n",
    );
    let v = ask(&ops, &repo, "graph.modules", json!({}));
    let text = beacon::graph::render("graph.modules", &v);
    assert!(text.contains("  src  (2 code files, 1 symbol)"), "{text}");
    let m = ask(&ops, &repo, "graph.module", json!({"module": "src"}));
    let text = beacon::graph::render("graph.module", &m);
    assert!(
        text.starts_with("module src: 2 code files, 1 symbol"),
        "{text}"
    );
}

/// G14: the module graph's answer is kept with the graphs and dies with them: a profile that
/// gives other modules, and an edit, are in the next answer.
#[test]
fn the_kept_module_graph_follows_the_profile_and_the_view() {
    let (_dir, repo, home) = setup("modules_kept", &modules_project());
    write(&home, "profiles/repo.toml", MANIFEST_PROFILE);
    let ops = Ops::open(&home).unwrap();
    let names = |v: &Value| -> Vec<String> {
        v["modules"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m["name"].as_str().unwrap().to_string())
            .collect()
    };
    let first = ask(&ops, &repo, "graph.modules", json!({}));
    assert_eq!(first, ask(&ops, &repo, "graph.modules", json!({})));
    assert_eq!(names(&first), ["admin", "core", "shop"]);
    write(
        &home,
        "profiles/repo.toml",
        "[modules]\nadapter = \"directory\"\nroots = [\"src/core\", \"src/shop\"]\n",
    );
    let v = ask(&ops, &repo, "graph.modules", json!({}));
    assert_eq!(names(&v), ["core", "shop"]);
    assert_eq!(v["adapter"], json!("directory"));
    write(&repo, "src/core/extra.ts", "export const extra = 1;\n");
    ask(&ops, &repo, "index", json!({}));
    let v = ask(&ops, &repo, "graph.modules", json!({}));
    assert_eq!(v["modules"][0]["files"], json!(4), "{v}");
}

// --- The whole map and the changed files ---

#[test]
fn graph_map_shares_the_module_graph_and_lists_every_file_with_its_links() {
    let (_dir, repo, home) = setup("map", &modules_project());
    write(&home, "profiles/repo.toml", MANIFEST_PROFILE);
    let ops = Ops::open(&home).unwrap();
    let v = ask(&ops, &repo, "graph.map", json!({}));
    let m = ask(&ops, &repo, "graph.modules", json!({}));
    for key in ["worktree", "modules", "edges", "unassigned"] {
        assert_eq!(v[key], m[key], "{key}");
    }
    // Most connected first, then by path; `module` indexes `modules` (admin, core, shop).
    assert_eq!(
        v["files"],
        json!([
            {"path": "src/core/index.ts", "module": 1, "kind": "code", "symbols": 0, "in": 1, "out": 1},
            {"path": "src/core/price.ts", "module": 1, "kind": "code", "symbols": 1, "in": 2, "out": 0},
            {"path": "src/shop/cart.ts", "module": 2, "kind": "code", "symbols": 1, "in": 1, "out": 1},
            {"path": "src/admin/report.ts", "module": 0, "kind": "code", "symbols": 1, "in": 0, "out": 1},
            {"path": "src/shop/cart.test.ts", "module": 2, "kind": "test", "symbols": 0, "in": 0, "out": 1},
            {"path": "src/admin/manifest.ts", "module": 0, "kind": "code", "symbols": 0, "in": 0, "out": 0},
            {"path": "src/core/manifest.ts", "module": 1, "kind": "code", "symbols": 0, "in": 0, "out": 0},
            {"path": "src/loose.ts", "module": null, "kind": "code", "symbols": 1, "in": 0, "out": 0},
            {"path": "src/shop/manifest.ts", "module": 2, "kind": "code", "symbols": 0, "in": 0, "out": 0},
        ])
    );
    // index -> price, cart -> index, report -> price, cart.test -> cart; ordered by (i, j).
    assert_eq!(v["links"], json!([0, 1, 2, 0, 3, 1, 4, 2]));
    assert_eq!(v["more"], json!(0));
    assert_eq!(
        beacon::graph::render("graph.map", &v),
        "3 modules, 9 code or test files, 4 links, 0 left out
most connected (9):
  src/core/index.ts  (module core, code, in 1, out 1)
  src/core/price.ts  (module core, code, in 2, out 0)
  src/shop/cart.ts  (module shop, code, in 1, out 1)
  src/admin/report.ts  (module admin, code, in 0, out 1)
  src/shop/cart.test.ts  (module shop, test, in 0, out 1)
  src/admin/manifest.ts  (module admin, code, in 0, out 0)
  src/core/manifest.ts  (module core, code, in 0, out 0)
  src/loose.ts  (code, in 0, out 0)
  src/shop/manifest.ts  (module shop, code, in 0, out 0)"
    );

    // Cut to three files: `in` and `out` still count every file, links only the listed ones.
    let cut = ask(&ops, &repo, "graph.map", json!({"limit": 3}));
    let paths: Vec<&str> = cut["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["path"].as_str().unwrap())
        .collect();
    assert_eq!(
        paths,
        ["src/core/index.ts", "src/core/price.ts", "src/shop/cart.ts"]
    );
    assert_eq!(cut["files"][1]["in"], json!(2));
    assert_eq!(cut["links"], json!([0, 1, 2, 0]));
    assert_eq!(cut["more"], json!(6));
    assert!(beacon::graph::render("graph.map", &cut).starts_with(
        "3 modules, 3 code or test files, 2 links, 6 left out\nmost connected (3):\n"
    ));
}

#[test]
fn graph_map_without_a_profile_puts_every_file_in_no_module() {
    let (_dir, repo, home) = setup("map_no_profile", &modules_project());
    let ops = Ops::open(&home).unwrap();
    let v = ask(&ops, &repo, "graph.map", json!({}));
    assert_eq!(v["modules"], json!([]));
    assert_eq!(v["unassigned"], json!(9));
    let files = v["files"].as_array().unwrap();
    assert_eq!(files.len(), 9);
    assert!(files.iter().all(|f| f["module"].is_null()), "{v}");
}

#[test]
fn graph_map_through_the_cli_follows_an_edit_and_answers_per_worktree() {
    let (dir, repo, home) = setup("map_cli", &modules_project());
    let _guard = Guard(home.clone());
    write(&home, "profiles/repo.toml", MANIFEST_PROFILE);
    let map = |root: &Path| -> Value {
        serde_json::from_str(&stdout(&beacon(root, &home, &["graph", "map", "--json"]))).unwrap()
    };
    let link_paths = |v: &Value| -> Vec<(String, String)> {
        let files = v["files"].as_array().unwrap();
        let path = |i: &Value| {
            files[i.as_u64().unwrap() as usize]["path"]
                .as_str()
                .unwrap()
                .to_string()
        };
        v["links"]
            .as_array()
            .unwrap()
            .chunks(2)
            .map(|p| (path(&p[0]), path(&p[1])))
            .collect()
    };
    let loose = ("src/loose.ts".to_string(), "src/core/index.ts".to_string());
    let before = map(&repo);
    assert_eq!(before["links"].as_array().unwrap().len(), 8);
    assert!(!link_paths(&before).contains(&loose));
    let text = stdout(&beacon(&repo, &home, &["graph", "map"]));
    assert!(
        text.starts_with("3 modules, 9 code or test files, 4 links, 0 left out\nmost connected (9):\n  src/core/index.ts  (module core, code, in 1, out 1)\n"),
        "{text}"
    );

    // A second worktree with the new import uncommitted; the first one is unchanged.
    let wt2 = dir.join("wt2");
    git(
        &repo,
        &["worktree", "add", "-q", "-b", "two", wt2.to_str().unwrap()],
    );
    write(
        &wt2,
        "src/loose.ts",
        "import { price } from './core';\nexport const loose = price(3);\n",
    );
    let other = map(&wt2);
    assert!(link_paths(&other).contains(&loose), "{other}");
    assert_eq!(other["worktree"], json!(git::discover(&wt2).unwrap().root));
    assert!(!link_paths(&map(&repo)).contains(&loose));

    // The same edit in the first worktree is in its next answer.
    write(
        &repo,
        "src/loose.ts",
        "import { price } from './core';\nexport const loose = price(3);\n",
    );
    let after = map(&repo);
    assert!(link_paths(&after).contains(&loose), "{after}");
    assert_eq!(after["links"].as_array().unwrap().len(), 10);
    // Graph methods are not agent tool calls: no ledger rows.
    let ledger = stdout(&beacon(&repo, &home, &["ledger"]));
    assert!(!ledger.contains("graph"), "{ledger}");
}

#[test]
fn graph_changed_lists_modified_added_and_deleted_files_with_their_kinds() {
    let (_dir, repo, home) = setup(
        "changed",
        &[
            ("src/a.ts", "export const a = 1;\n"),
            ("src/b.ts", "export const b = 1;\n"),
            ("src/b.test.ts", "test('b', () => {});\n"),
            ("docs/guide.md", "# Guide\n"),
            ("package.json", "{}\n"),
            (".gitignore", "ignored.ts\n"),
        ],
    );
    let ops = Ops::open(&home).unwrap();
    let root = git::discover(&repo).unwrap().root;
    let v = ask(&ops, &repo, "graph.changed", json!({}));
    assert_eq!(v, json!({"worktree": root, "files": []}));
    assert_eq!(
        beacon::graph::render("graph.changed", &v),
        "nothing changed against HEAD"
    );

    write(&repo, "src/a.ts", "export const a = 2;\n");
    write(&repo, "docs/guide.md", "# Guide\n\nMore.\n");
    // A change staged counts like one that is not.
    write(&repo, "package.json", "{\"name\": \"x\"}\n");
    git(&repo, &["add", "package.json"]);
    std::fs::remove_file(repo.join("src/b.test.ts")).unwrap();
    // A new file staged, a new file untracked, a new file git ignores.
    write(&repo, "src/c.ts", "export const c = 1;\n");
    git(&repo, &["add", "src/c.ts"]);
    write(&repo, "src/d.test.ts", "test('d', () => {});\n");
    write(&repo, "ignored.ts", "export const i = 1;\n");
    ask(&ops, &repo, "index", json!({}));
    let v = ask(&ops, &repo, "graph.changed", json!({}));
    assert_eq!(
        v["files"],
        json!([
            {"path": "docs/guide.md", "change": "modified", "kind": "docs"},
            {"path": "package.json", "change": "modified", "kind": "config"},
            {"path": "src/a.ts", "change": "modified", "kind": "code"},
            {"path": "src/b.test.ts", "change": "deleted", "kind": "test"},
            {"path": "src/c.ts", "change": "added", "kind": "code"},
            {"path": "src/d.test.ts", "change": "added", "kind": "test"},
        ])
    );
    assert_eq!(
        beacon::graph::render("graph.changed", &v),
        "modified  docs/guide.md
modified  package.json
modified  src/a.ts
deleted  src/b.test.ts
added  src/c.ts
added  src/d.test.ts"
    );
    // Committing it all leaves nothing changed.
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "two"]);
    ask(&ops, &repo, "index", json!({}));
    let v = ask(&ops, &repo, "graph.changed", json!({}));
    assert_eq!(v["files"], json!([]));
}

#[test]
fn graph_changed_through_the_cli() {
    let (_dir, repo, home) = setup("changed_cli", &modules_project());
    let _guard = Guard(home.clone());
    assert_eq!(
        stdout(&beacon(&repo, &home, &["graph", "changed"])),
        "nothing changed against HEAD\n"
    );
    write(&repo, "src/loose.ts", "export const loose = 2;\n");
    write(&repo, "src/new.ts", "export const fresh = 1;\n");
    assert_eq!(
        stdout(&beacon(&repo, &home, &["graph", "changed"])),
        "modified  src/loose.ts\nadded  src/new.ts\n"
    );
    let v: Value = serde_json::from_str(&stdout(&beacon(
        &repo,
        &home,
        &["graph", "changed", "--json"],
    )))
    .unwrap();
    assert_eq!(
        v["files"],
        json!([
            {"path": "src/loose.ts", "change": "modified", "kind": "code"},
            {"path": "src/new.ts", "change": "added", "kind": "code"},
        ])
    );
}

// --- The third audit: the uncommitted change is seen at once ---

const WINDOW_A: &str =
    "export function alpha() {\n  return 1;\n}\nexport function beta() {\n  return 1;\n}\n";

/// R2: inside the default refresh window (2 s) of any earlier call, `impact --changed` and
/// `graph.changed` still see an edit made just before them.
#[test]
fn changed_sees_an_edit_made_inside_the_refresh_window() {
    let (_dir, repo, home) = setup(
        "changed_window",
        &[
            ("src/a.ts", WINDOW_A),
            (
                "src/b.ts",
                "import { alpha } from './a';\nexport const b = alpha();\n",
            ),
        ],
    );
    let ops = Ops::open(&home).unwrap();
    // Any call refreshes the worktree: here a `locate`, as an agent makes before editing.
    ask(&ops, &repo, "locate", json!({"text": "alpha"}));
    write(
        &repo,
        "src/a.ts",
        &WINDOW_A.replacen("return 1", "return 2", 1),
    );
    let out = ask(&ops, &repo, "impact", json!({"target": "--changed"}));
    let out = out.as_str().unwrap();
    assert!(
        out.starts_with("1 file changed against HEAD: 1 symbol changed, 0 added, 0 removed\nsrc/a.ts:1-3  function alpha()"),
        "{out}"
    );
    let v = ask(&ops, &repo, "graph.changed", json!({}));
    assert_eq!(
        v["files"],
        json!([{"path": "src/a.ts", "change": "modified", "kind": "code"}])
    );
}

/// R2: two edits in a row on the same daemon, each answered for itself: the second's pointer
/// carries the file's new hash and its added symbol.
#[test]
fn changed_follows_two_edits_in_a_row() {
    let (_dir, repo, home) = setup("changed_twice", &[("src/a.ts", WINDOW_A)]);
    let ops = Ops::open(&home).unwrap();
    write(
        &repo,
        "src/a.ts",
        &WINDOW_A.replacen("return 1", "return 2", 1),
    );
    let first = ask(&ops, &repo, "impact", json!({"target": "--changed"}));
    assert!(
        first.as_str().unwrap().starts_with("1 file changed against HEAD: 1 symbol changed, 0 added, 0 removed\nsrc/a.ts:1-3  function alpha()"),
        "{first}"
    );
    let second_text = format!(
        "{}export function gamma() {{\n  return 1;\n}}\n",
        WINDOW_A.replace("return 1", "return 5")
    );
    write(&repo, "src/a.ts", &second_text);
    let h = &git(&repo, &["hash-object", "src/a.ts"])[..7];
    let second = ask(&ops, &repo, "impact", json!({"target": "--changed"}));
    let second = second.as_str().unwrap();
    assert!(
        second.starts_with("1 file changed against HEAD: 2 symbols changed, 1 added, 0 removed\n"),
        "{second}"
    );
    assert!(
        second.contains(&format!("src/a.ts:7-9  function gamma()  [{h}]\nadded, ")),
        "{second}"
    );
    let v = ask(&ops, &repo, "graph.changed", json!({}));
    assert_eq!(v["files"][0]["path"], "src/a.ts", "{v}");
}

/// The symbol graph's build time for methods calling each other through their receiver
/// (decision 0069, audit 33): one PHP and one Python class of 2,000, 4,000 and 8,000 methods,
/// each calling the next through `$this` or `self`, and a one-line TypeScript bundle of 3,000
/// classes calling a method through `this` and their class's name. Run with `cargo test
/// --release --test it graph::receiver_graph_build_timing -- --ignored --nocapture`.
#[test]
#[ignore]
fn receiver_graph_build_timing() {
    let time = |name: &str, files: &[(&str, &str)]| {
        let (_dir, repo, home) = setup(name, files);
        let mut store = Store::open(&home.join("index.db")).unwrap();
        let (c, sg) = build(&mut store, &repo);
        let graph = Graph::build(&store, &c).unwrap();
        let mut times: Vec<f64> = (0..5)
            .map(|_| {
                let start = Instant::now();
                SymbolGraph::build(&store, &c, &graph).unwrap();
                start.elapsed().as_secs_f64() * 1000.0
            })
            .collect();
        times.sort_by(f64::total_cmp);
        println!(
            "{name}: {} nodes, {} edges, symbol graph build median {:.1} ms (min {:.1}, max {:.1})",
            sg.node_count(),
            sg.edge_count(),
            times[2],
            times[0],
            times[4]
        );
    };
    for n in [2_000, 4_000, 8_000] {
        let mut php = String::from("<?php\nnamespace Shop;\n\nclass Cart\n{\n");
        let mut py = String::from("class Cart:\n");
        for i in 0..n {
            let next = (i + 1) % n;
            php.push_str(&format!(
                "    public function m{i}()\n    {{\n        return $this->m{next}();\n    }}\n\n"
            ));
            py.push_str(&format!(
                "    def m{i}(self):\n        return self.m{next}()\n\n"
            ));
        }
        php.push_str("}\n");
        time(&format!("php_{n}"), &[("src/Cart.php", &php)]);
        time(&format!("python_{n}"), &[("shop/cart.py", &py)]);
    }
    let mut bundle = String::new();
    for i in 0..3_000 {
        bundle.push_str(&format!(
            "export class C{i} {{ static make() {{ return 1; }} run() {{ return this.go() + C{i}.make(); }} go() {{ return 2; }} }} "
        ));
    }
    bundle.push('\n');
    time("ts_bundle_3000", &[("src/bundle.ts", &bundle)]);
}

/// Decision 0070: the cost of the lookup along the bases. Per language a hierarchy of 8,020
/// methods: 400 classes (Rust: traits), each extending the one before, of 20 methods each
/// calling its base's method of the same rank through `self` (`$this`, `this`), `super()`
/// (`parent::`, `super.`) and a method of the root, which the lookup passes `MAX_BASE_DEPTH`
/// levels to reach (TypeScript since decision 0078); then
/// the extraction of that file (median of 15) and the symbol graph build (median of 5). Run
/// with `cargo test --release --test it graph::inherited_graph_build_timing -- --ignored
/// --nocapture`.
#[test]
#[ignore]
fn inherited_graph_build_timing() {
    let (classes, per) = (400, 20);
    let (mut py, mut php, mut rs, mut ts) = (
        String::new(),
        String::from("<?php\nnamespace Shop;\n\n"),
        String::new(),
        String::new(),
    );
    for k in 0..classes {
        let base = k.max(1) - 1;
        if k == 0 {
            py.push_str("class C0:\n");
            php.push_str("class C0\n{\n");
            rs.push_str("pub trait C0 {\n");
            ts.push_str("export class C0 {\n");
            for j in 0..per {
                py.push_str(&format!("    def r{j}(self):\n        return {j}\n\n"));
                ts.push_str(&format!("  r{j}() {{\n    return {j};\n  }}\n\n"));
                php.push_str(&format!(
                    "    public function r{j}()\n    {{\n        return {j};\n    }}\n\n"
                ));
                rs.push_str(&format!(
                    "    fn r{j}(&self) -> usize {{\n        {j}\n    }}\n\n"
                ));
            }
        } else {
            py.push_str(&format!("class C{k}(C{base}):\n"));
            php.push_str(&format!("class C{k} extends C{base}\n{{\n"));
            rs.push_str(&format!("pub trait C{k}: C{base} {{\n"));
            ts.push_str(&format!("export class C{k} extends C{base} {{\n"));
        }
        for j in 0..per {
            let (p, h, r, t) = if k == 0 {
                (
                    format!("self.r{j}()"),
                    format!("$this->r{j}()"),
                    format!("self.r{j}()"),
                    format!("this.r{j}()"),
                )
            } else {
                (
                    format!("self.m{base}_{j}() + self.r{j}() + super().m{base}_{j}()"),
                    format!("$this->m{base}_{j}() + $this->r{j}() + parent::m{base}_{j}()"),
                    format!("self.m{base}_{j}() + self.r{j}()"),
                    format!("this.m{base}_{j}() + this.r{j}() + super.m{base}_{j}()"),
                )
            };
            ts.push_str(&format!("  m{k}_{j}() {{\n    return {t};\n  }}\n\n"));
            py.push_str(&format!("    def m{k}_{j}(self):\n        return {p}\n\n"));
            php.push_str(&format!(
                "    public function m{k}_{j}()\n    {{\n        return {h};\n    }}\n\n"
            ));
            rs.push_str(&format!(
                "    fn m{k}_{j}(&self) -> usize {{\n        {r}\n    }}\n\n"
            ));
        }
        php.push_str("}\n\n");
        rs.push_str("}\n\n");
        ts.push_str("}\n\n");
    }
    let median = |times: &mut Vec<f64>| {
        times.sort_by(f64::total_cmp);
        times[times.len() / 2]
    };
    for (name, path, src) in [
        ("python", "shop/tree.py", &py),
        ("php", "src/Tree.php", &php),
        ("rust", "src/tree.rs", &rs),
        ("typescript", "src/tree.ts", &ts),
    ] {
        let mut uses = 0;
        let mut times: Vec<f64> = (0..15)
            .map(|_| {
                let start = Instant::now();
                let got = beacon::index::Extractor::default().extract(path, src.as_bytes());
                let ms = start.elapsed().as_secs_f64() * 1000.0;
                uses = got.uses.uses.len();
                ms
            })
            .collect();
        println!(
            "{name}: {} KB, {uses} uses, extraction median {:.1} ms",
            src.len() / 1024,
            median(&mut times)
        );
        let (_dir, repo, home) = setup(&format!("tree_{name}"), &[(path, src.as_str())]);
        let mut store = Store::open(&home.join("index.db")).unwrap();
        let (c, sg) = build(&mut store, &repo);
        let graph = Graph::build(&store, &c).unwrap();
        let mut times: Vec<f64> = (0..5)
            .map(|_| {
                let start = Instant::now();
                SymbolGraph::build(&store, &c, &graph).unwrap();
                start.elapsed().as_secs_f64() * 1000.0
            })
            .collect();
        println!(
            "{name}: {} nodes, {} edges, symbol graph build median {:.1} ms",
            sg.node_count(),
            sg.edge_count(),
            median(&mut times)
        );
    }
}

/// Decision 0078: what calls into a base outside the repo cost the rows. 1,000 component-like
/// TypeScript files, each a class extending a package's base (`import { Component } from
/// 'widgets'`) that makes five calls through `this` of members it does not declare
/// (`setState`, `forceUpdate`, `emit`) besides its own methods and reads of `this.props`; the
/// uses stored, the bytes of their encoded rows and the time to extract and encode all of them
/// (median of 5). Run with `cargo test --release --test it graph::outside_base_rows --
/// --ignored --nocapture`.
#[test]
#[ignore]
fn outside_base_rows() {
    let files: Vec<String> = (0..1_000)
        .map(|i| {
            format!(
                "import {{ Component }} from 'widgets';
import {{ helper }} from './helper';

export class Panel{i} extends Component<Props, State> {{
  state = {{ open: false }};
  mount() {{
    this.setState({{ open: true }});
    this.load();
  }}
  load() {{
    return helper(this.props.id).then((x) => this.setState({{ x }}));
  }}
  toggle() {{
    this.setState({{ open: !this.state.open }});
    this.forceUpdate();
  }}
  render() {{
    this.emit('render');
    this.toggle();
    return this.props.title;
  }}
}}
"
            )
        })
        .collect();
    let mut extractor = beacon::index::Extractor::default();
    let (mut uses, mut bytes) = (0, 0);
    let mut times: Vec<f64> = (0..5)
        .map(|_| {
            (uses, bytes) = (0, 0);
            let start = Instant::now();
            for (i, src) in files.iter().enumerate() {
                let got = extractor.extract(&format!("src/panel{i}.ts"), src.as_bytes());
                uses += got.uses.uses.len();
                bytes += got.uses.encode().len();
            }
            start.elapsed().as_secs_f64() * 1000.0
        })
        .collect();
    times.sort_by(f64::total_cmp);
    println!(
        "{} files, {} KB: {uses} uses, {bytes} bytes of uses rows, extraction and encoding median {:.1} ms",
        files.len(),
        files.iter().map(String::len).sum::<usize>() / 1024,
        times[2]
    );
}

/// Audit 44 WO1 of decision 0078: the pass that finds each method's class reads each
/// class-like's members alone, so a TypeScript file of 20,000 top-level constants and a class
/// costs the graph linear time in its symbols. Run with `cargo test --release --test it
/// graph::many_top_level_symbols_timing -- --ignored --nocapture`.
#[test]
#[ignore]
fn many_top_level_symbols_timing() {
    let mut src = String::new();
    for i in 0..20_000 {
        src.push_str(&format!("export const a{i} = {i};\n"));
    }
    src.push_str("export class Cart {\n  total() {\n    return this.fee();\n  }\n  fee() {}\n}\n");
    let (_dir, repo, home) = setup("many_tops", &[("src/many.ts", src.as_str())]);
    let mut store = Store::open(&home.join("index.db")).unwrap();
    let (c, sg) = build(&mut store, &repo);
    let graph = Graph::build(&store, &c).unwrap();
    let mut times: Vec<f64> = (0..5)
        .map(|_| {
            let start = Instant::now();
            SymbolGraph::build(&store, &c, &graph).unwrap();
            start.elapsed().as_secs_f64() * 1000.0
        })
        .collect();
    times.sort_by(f64::total_cmp);
    println!(
        "{} nodes, {} edges, symbol graph build median {:.1} ms (min {:.1}, max {:.1})",
        sg.node_count(),
        sg.edge_count(),
        times[2],
        times[0],
        times[4]
    );
}

/// Audit 33 of decision 0069: outside Rust, a binding named `Self` is an ordinary one, not the
/// type of an `impl` item: `const Self = await import('./b')` reaches `b.ts`'s `go`.
#[test]
fn a_typescript_binding_named_self_is_an_ordinary_binding() {
    let files = [
        (
            "src/a.ts",
            "export async function run() {\n  const Self = await import('./b');\n  return Self.go();\n}\n",
        ),
        ("src/b.ts", "export function go() {}\n"),
    ];
    let (_dir, repo, home) = setup("binding_named_self", &files);
    let mut store = Store::open(&home.join("index.db")).unwrap();
    let (_c, sg) = build(&mut store, &repo);
    assert_eq!(uses(&sg, "src/a.ts", Some("run")), ["src/b.ts#go"]);
}

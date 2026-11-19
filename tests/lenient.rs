//! Decision 0045, lenient answers: a `module` that names no module, answers capped to Claude
//! Code's limit over MCP, `schema` without a `[schema] source`, and a handoff given a module.
//! Each test uses its own throwaway repo and Beacon home, and stops its daemon.

mod common;

use common::{Guard, exe, git, stdout, write};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

/// A fresh folder holding `repo/` with `files` committed; returns the folder, the repo and the
/// Beacon home.
fn setup(name: &str, files: &[(&str, &str)]) -> (PathBuf, PathBuf, PathBuf) {
    let (dir, repo) = common::repo("lenient", name);
    for (path, content) in files {
        write(&repo, path, content);
    }
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "one"]);
    (dir.clone(), repo, dir.join("home"))
}

fn beacon(dir: &Path, home: &Path, args: &[&str]) -> Output {
    Command::new(exe())
        .args(args)
        .current_dir(dir)
        .env("BEACON_HOME", home)
        .env("BEACON_REFRESH_MS", "0")
        .output()
        .unwrap()
}

fn ok(repo: &Path, home: &Path, args: &[&str]) -> String {
    stdout(&beacon(repo, home, args))
}

fn failure(out: &Output) -> String {
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    String::from_utf8_lossy(&out.stderr).trim().to_string()
}

fn first(text: &str) -> &str {
    text.lines().next().unwrap_or_default()
}

/// Every line after the first starts with one of `prefixes`.
fn all_under(text: &str, prefixes: &[&str]) -> bool {
    text.lines()
        .skip(1)
        .all(|l| prefixes.iter().any(|p| l.starts_with(p)))
}

const WORKSPACE: &[(&str, &str)] = &[
    (
        "pnpm-workspace.yaml",
        "packages:\n  - 'packages/*'\n  - 'apps/*'\n",
    ),
    (
        "packages/ui-core/package.json",
        "{\"name\": \"@acme/ui-core\"}\n",
    ),
    (
        "packages/ui-core/src/button.ts",
        "export function buttonStyle() {}\n",
    ),
    (
        "packages/ui-components/package.json",
        "{\"name\": \"@acme/ui-components\"}\n",
    ),
    (
        "packages/ui-components/src/card.ts",
        "export function cardStyle() {}\n",
    ),
    ("apps/web/package.json", "{\"name\": \"@acme/web\"}\n"),
    ("apps/web/src/page.ts", "export function pageStyle() {}\n"),
    ("docs/guide.md", "# Style guide\n\nText.\n"),
    ("README.md", "# Style\n\nText.\n"),
];

const WORKSPACES: &str = "[modules]\nadapter = \"workspaces\"\n";

#[test]
fn a_module_that_is_no_module_answers_for_a_folder_a_close_module_or_the_whole_repo() {
    let (dir, repo, home) = setup("module", WORKSPACE);
    let guard = Guard(home.clone());
    write(&repo, ".beacon.toml", WORKSPACES);
    let locate = |module: &str, kind: &str| {
        ok(
            &repo,
            &home,
            &["locate", "Style", "--module", module, "--kind", kind],
        )
    };

    // A real module: no line about it.
    let out = locate("@acme/web", "code");
    assert!(out.starts_with("apps/web/src/page.ts:"), "{out}");

    // A folder of the view.
    let out = locate("apps/web", "code");
    assert_eq!(
        first(&out),
        "no module named apps/web; answered for the folder apps/web"
    );
    assert!(out.contains("pageStyle"), "{out}");
    assert!(all_under(&out, &["apps/web/"]), "{out}");
    let out = locate("docs", "docs");
    assert_eq!(
        first(&out),
        "no module named docs; answered for the folder docs"
    );
    assert!(all_under(&out, &["docs/"]), "{out}");
    assert!(out.contains("docs/guide.md"), "{out}");

    // One module named close to it: the last `/` segment, case, `-` and `_`.
    for name in ["ui-core", "UI_Core", "packages/ui_core/"] {
        let out = locate(name, "code");
        assert_eq!(
            first(&out),
            format!("no module named {name}; answered for the module @acme/ui-core")
        );
        assert!(all_under(&out, &["packages/ui-core/"]), "{out}");
        assert!(out.contains("buttonStyle"), "{out}");
    }

    // None close, or more than one: the whole repo, with the modules named.
    for name in ["testing", "ui"] {
        let out = locate(name, "code");
        assert_eq!(
            first(&out),
            format!(
                "no module named {name}; answered for the whole repo (modules: @acme/ui-components, @acme/ui-core, @acme/web)"
            )
        );
        for f in ["buttonStyle", "cardStyle", "pageStyle"] {
            assert!(out.contains(f), "{out}");
        }
    }
    // The line stays when nothing is found.
    let out = ok(&repo, &home, &["locate", "zzzz", "--module", "testing"]);
    assert!(
        out.ends_with(
            "(modules: @acme/ui-components, @acme/ui-core, @acme/web)\nnothing found for \"zzzz\"\n"
        ),
        "{out}"
    );

    // A repo with no modules: a folder, else the whole repo.
    std::fs::remove_file(repo.join(".beacon.toml")).unwrap();
    let none = "this repo has no modules (no profile with a module adapter)";
    let out = locate("apps/web", "code");
    assert_eq!(
        first(&out),
        format!("{none}; answered for the folder apps/web")
    );
    assert!(all_under(&out, &["apps/web/"]), "{out}");
    let out = locate("web", "code");
    assert_eq!(first(&out), format!("{none}; answered for the whole repo"));
    assert!(
        out.contains("buttonStyle") && out.contains("pageStyle"),
        "{out}"
    );

    drop(guard);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn pack_takes_a_module_folder_or_a_close_name_and_lists_the_modules_otherwise() {
    let (dir, repo, home) = setup("pack", WORKSPACE);
    let guard = Guard(home.clone());
    write(&repo, ".beacon.toml", WORKSPACES);

    let out = ok(&repo, &home, &["pack", "ui-core"]);
    assert_eq!(
        first(&out),
        "no module named ui-core; answered for the module @acme/ui-core"
    );
    let exact = ok(&repo, &home, &["pack", "@acme/ui-core"]);
    assert_eq!(out.split_once('\n').unwrap().1, exact);

    let out = ok(&repo, &home, &["pack", "apps/web", "--card"]);
    assert_eq!(
        first(&out),
        "no module named apps/web; answered for the module @acme/web"
    );
    assert_eq!(
        out.split_once('\n').unwrap().1,
        ok(&repo, &home, &["pack", "@acme/web", "--card"])
    );

    // A folder that is no module's, or a name close to none or to two: the error as before.
    for name in ["apps", "nowhere", "ui"] {
        assert_eq!(
            failure(&beacon(&repo, &home, &["pack", name])),
            format!("beacon pack: no module named {name}; run beacon pack for the list")
        );
    }

    drop(guard);
    let _ = std::fs::remove_dir_all(dir);
}

/// Runs `beacon serve --mcp` in `repo` with `MAX_MCP_OUTPUT_TOKENS` set to `limit` or cleared,
/// makes the tool calls `calls` and returns each call's text.
fn mcp(repo: &Path, home: &Path, limit: Option<&str>, calls: &[(&str, Value)]) -> Vec<String> {
    let mut cmd = Command::new(exe());
    cmd.args(["serve", "--mcp"])
        .current_dir(repo)
        .env("BEACON_HOME", home)
        .env_remove("CLAUDE_CODE_SESSION_ID")
        .env_remove("CLAUDE_PROJECT_DIR")
        .env_remove("MAX_MCP_OUTPUT_TOKENS")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    if let Some(n) = limit {
        cmd.env("MAX_MCP_OUTPUT_TOKENS", n);
    }
    let mut child = cmd.spawn().unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut lines = vec![
        json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "test", "version": "0"}}}),
        json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
    ];
    for (i, (tool, args)) in calls.iter().enumerate() {
        lines.push(json!({"jsonrpc": "2.0", "id": i + 2, "method": "tools/call", "params": {"name": tool, "arguments": args}}));
    }
    for line in lines {
        writeln!(stdin, "{line}").unwrap();
    }
    drop(stdin);
    let replies: Vec<Value> = BufReader::new(child.stdout.take().unwrap())
        .lines()
        .map(|l| serde_json::from_str(&l.unwrap()).unwrap())
        .collect();
    assert_eq!(child.wait().unwrap().code(), Some(0));
    assert_eq!(replies.len(), calls.len() + 1, "{replies:?}");
    replies[1..]
        .iter()
        .map(|r| {
            assert_eq!(r["result"].get("isError"), None, "{r}");
            r["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .to_string()
        })
        .collect()
}

#[test]
fn answers_over_mcp_stay_within_claude_codes_limit() {
    // 3,000 lines of 60 bytes: 180,000 bytes, far over any limit below.
    let big: String = (1..=3000)
        .map(|i| format!("export const value{i:05} = \"{}\";\n", "x".repeat(28)))
        .collect();
    let (dir, repo, home) = setup("cap", &[("src/big.ts", &big)]);
    let guard = Guard(home.clone());
    let read = json!({"target": "src/big.ts", "budget": 40000, "again": true});

    // The default limit, 25,000 tokens: 50,000 bytes at 2 characters a token, the budget cut
    // to 11,250 with its note saying where the rest is.
    let out = &mcp(&repo, &home, None, &[("read", read.clone())])[0];
    assert!(out.len() > 40_000 && out.len() <= 50_000, "{}", out.len());
    let last = out.lines().last().unwrap();
    assert!(
        last.starts_with("… ")
            && last.contains("(read src/big.ts:")
            && last.ends_with("-3000 for the rest)"),
        "{last}"
    );

    // `MAX_MCP_OUTPUT_TOKENS` sets another limit.
    let out = &mcp(&repo, &home, Some("4000"), &[("read", read.clone())])[0];
    assert!(out.len() <= 8_000 && out.len() > 6_000, "{}", out.len());
    assert!(
        out.lines().last().unwrap().ends_with("-3000 for the rest)"),
        "{out}"
    );

    // A budget the profile sets past the limit: the answer is cut on a line, saying so.
    write(&repo, ".beacon.toml", "[budgets]\nanswer = 100000\n");
    let out = &mcp(
        &repo,
        &home,
        Some("4000"),
        &[("read", json!({"target": "src/big.ts", "again": true}))],
    )[0];
    assert!(out.len() <= 8_000, "{}", out.len());
    let (body, last) = out.rsplit_once('\n').unwrap();
    assert_eq!(
        last,
        "… cut at 1800 tokens to fit Claude Code's limit; ask for less: a line range, a #section, a symbol or a smaller budget"
    );
    assert!(body.ends_with("\";"), "cut on a whole line: {body}");

    // The command line keeps its budgets.
    let out = ok(&repo, &home, &["read", "src/big.ts", "--budget", "40000"]);
    assert!(out.len() > 150_000, "{}", out.len());

    drop(guard);
    let _ = std::fs::remove_dir_all(dir);
}

const INIT: &str = "CREATE TABLE \"child\" (\n\t\"id\" uuid PRIMARY KEY NOT NULL,\n\t\"name\" text NOT NULL,\n\t\"birth_year\" integer\n);\n--> statement-breakpoint\nCREATE TABLE \"old\" (\n\t\"id\" uuid\n);\n";
const MORE: &str = "ALTER TABLE \"child\" ADD COLUMN \"nick\" text;--> statement-breakpoint\nALTER TABLE \"child\" DROP COLUMN IF EXISTS \"birth_year\";--> statement-breakpoint\nALTER TABLE \"child\" RENAME COLUMN \"name\" TO \"display_name\";--> statement-breakpoint\nDROP TABLE \"old\";\n";
const DOWN: &str = "DROP TABLE \"child\";\n";

#[test]
fn schema_without_a_source_reads_a_dump_or_the_migrations() {
    let (dir, repo, home) = setup(
        "schema",
        &[
            ("apps/api/drizzle/0000_init.sql", INIT),
            ("apps/api/drizzle/0001_more.sql", MORE),
            ("apps/api/drizzle/0001_more.down.sql", DOWN),
            ("apps/api/src/db/schema.ts", "export const child = {};\n"),
        ],
    );
    let guard = Guard(home.clone());
    let hash = &git(&repo, &["hash-object", "apps/api/drizzle/0000_init.sql"])[..7];

    // The migrations in path order, the down one left out.
    assert_eq!(
        ok(&repo, &home, &["schema", "child"]),
        format!(
            "the profile names no [schema] source; read the 2 migration files under apps/api/drizzle in path order\n\
             apps/api/drizzle/0000_init.sql:1-5  child  [{hash}]\n\
             id uuid not null\n\
             display_name text not null\n\
             nick text\n\
             primary key (id)\n"
        )
    );
    assert!(
        ok(&repo, &home, &["schema", "old"]).ends_with("\nno table or column matches \"old\"\n")
    );

    // One file named like a dump wins over the migrations.
    write(
        &repo,
        "db/schema.sql",
        "CREATE TABLE things (\n    id bigint\n);\n",
    );
    let out = ok(&repo, &home, &["schema", "things"]);
    assert_eq!(
        first(&out),
        "the profile names no [schema] source; read db/schema.sql"
    );
    assert!(out.contains("db/schema.sql:1-3  things"), "{out}");

    // Two: neither is taken; without migrations, the error names them.
    write(
        &repo,
        "db/structure.sql",
        "CREATE TABLE more (id bigint);\n",
    );
    let out = ok(&repo, &home, &["schema", "child"]);
    assert!(
        out.starts_with("the profile names no [schema] source; read the 2 migration"),
        "{out}"
    );
    for f in ["0000_init.sql", "0001_more.sql", "0001_more.down.sql"] {
        std::fs::remove_file(repo.join("apps/api/drizzle").join(f)).unwrap();
    }
    assert_eq!(
        failure(&beacon(&repo, &home, &["schema", "child"])),
        "beacon schema: the profile names no [schema] source, and several files could be the schema: db/schema.sql, db/structure.sql; set [schema] source in the profile to one (docs/profile.md)"
    );

    // Nothing: where it looked and the key to set.
    std::fs::remove_dir_all(repo.join("db")).unwrap();
    assert_eq!(
        failure(&beacon(&repo, &home, &["schema", "child"])),
        "beacon schema: the profile names no [schema] source, and none was found: no .sql file named with schema, structure or dump, and no .sql file under a migrations, migration or drizzle folder; set [schema] source in the profile (docs/profile.md)"
    );

    drop(guard);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_handoff_given_a_module_is_saved_without_it() {
    let (dir, repo, home) = setup("note", &[("src/a.ts", "export const a = 1;\n")]);
    let guard = Guard(home.clone());
    let left_out = "a handoff is for the whole branch; module cart left out";
    let out = mcp(
        &repo,
        &home,
        None,
        &[
            (
                "note",
                json!({"kind": "handoff", "text": "next: the cart totals", "module": "cart"}),
            ),
            // Asked for without text: the branch's handoff.
            ("note", json!({"kind": "handoff", "module": "cart"})),
            // Other kinds keep their module.
            (
                "note",
                json!({"kind": "decision", "text": "totals in cents", "module": "cart"}),
            ),
        ],
    );
    for handoff in &out[..2] {
        assert_eq!(first(handoff), left_out);
        assert!(handoff.contains("next: the cart totals"), "{handoff}");
    }
    assert!(
        out[2].starts_with("saved decision #") && out[2].ends_with("for module cart"),
        "{}",
        out[2]
    );
    // The command line still refuses it as a usage error.
    let usage = beacon(&repo, &home, &["note", "handoff", "x", "--module", "cart"]);
    assert_eq!(usage.status.code(), Some(2));

    drop(guard);
    let _ = std::fs::remove_dir_all(dir);
}

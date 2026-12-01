//! Decision 0045, lenient answers: a `module` that names no module, answers capped to Claude
//! Code's limit over MCP, `schema` without a `[schema] source`, and a handoff given a module.
//! Each test uses its own throwaway repo and Beacon home, and stops its daemon.

use crate::common;

use beacon::modules::{Module, close};
use beacon::schema::{dump_named, parse_files};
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
        // Files are written here without the hooks: every refresh walks for them (0047).
        .env("BEACON_WALK_MS", "0")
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

    // A module's member folder is the module, as `pack` reads it; any other folder of the view
    // is that folder.
    let out = locate("apps/web", "code");
    assert_eq!(
        first(&out),
        "no module named apps/web; answered for the module @acme/web"
    );
    assert!(out.contains("pageStyle"), "{out}");
    assert!(all_under(&out, &["apps/web/"]), "{out}");
    let out = locate("packages", "code");
    assert_eq!(
        first(&out),
        "no module named packages; answered for the folder packages"
    );
    assert!(all_under(&out, &["packages/"]), "{out}");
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

    // The default limit, 25,000 tokens: 37,500 bytes at 1.5 bytes a token, the budget cut to
    // 8,437 with its note saying where the rest is.
    let out = &mcp(&repo, &home, None, &[("read", read.clone())])[0];
    assert!(out.len() > 33_000 && out.len() <= 37_500, "{}", out.len());
    let last = out.lines().last().unwrap();
    assert!(
        last.starts_with("… ")
            && last.contains("(read src/big.ts:")
            && last.ends_with("-3000 for the rest)"),
        "{last}"
    );

    // `MAX_MCP_OUTPUT_TOKENS` sets another limit.
    let out = &mcp(&repo, &home, Some("4000"), &[("read", read.clone())])[0];
    assert!(out.len() <= 6_000 && out.len() > 5_000, "{}", out.len());
    assert!(
        out.lines().last().unwrap().ends_with("-3000 for the rest)"),
        "{out}"
    );

    // A budget the profile sets past the limit is held to the cap by the daemon itself, so
    // `read` cuts with its own note.
    write(&repo, ".beacon.toml", "[budgets]\nanswer = 100000\n");
    let out = &mcp(
        &repo,
        &home,
        Some("4000"),
        &[("read", json!({"target": "src/big.ts", "again": true}))],
    )[0];
    assert!(out.len() <= 6_000, "{}", out.len());
    assert!(
        out.lines().last().unwrap().ends_with("-3000 for the rest)"),
        "{out}"
    );

    // The command line keeps its budgets.
    let out = ok(&repo, &home, &["read", "src/big.ts", "--budget", "40000"]);
    assert!(out.len() > 150_000, "{}", out.len());

    drop(guard);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn l1_the_cap_reaches_the_daemon_so_nothing_is_cut_after_dedup_recorded_it() {
    // Four files of about 30 KB and a profile budget under the cap: four targets with no
    // budget get four times it, 16,000, over the room.
    let file = |name: &str| -> String {
        (1..=500)
            .map(|i| format!("export const {name}{i:04} = \"{}\";\n", "y".repeat(36)))
            .collect()
    };
    let files: Vec<(String, String)> = ["a", "b", "c", "d"]
        .iter()
        .map(|n| (format!("src/{n}.ts"), file(n)))
        .collect();
    let refs: Vec<(&str, &str)> = files
        .iter()
        .map(|(p, t)| (p.as_str(), t.as_str()))
        .collect();
    let (dir, repo, home) = setup("dedup", &refs);
    let guard = Guard(home.clone());
    write(&repo, ".beacon.toml", "[budgets]\nanswer = 4000\n");
    let out = mcp(
        &repo,
        &home,
        None,
        &[
            (
                "read",
                json!({"targets": ["src/a.ts", "src/b.ts", "src/c.ts", "src/d.ts"]}),
            ),
            ("read", json!({"target": "src/c.ts:400-402"})),
            ("read", json!({"target": "src/d.ts:1-2"})),
        ],
    );
    assert!(out[0].len() <= 37_500, "{}", out[0].len());
    assert!(!out[0].contains("cut here"), "the daemon cut it itself");
    let last = out[0].lines().last().unwrap();
    assert!(
        last.starts_with("… ") && last.contains("more left out (budget 8437)"),
        "{last}"
    );
    // Lines past `read`'s own cut were never recorded as sent.
    assert!(out[1].contains("export const c0400"), "{}", out[1]);
    assert!(out[2].contains("export const d0001"), "{}", out[2]);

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

    // The migrations in version order, the down one beside its up twin left out.
    assert_eq!(
        ok(&repo, &home, &["schema", "child"]),
        format!(
            "the profile names no [schema] source; read 2 migration files under apps/api/drizzle in version order, 1 down migration left out\n\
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

    // A dump-named file holding a table wins over the migrations.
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

    // Several: the one with most tables, the first in path order on a tie.
    write(
        &repo,
        "db/structure.sql",
        "CREATE TABLE more (id bigint);\nCREATE TABLE most (id bigint);\n",
    );
    let out = ok(&repo, &home, &["schema", "most"]);
    assert_eq!(
        first(&out),
        "the profile names no [schema] source; read db/structure.sql"
    );

    // Nothing: where it looked and the key to set.
    std::fs::remove_dir_all(repo.join("db")).unwrap();
    std::fs::remove_dir_all(repo.join("apps/api/drizzle")).unwrap();
    assert_eq!(
        failure(&beacon(&repo, &home, &["schema", "child"])),
        "beacon schema: the profile names no [schema] source, and none was found: no .sql file named with the word schema, structure or dump holding a CREATE TABLE, and no .sql file under a migrations, migration or drizzle folder (vendored, generated and excluded files left out); set [schema] source in the profile (docs/profile.md)"
    );

    drop(guard);
    let _ = std::fs::remove_dir_all(dir);
}

/// `beacon schema <name>` in a fresh repo of `files`, with no profile.
fn schema_of(tag: &str, files: &[(&str, &str)], name: &str) -> String {
    let (dir, repo, home) = setup(tag, files);
    let guard = Guard(home.clone());
    let out = ok(&repo, &home, &["schema", name]);
    drop(guard);
    let _ = std::fs::remove_dir_all(dir);
    out
}

#[test]
fn l2_migrations_run_in_version_order() {
    let out = schema_of(
        "flyway",
        &[
            (
                "db/migration/V1__init.sql",
                "CREATE TABLE users (id bigint);\n",
            ),
            (
                "db/migration/V2__add_email.sql",
                "ALTER TABLE users ADD COLUMN email text;\n",
            ),
            (
                "db/migration/V10__email_to_phone.sql",
                "ALTER TABLE users DROP COLUMN email;\nALTER TABLE users ADD COLUMN phone text;\n",
            ),
        ],
        "users",
    );
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines[2..], ["id bigint", "phone text"], "{out}");
}

#[test]
fn l3_a_down_section_inside_a_migration_is_not_read() {
    let out = schema_of(
        "goose",
        &[
            (
                "migrations/00001_create_users.sql",
                "-- +goose Up\nCREATE TABLE users (id bigint);\n\n-- +goose Down\nDROP TABLE users;\n",
            ),
            (
                "migrations/00002_email.sql",
                "-- +migrate Up\nALTER TABLE users ADD COLUMN email text;\n-- +migrate Down\nALTER TABLE users DROP COLUMN email;\n",
            ),
            (
                "migrations/00003_phone.sql",
                "-- migrate:up\nALTER TABLE users ADD COLUMN phone text;\n-- migrate:down\nDROP TABLE users;\n",
            ),
        ],
        "users",
    );
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(
        lines[2..],
        ["id bigint", "email text", "phone text"],
        "{out}"
    );
}

#[test]
fn l4_backtick_identifiers_and_files_with_no_table() {
    let src = "CREATE TABLE `users` (\n\t`id` integer PRIMARY KEY NOT NULL,\n\t`na``me` text NOT NULL\n);\n--> statement-breakpoint\nCREATE INDEX `users_name` ON `users` (`na``me`);\nALTER TABLE `users` ADD `email` text;\n";
    assert_eq!(
        parse_files(&[("drizzle/0000_init.sql", [0xab; 20], src)]).answer("users", 800),
        "drizzle/0000_init.sql:1-4  users  [abababa]\nid integer not null\nna`me text not null\nemail text\nprimary key (id)\nindex users_name (`na``me`)"
    );
    let out = schema_of(
        "notable",
        &[("drizzle/0000_seed.sql", "INSERT INTO users VALUES (1);\n")],
        "users",
    );
    assert_eq!(
        out,
        "the profile names no [schema] source; read 1 migration file under drizzle in version order\nno CREATE TABLE statement was understood in drizzle/0000_seed.sql\n"
    );
}

#[test]
fn l5_vendored_generated_and_excluded_migrations_are_left_out() {
    let (dir, repo, home) = setup(
        "vendor",
        &[
            (
                "db/migrations/0001_init.sql",
                "CREATE TABLE users (id bigint);\n",
            ),
            (
                "vendor/github.com/acme/queue/migrations/001_init.sql",
                "DROP TABLE IF EXISTS users;\n",
            ),
            (
                "node_modules/somepkg/migrations/001.sql",
                "CREATE TABLE jobs (id bigint);\n",
            ),
            (
                "third/migrations/001.sql",
                "CREATE TABLE third (id bigint);\n",
            ),
        ],
    );
    let guard = Guard(home.clone());
    write(
        &repo,
        ".beacon.toml",
        "[exclude]\nsearch = [\"third/**\"]\n",
    );
    let out = ok(&repo, &home, &["schema", "users"]);
    assert_eq!(
        first(&out),
        "the profile names no [schema] source; read 1 migration file under db/migrations in version order"
    );
    assert!(
        out.contains("db/migrations/0001_init.sql:1-1  users"),
        "{out}"
    );
    drop(guard);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn l6_a_member_folder_answers_for_the_whole_module_in_locate_and_pack() {
    let (dir, repo, home) = setup(
        "member",
        &[
            (
                "src/modules/cart/total.ts",
                "export function cartTotal() {}\n",
            ),
            (
                "web/modules/cart/view.ts",
                "export function cartView() {}\n",
            ),
            (
                "tests/cart/total.test.ts",
                "test(\"cart total\", () => {});\n",
            ),
        ],
    );
    let guard = Guard(home.clone());
    write(
        &repo,
        ".beacon.toml",
        "[modules]\nadapter = \"directory\"\nroots = [\"src/modules/*\", \"web/modules/*\"]\ntests = [\"tests/{module}/**\"]\n",
    );
    let said = "no module named src/modules/cart; answered for the module cart";
    let out = ok(
        &repo,
        &home,
        &[
            "locate",
            "cart",
            "--module",
            "src/modules/cart",
            "--kind",
            "tests",
        ],
    );
    assert_eq!(first(&out), said);
    assert!(out.contains("tests/cart/total.test.ts"), "{out}");
    let out = ok(
        &repo,
        &home,
        &["locate", "cart", "--module", "src/modules/cart"],
    );
    assert!(out.contains("web/modules/cart/view.ts"), "{out}");
    let out = ok(&repo, &home, &["pack", "src/modules/cart"]);
    assert_eq!(first(&out), said);
    drop(guard);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn l7_renames_and_drops_follow_into_constraints_and_foreign_keys() {
    let src = "CREATE TABLE users (id bigint PRIMARY KEY, email text UNIQUE);\n\
               CREATE TABLE orders (user_id bigint REFERENCES users(id), FOREIGN KEY (user_id) REFERENCES users(id));\n\
               ALTER TABLE users RENAME TO accounts;\n\
               ALTER TABLE accounts RENAME COLUMN id TO account_id;\n\
               ALTER TABLE orders RENAME COLUMN user_id TO account_id;\n\
               ALTER TABLE accounts DROP COLUMN email;\n";
    let s = parse_files(&[("s.sql", [0xab; 20], src)]);
    assert_eq!(
        s.answer("accounts", 800),
        "s.sql:1-1  accounts  [abababa]\naccount_id bigint\nprimary key (account_id)\nreferenced by: orders(account_id)"
    );
    assert_eq!(
        s.answer("orders", 800),
        "s.sql:2-2  orders  [abababa]\naccount_id bigint -> accounts(account_id)\nforeign key (account_id) -> accounts(account_id)"
    );
}

#[test]
fn l8_if_not_exists_keeps_what_is_there() {
    let src = "CREATE TABLE users (id bigint);\nALTER TABLE users ADD COLUMN email text;\n\
               CREATE TABLE IF NOT EXISTS users (id bigint PRIMARY KEY);\n\
               ALTER TABLE users ADD COLUMN IF NOT EXISTS note text;\n\
               ALTER TABLE users ADD COLUMN IF NOT EXISTS note text;\n";
    assert_eq!(
        parse_files(&[("s.sql", [0xab; 20], src)]).answer("users", 800),
        "s.sql:1-1  users  [abababa]\nid bigint\nemail text\nnote text"
    );
}

#[test]
fn l9_down_migrations_are_told_by_their_twin_or_their_folder() {
    let out = schema_of(
        "downs",
        &[
            ("db/migration/V1__init.sql", "CREATE TABLE p (id bigint);\n"),
            (
                "db/migration/V2__price_mark_down.sql",
                "ALTER TABLE p ADD COLUMN discount int;\n",
            ),
            (
                "db/migration/V3__email.sql",
                "ALTER TABLE p ADD COLUMN email text;\n",
            ),
            (
                "db/migration/undo/V3__email.sql",
                "ALTER TABLE p DROP COLUMN email;\n",
            ),
            (
                "db/migration/U3__email.sql",
                "ALTER TABLE p DROP COLUMN email;\n",
            ),
            (
                "db/migration/V4__x_up.sql",
                "ALTER TABLE p ADD COLUMN x int;\n",
            ),
            (
                "db/migration/V4__x_down.sql",
                "ALTER TABLE p DROP COLUMN x;\n",
            ),
        ],
        "p",
    );
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(
        lines[0],
        "the profile names no [schema] source; read 4 migration files under db/migration in version order, 3 down migrations left out"
    );
    assert_eq!(
        lines[2..],
        ["id bigint", "discount int", "email text", "x int"],
        "{out}"
    );
}

#[test]
fn l10_a_stray_file_whose_name_holds_a_word_does_not_beat_the_migrations() {
    let out = schema_of(
        "seed",
        &[
            (
                "db/migrations/0001_init.sql",
                "CREATE TABLE users (id bigint);\n",
            ),
            (
                "scripts/seed_infrastructure.sql",
                "INSERT INTO users VALUES (1);\n",
            ),
            ("scripts/schema_notes.sql", "-- nothing here\n"),
        ],
        "users",
    );
    assert!(
        out.starts_with(
            "the profile names no [schema] source; read 1 migration file under db/migrations"
        ),
        "{out}"
    );
    assert!(dump_named("db/schema.sql") && dump_named("structure_dump.SQL"));
    assert!(!dump_named("scripts/seed_infrastructure.sql") && !dump_named("schema.ts"));
}

#[test]
fn l11_close_prefers_a_whole_name_and_reads_backslashes() {
    let module = |name: &str| Module {
        name: name.into(),
        ..Module::default()
    };
    let modules = [module("@acme/ui"), module("cart"), module("ui")];
    assert_eq!(close(&modules, "UI").map(|m| m.name.as_str()), Some("ui"));
    assert_eq!(
        close(&modules, "src\\modules\\Cart").map(|m| m.name.as_str()),
        Some("cart")
    );
    // Two at the best rank: none.
    let two = [module("@a/web"), module("@b/web")];
    assert!(close(&two, "web").is_none());
}

#[test]
fn l12_many_migration_folders_are_named_in_a_bounded_line() {
    let files: Vec<(String, &str)> = (1..=5)
        .map(|i| {
            (
                format!("svc{i}/migrations/001.sql"),
                "CREATE TABLE t (id bigint);\n",
            )
        })
        .collect();
    let refs: Vec<(&str, &str)> = files.iter().map(|(p, t)| (p.as_str(), *t)).collect();
    let out = schema_of("roots", &refs, "t");
    assert_eq!(
        first(&out),
        "the profile names no [schema] source; read 5 migration files under svc1/migrations, svc2/migrations, svc3/migrations and 2 more folders in version order"
    );
}

#[test]
fn l13_statements_inside_a_do_block_are_read() {
    let src = "CREATE TABLE \"users\" (\"id\" uuid PRIMARY KEY);\n\
               CREATE TABLE \"orders\" (\"user_id\" uuid NOT NULL);\n\
               DO $$ BEGIN\n ALTER TABLE \"orders\" ADD CONSTRAINT \"orders_user_fk\" FOREIGN KEY (\"user_id\") REFERENCES \"public\".\"users\"(\"id\") ON DELETE no action;\n\
               EXCEPTION\n WHEN duplicate_object THEN null;\nEND $$;\n";
    let s = parse_files(&[("s.sql", [0xab; 20], src)]);
    assert_eq!(
        s.answer("orders", 800),
        "s.sql:2-2  orders  [abababa]\nuser_id uuid not null -> users(id)"
    );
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

#[test]
fn ll1_a_half_written_do_block_with_non_ascii_text_does_not_panic() {
    let src = "CREATE TABLE u (id int);\nDO $$ BEGIN\n-- é\n";
    assert_eq!(
        parse_files(&[("s.sql", [0xab; 20], src)]).answer("u", 800),
        "s.sql:1-1  u  [abababa]\nid int"
    );
    let (dir, repo, home) = setup(
        "wip",
        &[(
            "migrations/0001_init.sql",
            "CREATE TABLE users (id bigint primary key);\n",
        )],
    );
    let guard = Guard(home.clone());
    write(&repo, "migrations/0002_wip.sql", "DO $$ BEGIN\n-- café\n");
    let out = ok(&repo, &home, &["schema", "users"]);
    assert!(out.contains("\nid bigint\nprimary key (id)"), "{out}");
    drop(guard);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn ll1_no_input_panics_the_scanner() {
    // Every prefix of inputs mixing every construct with multibyte text, then random splices
    // of their pieces: parsing and answering never panic.
    let seeds = [
        "CREATE TABLE \"é\" (\"ü\" text DEFAULT E'\\é''x', `ß` int REFERENCES \"é\"(\"ü\"));\n",
        "DO $é$ BEGIN ALTER TABLE t ADD CONSTRAINT c FOREIGN KEY (a) REFERENCES u(b); END $é$;\n",
        "DO $$ BEGIN\n-- café ☕\n/* ünclosed",
        "ALTER TABLE `日本` RENAME COLUMN `名` TO `前`; DROP TABLE IF EXISTS \"x\", 'y';\n",
        "CREATE UNIQUE INDEX \"i\" ON t USING gist ((a::text)) WHERE b = 'ñ';\n-- +goose Down\n",
        "CREATE TABLE t (a int CHECK (a > 0), PRIMARY KEY (a), EXCLUDE USING gist (a WITH =));",
    ];
    let names = ["é", "t", "ü", "x", "前", ""];
    let check = |src: &str| {
        let s = parse_files(&[("s.sql", [0; 20], src)]);
        for n in names {
            let _ = s.answer(n, 50);
        }
    };
    for seed in seeds {
        for (i, _) in seed.char_indices() {
            check(&seed[..i]);
            check(&seed[i..]);
        }
    }
    let pieces: Vec<&str> = seeds
        .iter()
        .flat_map(|s| s.split_inclusive([' ', '(', '$', '\'', '"', '`']))
        .collect();
    let mut x: u64 = 0x9e37_79b9_7f4a_7c15;
    for _ in 0..3_000 {
        let mut src = String::new();
        for _ in 0..12 {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            src.push_str(pieces[(x % pieces.len() as u64) as usize]);
        }
        check(&src);
    }
}

#[test]
fn ll2_a_long_left_out_list_is_bounded_and_a_lowered_budget_is_said() {
    let big: String = (1..=3000)
        .map(|i| format!("export const value{i:05} = \"{}\";\n", "x".repeat(28)))
        .collect();
    let folder = "src/a_rather_long_folder_name_for_the_many_small_files";
    let small: Vec<(String, String)> = (0..300)
        .map(|i| {
            (
                format!("{folder}/f{i:03}.ts"),
                format!("export const f{i} = 1;\n"),
            )
        })
        .collect();
    let mut files: Vec<(&str, &str)> = vec![("src/big.ts", big.as_str())];
    files.extend(small.iter().map(|(p, t)| (p.as_str(), t.as_str())));
    let (dir, repo, home) = setup("leftout", &files);
    let guard = Guard(home.clone());
    let mut targets = vec!["src/big.ts".to_string()];
    targets.extend(small.iter().map(|(p, _)| p.clone()));
    let out = &mcp(
        &repo,
        &home,
        None,
        &[("read", json!({"targets": targets, "budget": 40000}))],
    )[0];
    assert!(out.len() <= 37_500, "{}", out.len());
    assert!(!out.contains("cut here"), "{out}");
    assert!(
        out.starts_with("budget 40000 lowered to 8437, the most an answer over MCP gets within Claude Code's limit of 25000 tokens\n"),
        "{}",
        &out[..200]
    );
    let last = out.lines().last().unwrap();
    assert!(
        last.starts_with("… 300 more left out (budget 8437): ") && last.ends_with(", and 290 more"),
        "{last}"
    );
    drop(guard);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn ll3_a_test_fixture_does_not_beat_the_migrations() {
    let out = schema_of(
        "fixture",
        &[
            (
                "db/migrations/0001_init.sql",
                "CREATE TABLE users (id bigint);\n",
            ),
            (
                "db/migrations/0002_email.sql",
                "ALTER TABLE users ADD COLUMN email text;\n",
            ),
            (
                "tests/fixtures/schema.sql",
                "CREATE TABLE widgets (id int);\n",
            ),
            (
                "spec/fixtures/structure.sql",
                "CREATE TABLE gadgets (id int);\n",
            ),
        ],
        "users",
    );
    assert!(
        out.starts_with(
            "the profile names no [schema] source; read 2 migration files under db/migrations"
        ),
        "{out}"
    );
    assert!(out.ends_with("\nid bigint\nemail text\n"), "{out}");
}

#[test]
fn ll4_dump_names_in_compound_and_camel_case() {
    for yes in [
        "db/DatabaseSchema.sql",
        "dbschema.sql",
        "initSchema.SQL",
        "pgdump.sql",
        "Schema.Sql",
        "structure_dump.sql",
    ] {
        assert!(dump_named(yes), "{yes}");
    }
    for no in [
        "scripts/seed_infrastructure.sql",
        "schemas.sql",
        "schema.ts",
        "dumpling.sql",
    ] {
        assert!(!dump_named(no), "{no}");
    }
}

#[test]
fn ll7_dropping_a_column_drops_the_foreign_keys_to_it() {
    let src = "CREATE TABLE a (id int, code text UNIQUE);\n\
               CREATE TABLE b (c text REFERENCES a(code), d int REFERENCES a(id), FOREIGN KEY (c, d) REFERENCES a(code, id));\n\
               ALTER TABLE a DROP COLUMN code CASCADE;\n";
    let s = parse_files(&[("s.sql", [0xab; 20], src)]);
    assert_eq!(
        s.answer("b", 800),
        "s.sql:2-2  b  [abababa]\nc text\nd int -> a(id)"
    );
}

//! The schema tool: golden answers from a synthetic pg_dump-style file and a hand-written one,
//! the budget cut, then through the daemon and the CLI on throwaway git repos with a temp
//! Beacon home.

use beacon::client::Client;
use beacon::daemon::spawn::is_alive;
use beacon::schema::parse;
use serde_json::Value;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{Duration, Instant};

const DUMP: &str = include_str!("fixtures/schema/dump.sql");
const HAND: &str = include_str!("fixtures/schema/handwritten.sql");
const HASH: [u8; 20] = [0xab; 20];

fn dump(name: &str) -> String {
    parse(DUMP).answer("docs/schema.sql", &HASH, name, 800)
}

const ORDERS: &str = "\
docs/schema.sql:38-46  public.orders  [abababa]
id bigint not null identity
customer_id bigint not null -> public.customers(id)
status text not null default 'new'
code text not null
total numeric(12, 2) not null default 0
note text
check ((total >= (0)::numeric) AND (note IS DISTINCT FROM 'a;b'))
primary key (id)
unique (customer_id, code)
index orders_status_idx (status) where (status <> 'done'::text)
referenced by: billing.invoices(order_id), public.order_lines(order_id)";

#[test]
fn a_table_from_the_dump() {
    assert_eq!(dump("public.orders"), ORDERS);
    assert_eq!(dump("PUBLIC.Orders"), ORDERS);
    assert_eq!(
        dump("billing.invoices"),
        "\
docs/schema.sql:59-64  billing.invoices  [abababa]
id bigint not null
order_id bigint not null -> public.orders(id)
line_no integer
order text
primary key (id)
foreign key (order_id, line_no) -> public.order_lines(order_id, line_no)
index invoices_order_gin using gin (\"order\")"
    );
    assert_eq!(
        dump("customers"),
        "\
docs/schema.sql:32-36  public.customers  [abababa]
id bigint not null default nextval('public.customers_id_seq'::regclass)
email character varying(200) not null
created_at timestamp with time zone not null default now()
primary key (id)
unique index customers_email_key (lower((email)::text))
referenced by: public.orders(customer_id)"
    );
}

#[test]
fn a_table_name_in_two_schemas() {
    assert_eq!(
        dump("orders"),
        format!(
            "{ORDERS}

docs/schema.sql:54-57  billing.orders  [abababa]
id bigint not null
amount numeric not null
primary key (id)"
        )
    );
    assert!(dump("billing.orders").starts_with("docs/schema.sql:54-57  billing.orders"));
}

#[test]
fn a_column_a_partial_name_and_no_match() {
    assert_eq!(
        dump("line_no"),
        "billing.invoices.line_no  integer\npublic.order_lines.line_no  integer not null"
    );
    assert_eq!(dump("\"order\""), "billing.invoices.order  text");
    assert_eq!(
        dump("ord"),
        "\
billing.orders  2 columns  docs/schema.sql:54-57
public.order_lines  3 columns  docs/schema.sql:48-52
public.orders  6 columns  docs/schema.sql:38-46"
    );
    assert_eq!(dump("nothing"), "no table or column matches \"nothing\"");
    // Text in comments, function bodies and views is never a table.
    for name in ["ghost", "fake", "also_fake", "open_orders"] {
        assert_eq!(dump(name), format!("no table or column matches \"{name}\""));
    }
}

#[test]
fn a_hand_written_file_gives_the_same_shape() {
    let s = parse(HAND);
    assert_eq!(
        s.answer("schema.sql", &HASH, "orders", 800),
        "\
schema.sql:8-15  orders  [abababa]
id bigint identity
customer_id bigint not null -> customers(id)
status text not null default 'new'
code text not null
Total numeric(12,2) not null
primary key (id)
check (\"Total\" >= 0)
unique (customer_id, code)
index orders_status_idx (status) where status <> 'done'
referenced by: order_lines(order_id)"
    );
    assert_eq!(
        s.answer("schema.sql", &HASH, "order_lines", 800),
        "\
schema.sql:17-22  order_lines  [abababa]
order_id bigint not null -> orders
line_no int not null
primary key (order_id, line_no)
check (line_no > 0)"
    );
    assert_eq!(
        s.answer("schema.sql", &HASH, "customers", 800),
        "\
schema.sql:3-6  customers  [abababa]
id bigint identity
email varchar(200) not null
primary key (id)
unique (email)
referenced by: orders(customer_id)"
    );
}

#[test]
fn a_wide_table_is_cut_to_the_budget() {
    let mut sql = String::from("CREATE TABLE public.wide (\n");
    for i in 0..200 {
        writeln!(sql, "    column_number_{i} text NOT NULL,").unwrap();
    }
    sql.push_str("    last text\n);\n");
    let out = parse(&sql).answer("w.sql", &HASH, "wide", 100);
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines[0], "w.sql:1-203  public.wide  [abababa]");
    assert_eq!(lines[1], "column_number_0 text not null");
    let shown = lines.len() - 1;
    assert_eq!(
        *lines.last().unwrap(),
        format!("… {} more left out (budget 100)", 202 - shown)
    );
    let kept = out.rsplit_once('\n').unwrap().0;
    assert!(beacon::budget::tokens(kept) <= 100, "{out}");
}

/// Generates a dump of 300 tables, about 25,000 lines, and times parsing it.
/// Run with `cargo test --release --test schema -- --ignored --nocapture`.
#[test]
#[ignore]
fn parse_timing() {
    let mut sql = String::new();
    for t in 0..300 {
        writeln!(sql, "--\n-- Name: t{t}; Type: TABLE; Schema: public\n--\n").unwrap();
        writeln!(sql, "CREATE TABLE public.t{t} (").unwrap();
        for c in 0..68 {
            writeln!(
                sql,
                "    c{c} character varying(40) DEFAULT 'x'::character varying NOT NULL,"
            )
            .unwrap();
        }
        writeln!(sql, "    id bigint NOT NULL\n);\n").unwrap();
        writeln!(
            sql,
            "ALTER TABLE ONLY public.t{t}\n    ADD CONSTRAINT t{t}_pkey PRIMARY KEY (id);\n"
        )
        .unwrap();
        writeln!(
            sql,
            "CREATE INDEX t{t}_c1_idx ON public.t{t} USING btree (c1) WHERE (c2 <> 'y'::text);\n"
        )
        .unwrap();
        if t > 0 {
            writeln!(sql, "ALTER TABLE ONLY public.t{t}\n    ADD CONSTRAINT t{t}_fk FOREIGN KEY (c0) REFERENCES public.t{}(id);\n", t - 1).unwrap();
        }
    }
    let lines = sql.lines().count();
    let mut times: Vec<f64> = (0..10)
        .map(|_| {
            let start = Instant::now();
            let s = parse(&sql);
            let ms = start.elapsed().as_secs_f64() * 1000.0;
            assert!(s.answer("s.sql", &HASH, "t299", 100_000).contains("c67"));
            ms
        })
        .collect();
    times.sort_by(f64::total_cmp);
    println!(
        "parsed 300 tables, {lines} lines, {} KB: median {:.1} ms over 10 (min {:.1}, max {:.1})",
        sql.len() / 1024,
        times[5],
        times[0],
        times[9]
    );
}

// Through the daemon and the CLI.

fn exe() -> &'static Path {
    Path::new(env!("CARGO_BIN_EXE_beacon"))
}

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

/// A fresh folder holding `repo/` with `files` committed; returns the folder, the repo and
/// the Beacon home.
fn setup(name: &str, files: &[(&str, &str)]) -> (PathBuf, PathBuf, PathBuf) {
    let dir = std::env::temp_dir().join(format!("beacon-schema-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let repo = dir.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q"]);
    git(&repo, &["config", "core.autocrlf", "false"]);
    git(&repo, &["config", "user.name", "t"]);
    git(&repo, &["config", "user.email", "t@example.com"]);
    for (path, content) in files {
        write(&repo, path, content);
    }
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "one"]);
    (dir.clone(), repo, dir.join("home"))
}

/// Stops the home's daemon when dropped and waits for its process to exit.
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
    Command::new(exe())
        .args(args)
        .current_dir(dir)
        .env("BEACON_HOME", home)
        .env("BEACON_REFRESH_MS", "0")
        .output()
        .unwrap()
}

fn stdout(out: &Output) -> String {
    assert!(out.status.success(), "{out:?}");
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn failure(out: &Output) -> String {
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    String::from_utf8_lossy(&out.stderr).trim().to_string()
}

#[test]
fn schema_through_the_daemon_and_the_cli() {
    let (dir, repo, home) = setup("daemon", &[("docs/schema.sql", DUMP)]);
    let _guard = Guard(home.clone());

    // No profile, then a profile naming a file that is not there.
    assert_eq!(
        failure(&beacon(&repo, &home, &["schema", "orders"])),
        "beacon schema: this repo's profile names no schema source"
    );
    write(
        &repo,
        ".beacon.toml",
        "[schema]\nsource = \"docs/missing.sql\"\n",
    );
    assert_eq!(
        failure(&beacon(&repo, &home, &["schema", "orders"])),
        "beacon schema: schema source docs/missing.sql is not a file in this worktree"
    );

    // The real source.
    write(
        &repo,
        ".beacon.toml",
        "[schema]\nsource = \"docs/schema.sql\"\n",
    );
    let hash = &git(&repo, &["hash-object", "docs/schema.sql"])[..7];
    let out = stdout(&beacon(&repo, &home, &["schema", "public.orders"]));
    assert_eq!(out.trim_end(), ORDERS.replace("abababa", hash));
    let out = stdout(&beacon(
        &repo,
        &home,
        &["schema", "orders", "--budget", "20"],
    ));
    assert!(
        out.trim_end().ends_with("more left out (budget 20)"),
        "{out}"
    );

    // The pointer line is one `read` accepts.
    let first = out.lines().next().unwrap().to_string();
    let read = stdout(&beacon(&repo, &home, &["read", &first]));
    assert!(read.contains("CREATE TABLE public.orders ("), "{read}");

    // An uncommitted edit is seen on the next call.
    let edited = DUMP.replace(
        "    email character varying(200) NOT NULL,",
        "    email character varying(200) NOT NULL,\n    phone text,",
    );
    write(&repo, "docs/schema.sql", &edited);
    assert_eq!(
        stdout(&beacon(&repo, &home, &["schema", "phone"])).trim_end(),
        "public.customers.phone  text"
    );

    // A source the profile never indexes is still read.
    write(
        &repo,
        ".beacon.toml",
        "[exclude]\nnever_index = [\"docs/**\"]\n[schema]\nsource = \"docs/schema.sql\"\n",
    );
    assert_eq!(
        stdout(&beacon(&repo, &home, &["schema", "phone"])).trim_end(),
        "public.customers.phone  text"
    );

    // Each call has its ledger row.
    let ledger = stdout(&beacon(&dir, &home, &["ledger"]));
    assert!(ledger.contains("| schema | 6 | 2 |"), "{ledger}");
}

#[test]
fn a_column_named_exclude_is_a_column() {
    let src = "CREATE TABLE public.rules (\n    id bigint NOT NULL,\n    exclude boolean DEFAULT false,\n    EXCLUDE USING gist (id WITH =)\n);\n";
    assert_eq!(
        parse(src).answer("s.sql", &HASH, "rules", 800),
        "s.sql:1-5  public.rules  [abababa]\nid bigint not null\nexclude boolean default false"
    );
}

#[test]
fn an_escape_string_with_a_backslash_quote_does_not_end_early() {
    let src = "CREATE TABLE public.a (\n    note text DEFAULT E'it\\'s; here'\n);\nCREATE TABLE public.b (\n    id bigint\n);\n";
    let schema = parse(src);
    assert_eq!(
        schema.answer("s.sql", &HASH, "a", 800),
        "s.sql:1-3  public.a  [abababa]\nnote text default E'it\\'s; here'"
    );
    assert_eq!(
        schema.answer("s.sql", &HASH, "b", 800),
        "s.sql:4-6  public.b  [abababa]\nid bigint"
    );
}

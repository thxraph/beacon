//! The failure kind each failed call gets in its ledger row (state step 9, decision 0064), from
//! the errors the daemon really returns, through the built binary.

mod common;

use beacon::client::Client;
use common::{Guard, beacon, exe, git, write};
use serde_json::json;
use std::path::Path;

/// The ledger's rows in order: (tool, ok, failure).
fn rows(home: &Path) -> Vec<(String, bool, Option<String>)> {
    let conn = rusqlite::Connection::open(home.join("state.db")).unwrap();
    conn.prepare("SELECT tool, ok, failure FROM ledger ORDER BY id")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap()
}

#[test]
fn each_failure_is_recorded_with_its_kind() {
    let (dir, repo) = common::repo("failures", "kinds");
    let home = dir.join("home");
    let _guard = Guard(home.clone());
    write(
        &repo,
        "src/cart.ts",
        "export function cartTotal(items: number[]) {\n  return items.length;\n}\n",
    );
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "one"]);
    let calls: [(&Path, &[&str], Option<&str>); 8] = [
        (&repo, &["locate", "cartTotal"], None),
        (&repo, &["read", "src/nope.ts"], Some("no-such-file")),
        (&repo, &["read", "../elsewhere.ts"], Some("no-such-file")),
        (&repo, &["read", "src/cart.ts#nope"], Some("no-such-name")),
        (
            &repo,
            &["read", "src/cart.ts:1-3  function cartTotal()  [deadbee]"],
            Some("stale-pointer"),
        ),
        (&repo, &["read", "src/cart.ts:"], Some("bad-args")),
        (&repo, &["pack", "web"], Some("no-modules")),
        (&repo, &["schema", "users"], Some("no-schema")),
    ];
    for (folder, args, kind) in calls {
        let out = beacon(folder, &home, args);
        assert_eq!(out.status.success(), kind.is_none(), "{args:?}: {out:?}");
    }
    // A session's call from a folder in no repo (the command line refuses that itself), and
    // from a folder holding only paused repos.
    let outside = dir.join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    let mut client = Client::connect_exe(&home, exe()).unwrap();
    let mut locate = |cwd: &Path| {
        let params = json!({"cwd": cwd.to_string_lossy(), "query": "cartTotal",
            "session": "0123456789abcdef", "follow": false});
        assert!(client.call("locate", params).is_err());
    };
    locate(&outside);
    let other = dir.join("other");
    common::init(&other);
    for r in [&repo, &other] {
        let c = beacon::git::discover(r).unwrap();
        beacon::registry::set(&home, &c.common_dir, true).unwrap();
    }
    locate(&dir);
    let mut want: Vec<(String, bool, Option<String>)> = calls
        .iter()
        .map(|(_, args, kind)| (args[0].to_string(), kind.is_none(), kind.map(String::from)))
        .collect();
    for kind in ["not-in-repo", "paused"] {
        want.push(("locate".into(), false, Some(kind.into())));
    }
    assert_eq!(rows(&home), want);

    // `beacon ledger` counts them by tool and kind.
    let out = beacon(&repo, &home, &["ledger"]);
    let text = common::stdout(&out);
    for row in [
        "| tool | failed because | calls |",
        "| read | no-such-file | 2 |",
        "| read | bad-args | 1 |",
        "| pack | no-modules | 1 |",
        "| schema | no-schema | 1 |",
        "| locate | not-in-repo | 1 |",
        "| locate | paused | 1 |",
    ] {
        assert!(text.contains(row), "{row}\n{text}");
    }
}

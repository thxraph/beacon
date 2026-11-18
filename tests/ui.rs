//! `beacon ui`: the page and `/api/` over raw HTTP/1.1 on a `TcpStream`, the access rules, and
//! one full flow. Each test uses its own Beacon home and stops its daemon in a guard.

mod common;

use common::{Guard, exe, folder, git, init, write};
use serde_json::{Value, json};
use std::io::{Read, Write};
use std::net::{IpAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::Command;

fn repo(dir: &Path, name: &str) -> PathBuf {
    let repo = dir.join(name);
    for (path, text) in [
        (
            "src/cart.ts",
            "export function cartTotal() {\n  return 1;\n}\n",
        ),
        ("vendor/v.ts", "export const v = 1;\n"),
    ] {
        write(&repo, path, text);
    }
    init(&repo);
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "one"]);
    repo
}

/// The page's port and token, from `beacon ui --no-open`.
struct Page {
    port: u16,
    token: String,
}

fn open(home: &Path) -> Page {
    let out = Command::new(exe())
        .args(["ui", "--no-open"])
        .env("BEACON_HOME", home)
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    // The first line is the address on this machine; a second one the address on the LAN.
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    let url = text.lines().next().unwrap_or_default().trim().to_string();
    let rest = url.strip_prefix("http://127.0.0.1:").expect(&url);
    let (port, token) = rest.split_once("/?t=").expect(&url);
    assert_eq!(token.len(), 64, "{url}");
    assert!(token.bytes().all(|b| b.is_ascii_hexdigit()), "{url}");
    Page {
        port: port.parse().unwrap(),
        token: token.to_string(),
    }
}

/// A response: status, headers (names lower case) and body.
struct Resp {
    status: u16,
    headers: Vec<(String, String)>,
    body: String,
}

impl Resp {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }

    fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap_or_else(|_| panic!("{}", self.body))
    }
}

/// Sends one HTTP/1.1 request, with `headers` as given (Host included), and reads the reply.
fn send(port: u16, method: &str, path: &str, headers: &[(&str, &str)], body: &[u8]) -> Resp {
    send_to(
        IpAddr::from([127, 0, 0, 1]),
        port,
        method,
        path,
        headers,
        body,
    )
}

/// `send` to the address `ip` of this machine: from a LAN address, the daemon sees a peer on
/// the LAN.
fn send_to(
    ip: IpAddr,
    port: u16,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: &[u8],
) -> Resp {
    let mut s = TcpStream::connect((ip, port)).unwrap();
    let mut head = format!("{method} {path} HTTP/1.1\r\n");
    for (k, v) in headers {
        head.push_str(&format!("{k}: {v}\r\n"));
    }
    head.push_str(&format!(
        "Content-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    ));
    s.write_all(head.as_bytes()).unwrap();
    s.write_all(body).unwrap();
    let mut raw = Vec::new();
    s.read_to_end(&mut raw).unwrap();
    let raw = String::from_utf8_lossy(&raw).into_owned();
    let (head, body) = raw.split_once("\r\n\r\n").expect(&raw);
    let mut lines = head.lines();
    let status = lines
        .next()
        .unwrap()
        .split(' ')
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    let headers = lines
        .filter_map(|l| l.split_once(':'))
        .map(|(k, v)| (k.trim().to_lowercase(), v.trim().to_string()))
        .collect();
    Resp {
        status,
        headers,
        body: body.to_string(),
    }
}

impl Page {
    fn host(&self) -> String {
        format!("127.0.0.1:{}", self.port)
    }

    fn get(&self, path: &str) -> Resp {
        send(self.port, "GET", path, &[("Host", &self.host())], b"")
    }

    /// An API call with the right headers.
    fn api(&self, method: &str, params: Value) -> Value {
        let r = send(
            self.port,
            "POST",
            &format!("/api/{method}"),
            &[
                ("Host", &self.host()),
                ("Content-Type", "application/json"),
                ("X-Beacon-Token", &self.token),
                ("Origin", &format!("http://{}", self.host())),
            ],
            params.to_string().as_bytes(),
        );
        assert_eq!(r.status, 200, "{}", r.body);
        let v = r.json();
        assert_eq!(v["ok"], json!(true), "{method}: {v}");
        v["result"].clone()
    }
}

#[test]
fn ui_no_open_prints_an_address_that_serves_the_page() {
    let (_dir, home) = folder("ui", "page");
    let _guard = Guard(home.clone());
    let page = open(&home);
    let r = page.get(&format!("/?t={}", page.token));
    assert_eq!(r.status, 200);
    assert!(r.body.contains("<main id=\"app\""), "{}", r.body);
    let icon = "<link rel=\"icon\" type=\"image/svg+xml\" href=\"/favicon.svg\">";
    assert!(r.body.contains(icon), "{}", r.body);
    assert_eq!(r.header("content-type"), Some("text/html; charset=utf-8"));
    for (name, value) in [
        (
            "content-security-policy",
            "default-src 'self'; frame-ancestors 'none'",
        ),
        ("x-content-type-options", "nosniff"),
        ("referrer-policy", "no-referrer"),
        ("cache-control", "no-store"),
    ] {
        assert_eq!(r.header(name), Some(value), "{name}");
    }
    assert!(r.header("access-control-allow-origin").is_none());

    // Without the token, or with a wrong one: the short page that says to run `beacon ui`.
    for path in ["/", "/?t=0123", &format!("/?t={}x", page.token)] {
        let r = page.get(path);
        assert_eq!(r.status, 403, "{path}");
        assert!(r.body.contains("beacon ui"), "{}", r.body);
        assert!(r.body.contains(icon), "{}", r.body);
        assert_eq!(r.header("cache-control"), Some("no-store"));
    }
    assert_eq!(page.get("/app.js").status, 200);
    assert_eq!(
        page.get("/app.css").header("content-type"),
        Some("text/css; charset=utf-8")
    );
    let r = page.get("/favicon.svg");
    assert_eq!(r.status, 200);
    assert_eq!(r.header("content-type"), Some("image/svg+xml"));
    assert!(r.body.starts_with("<svg"), "{}", r.body);
    let r = page.get("/nothing");
    assert_eq!(r.status, 404);
    assert_eq!(r.header("x-content-type-options"), Some("nosniff"));
    assert_eq!(page.get("/api/nothing").status, 404);

    // The listener stays: a second `beacon ui` prints the same address.
    let again = open(&home);
    assert_eq!((again.port, again.token), (page.port, page.token));
}

/// Starts the home's daemon the way any client does (not through `beacon ui`).
fn start_plainly(home: &Path) {
    let mut c = beacon::client::Client::connect_exe(home, exe()).unwrap();
    c.call("ping", Value::Null).unwrap();
}

/// GET `/` with `token`: whether the page was served (true), refused (false), or nothing
/// listens on the port (None).
fn page_served(port: u16, token: &str) -> Option<bool> {
    TcpStream::connect(("127.0.0.1", port)).ok()?;
    let host = format!("127.0.0.1:{port}");
    let r = send(
        port,
        "GET",
        &format!("/?t={token}"),
        &[("Host", &host)],
        b"",
    );
    Some(r.status == 200)
}

#[test]
fn the_page_keeps_its_address_across_daemon_restarts() {
    let (_dir, home) = folder("ui", "stable");
    let _guard = Guard(home.clone());
    // A daemon nobody asked for the page serves none and remembers none.
    start_plainly(&home);
    assert!(!beacon::ui::remembered(&home).exists());
    let page = open(&home);
    let log = || std::fs::read_to_string(home.join("daemon.log")).unwrap();
    assert!(!log().contains(&page.token), "the token is in the log");

    // Stopped, then started by a plain client: the same address works, the old token too.
    common::stop(&home);
    assert_eq!(page_served(page.port, &page.token), None);
    start_plainly(&home);
    assert_eq!(page_served(page.port, &page.token), Some(true));
    assert_eq!(page_served(page.port, &"0".repeat(64)), Some(false));
    assert!(page.api("repo.list", json!({}))["repos"].is_array());
    let r = send(
        page.port,
        "POST",
        "/api/repo.list",
        &[
            ("Host", &page.host()),
            ("Content-Type", "application/json"),
            ("X-Beacon-Token", &"0".repeat(64)),
        ],
        b"{}",
    );
    assert_eq!(r.status, 403, "{}", r.body);
    let again = open(&home);
    assert_eq!((again.port, &again.token), (page.port, &page.token));
    assert!(!log().contains(&page.token), "the token is in the log");

    // Deleting the remembered file stops serving the page from the next start on.
    std::fs::remove_file(beacon::ui::remembered(&home)).unwrap();
    common::stop(&home);
    start_plainly(&home);
    assert_eq!(page_served(page.port, &page.token), None);
}

/// The port and token in `ui.json`.
fn remembered(home: &Path) -> (u16, String) {
    let v: Value =
        serde_json::from_slice(&std::fs::read(beacon::ui::remembered(home)).unwrap()).unwrap();
    (
        v["port"].as_u64().unwrap() as u16,
        v["token"].as_str().unwrap().to_string(),
    )
}

/// S1 (fourth audit): a moved page gets a new token, so whatever took the old port, and was
/// sent the old token by a bookmark or an open tab, holds a dead one. S7: new ports come from
/// `ui::PORTS`, below the dynamic port ranges.
#[test]
fn a_taken_port_is_replaced_and_the_new_one_remembered() {
    let (_dir, home) = folder("ui", "taken");
    let _guard = Guard(home.clone());
    let page = open(&home);
    assert!(beacon::ui::PORTS.contains(&page.port), "S7: {}", page.port);
    common::stop(&home);
    let squatter = std::net::TcpListener::bind(("127.0.0.1", page.port)).unwrap();
    start_plainly(&home);
    let moved = open(&home);
    assert_ne!(moved.port, page.port);
    assert!(
        beacon::ui::PORTS.contains(&moved.port),
        "S7: {}",
        moved.port
    );
    assert_ne!(moved.token, page.token, "S1: the token outlived its port");
    assert_eq!(remembered(&home), (moved.port, moved.token.clone()));
    assert_eq!(page_served(moved.port, &moved.token), Some(true));
    assert_eq!(page_served(moved.port, &page.token), Some(false));
    let r = send(
        moved.port,
        "POST",
        "/api/fs.list",
        &[
            ("Host", &moved.host()),
            ("Content-Type", "application/json"),
            ("X-Beacon-Token", &page.token),
        ],
        b"{}",
    );
    assert_eq!(r.status, 403, "S1: {}", r.body);
    let log = std::fs::read_to_string(home.join("daemon.log")).unwrap();
    assert!(
        log.contains(&format!("ui port {} is not free", page.port)),
        "{log}"
    );
    assert!(
        log.contains(&format!("ui listening on 0.0.0.0:{}", moved.port)),
        "{log}"
    );

    // The new port is the one remembered: the next start serves it although the old is free.
    drop(squatter);
    common::stop(&home);
    start_plainly(&home);
    assert_eq!(page_served(moved.port, &moved.token), Some(true));
    assert_eq!(page_served(moved.port, &page.token), Some(false));
}

/// S5 (fourth audit): on Windows `ui.json` has an access list of its own allowing the user and
/// the system only, inheriting nothing from its folder (which outside the user's profile can
/// allow every user). Read with `icacls /save`, which writes it as SDDL.
#[cfg(windows)]
#[test]
fn the_remembered_address_allows_the_user_and_the_system_only() {
    let (dir, home) = folder("ui", "acl");
    let _guard = Guard(home.clone());
    open(&home);
    let saved = dir.join("acl.txt");
    let out = Command::new("icacls")
        .arg(beacon::ui::remembered(&home))
        .arg("/save")
        .arg(&saved)
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let raw = std::fs::read(&saved).unwrap();
    let units: Vec<u16> = raw
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| u16::from_le_bytes(*c))
        .collect();
    let text = String::from_utf16_lossy(&units);
    let sddl = text.lines().nth(1).unwrap_or_default().trim();
    let who = Command::new("whoami")
        .args(["/user", "/fo", "csv", "/nh"])
        .output()
        .unwrap();
    let who = String::from_utf8_lossy(&who.stdout);
    let sid = who.trim().rsplit(',').next().unwrap().trim_matches('"');
    assert!(sid.starts_with("S-1-"), "{who}");
    let (flags, aces) = sddl.split_once('(').expect(&text);
    assert!(flags.starts_with("D:P"), "not protected: {sddl}");
    let mut aces: Vec<&str> = aces.trim_end_matches(')').split(")(").collect();
    aces.sort();
    let user = format!("A;;FA;;;{sid}");
    let mut want = vec!["A;;FA;;;SY", user.as_str()];
    want.sort();
    assert_eq!(aces, want, "{sddl}");
}

/// S8 (fourth audit): a `ui.json` that does not parse, or holds port 0 or a token that is not
/// 64 hex characters, counts as absent: the page gets a new port and token, written over it.
#[test]
fn a_malformed_remembered_address_is_treated_as_absent() {
    let (_dir, home) = folder("ui", "malformed");
    let _guard = Guard(home.clone());
    let hex = "ab".repeat(32);
    for text in [
        "not json".to_string(),
        json!({"port": 0, "token": hex}).to_string(),
        json!({"port": 27000, "token": "xyz"}).to_string(),
        json!({"port": 27000, "token": "g".repeat(64)}).to_string(),
    ] {
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(beacon::ui::remembered(&home), &text).unwrap();
        start_plainly(&home);
        let page = open(&home);
        assert_ne!(page.token, hex, "{text}");
        assert_eq!(remembered(&home), (page.port, page.token.clone()), "{text}");
        assert_eq!(page_served(page.port, &page.token), Some(true), "{text}");
        common::stop(&home);
    }
}

/// Owned request headers.
type Headers<'a> = Vec<(&'a str, String)>;

fn refs<'a>(h: &'a [(&'a str, String)]) -> Vec<(&'a str, &'a str)> {
    h.iter().map(|(k, v)| (*k, v.as_str())).collect()
}

#[test]
fn api_calls_need_post_json_the_token_the_host_and_the_origin() {
    let (_dir, home) = folder("ui", "access");
    let _guard = Guard(home.clone());
    let page = open(&home);
    let host = page.host();
    let origin = format!("http://{host}");
    let call = |method: &str, headers: &[(&str, &str)], body: &[u8]| {
        send(page.port, method, "/api/repo.list", headers, body)
    };
    let good = [
        ("Host", host.as_str()),
        ("Content-Type", "application/json"),
        ("X-Beacon-Token", page.token.as_str()),
    ];
    let r = call("POST", &good, b"{}");
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(r.json()["ok"], json!(true));
    assert_eq!(
        r.header("content-security-policy"),
        Some("default-src 'self'; frame-ancestors 'none'")
    );

    let with = |replace: (&'static str, &str)| -> Vec<(&str, String)> {
        good.iter()
            .filter(|(k, _)| *k != replace.0)
            .map(|(k, v)| (*k, v.to_string()))
            .chain(std::iter::once((replace.0, replace.1.to_string())))
            .collect()
    };
    let wrong_token = "0".repeat(64);
    let cases: Vec<(&str, Headers, u16)> = vec![
        ("wrong token", with(("X-Beacon-Token", &wrong_token)), 403),
        ("short token", with(("X-Beacon-Token", "abc")), 403),
        ("wrong host", with(("Host", "evil.example:80")), 403),
        (
            "rebound host",
            with(("Host", &format!("attacker.test:{}", page.port))),
            403,
        ),
        (
            "foreign origin",
            {
                let mut h = with(("Host", &host));
                h.push(("Origin", "http://evil.example".to_string()));
                h
            },
            403,
        ),
        (
            "null origin",
            {
                let mut h = with(("Host", &host));
                h.push(("Origin", "null".to_string()));
                h
            },
            403,
        ),
        ("not json", with(("Content-Type", "text/plain")), 415),
    ];
    for (what, headers, status) in &cases {
        let r = call("POST", &refs(headers), b"{}");
        assert_eq!(r.status, *status, "{what}: {}", r.body);
        assert_eq!(r.json()["ok"], json!(false), "{what}");
        assert_eq!(r.header("cache-control"), Some("no-store"), "{what}");
    }
    let no_token: Vec<(&str, &str)> = good
        .iter()
        .copied()
        .filter(|(k, _)| *k != "X-Beacon-Token")
        .collect();
    assert_eq!(call("POST", &no_token, b"{}").status, 403);
    assert_eq!(call("GET", &good, b"").status, 405);
    // The page's own origin, and `localhost`, are accepted.
    let mut own: Vec<(&str, &str)> = good.to_vec();
    own.push(("Origin", &origin));
    assert_eq!(call("POST", &own, b"{}").status, 200);
    let local = format!("localhost:{}", page.port);
    let local_headers = with(("Host", &local));
    assert_eq!(call("POST", &refs(&local_headers), b"{}").status, 200);

    // A body over 64 KB is refused, one at the limit is read.
    let big = vec![b' '; beacon::ui::BODY_LIMIT + 1];
    let r = call("POST", &good, &big);
    assert_eq!(r.status, 413, "{}", r.body);
    let mut at_limit = b"{}".to_vec();
    at_limit.resize(beacon::ui::BODY_LIMIT, b' ');
    assert_eq!(call("POST", &good, &at_limit).status, 200);
    // A body that is not a JSON object is an API error, not a crash.
    let r = call("POST", &good, b"[1]");
    assert_eq!(r.json()["ok"], json!(false));
}

#[test]
fn a_full_flow_through_the_api_and_folder_names_only_from_fs_list() {
    let (dir, home) = folder("ui", "flow");
    let _guard = Guard(home.clone());
    let shop = repo(&dir, "shop");
    std::fs::write(dir.join("notes.txt"), "a file, not a folder").unwrap();
    let page = open(&home);

    let d = page.api("daemon", json!({}));
    assert_eq!(d["version"], env!("CARGO_PKG_VERSION"));
    assert!(d["pid"].as_u64().is_some());

    let fs = page.api("fs.list", json!({"path": dir.to_string_lossy()}));
    let names: Vec<&str> = fs["folders"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, vec!["home", "shop"], "{fs}");
    assert_eq!(fs["folders"][1]["git"], json!(true));
    assert_eq!(fs["folders"][0]["git"], json!(false));
    assert!(!fs.to_string().contains("notes.txt"));
    let fs = page.api("fs.list", json!({"path": shop.to_string_lossy()}));
    let names: Vec<&str> = fs["folders"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, vec!["src", "vendor"], "{fs}");
    assert_eq!(fs["git"], json!(true));
    let roots = page.api("fs.list", json!({}));
    assert!(!roots["folders"].as_array().unwrap().is_empty());

    let dry = page.api(
        "repo.add",
        json!({"path": shop.to_string_lossy(), "dry_run": true}),
    );
    assert_eq!(dry["profile"]["exists"], json!(false));
    assert!(
        dry["profile"]["text"]
            .as_str()
            .unwrap()
            .contains("[exclude]")
    );
    assert!(!home.join("profiles").exists());
    let added = page.api("repo.add", json!({"path": shop.to_string_lossy()}));
    let common = added["repo"].as_str().unwrap().to_string();
    assert!(
        added["index"].as_str().unwrap().contains("indexed 2 blobs"),
        "{added}"
    );

    let list = page.api("repo.list", json!({}));
    let r = &list["repos"][0];
    assert_eq!(r["name"], "shop");
    assert_eq!(r["state"], "active");
    assert_eq!(r["files"], json!(2));

    let paused = page.api("repo.pause", json!({"repo": common}));
    assert_eq!(paused["state"], "paused");
    assert_eq!(
        page.api("repo.list", json!({}))["repos"][0]["state"],
        "paused"
    );
    page.api("repo.resume", json!({"repo": common}));

    let ex = page.api(
        "repo.exclude",
        json!({"repo": common, "search": ["vendor/**"]}),
    );
    assert!(
        ex["search"]
            .as_array()
            .unwrap()
            .contains(&json!("vendor/**")),
        "{ex}"
    );
    assert!(ex["text"].as_str().unwrap().contains("vendor/**"));
    let folders = page.api("repo.folders", json!({"repo": common}));
    assert_eq!(
        folders["folders"][1]["state"], "search-excluded",
        "{folders}"
    );
    let wt = page.api("repo.worktrees", json!({"repo": common}));
    assert_eq!(wt["worktrees"].as_array().unwrap().len(), 1);
    page.api("repo.sync", json!({"root": shop.to_string_lossy()}));

    // An API error comes back as `ok: false` with the message.
    let r = send(
        page.port,
        "POST",
        "/api/repo.exclude",
        &[
            ("Host", &page.host()),
            ("Content-Type", "application/json"),
            ("X-Beacon-Token", &page.token),
        ],
        json!({"repo": common, "remove": ["nothing/**"]})
            .to_string()
            .as_bytes(),
    );
    assert_eq!(r.status, 200);
    assert!(
        r.json()["error"]
            .as_str()
            .unwrap()
            .contains("neither exclude list")
    );

    let removed = page.api("repo.remove", json!({"repo": common, "profile": true}));
    assert_eq!(removed["profile"]["deleted"], json!(true));
    assert!(
        page.api("repo.list", json!({}))["repos"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        page.api("repo.unlisted", json!({"policy": "ignore"}))["policy"],
        "ignore"
    );
}

#[test]
fn the_stats_methods_answer_through_the_api_and_other_daemon_methods_do_not() {
    let (_dir, home) = folder("ui", "stats");
    let _guard = Guard(home.clone());
    let page = open(&home);
    let overview = page.api("stats.overview", json!({}));
    assert_eq!(overview["totals"]["repos"], json!(0), "{overview}");
    assert_eq!(overview["attention"], json!([]));
    let activity = page.api("stats.activity", json!({"days": 30}));
    assert_eq!(activity["days"], json!(30));
    assert_eq!(activity["per_day"].as_array().unwrap().len(), 30);
    assert_eq!(activity["hooks"]["recorded"], json!(false));
    assert!(page.api("stats.baseline", json!({}))["message"].is_string());
    assert_eq!(page.api("stats.bench", json!({})), json!({"suites": []}));
    assert_eq!(page.api("stats.misses", json!({}))["reports"], json!([]));

    // Without the token a stats method is refused like the others.
    let r = send(
        page.port,
        "POST",
        "/api/stats.overview",
        &[("Host", &page.host()), ("Content-Type", "application/json")],
        b"{}",
    );
    assert_eq!(r.status, 403, "{}", r.body);
    // The tool methods stay closed to the page.
    for method in ["locate", "read", "status", "ledger", "stats.nothing"] {
        let r = send(
            page.port,
            "POST",
            &format!("/api/{method}"),
            &[
                ("Host", &page.host()),
                ("Content-Type", "application/json"),
                ("X-Beacon-Token", &page.token),
            ],
            b"{}",
        );
        assert_eq!(r.status, 404, "{method}: {}", r.body);
    }
}

#[test]
fn the_graph_methods_answer_through_the_api_with_the_token() {
    let (dir, home) = folder("ui", "graph");
    let _guard = Guard(home.clone());
    let shop = repo(&dir, "shop");
    let page = open(&home);
    let path = shop.to_string_lossy().to_string();
    // A repo by a path inside it (or its name), or a worktree by its root.
    let modules = page.api("graph.modules", json!({ "repo": path }));
    let root = modules["worktree"].as_str().unwrap().to_string();
    assert_eq!(modules["unassigned"], json!(2), "{modules}");
    let found = page.api("graph.find", json!({"worktree": root, "query": "carttot"}));
    assert_eq!(found["symbols"][0]["name"], json!("cartTotal"), "{found}");
    let file = page.api(
        "graph.file",
        json!({"worktree": root, "path": "src/cart.ts"}),
    );
    assert_eq!(file["symbols"][0]["name"], json!("cartTotal"), "{file}");
    let symbol = page.api("graph.symbol", json!({"repo": path, "target": "cartTotal"}));
    assert_eq!(symbol["symbol"]["path"], json!("src/cart.ts"), "{symbol}");
    let map = page.api("graph.map", json!({ "repo": path }));
    assert_eq!(map["unassigned"], modules["unassigned"], "{map}");
    assert!(
        map["files"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["path"] == json!("src/cart.ts")),
        "{map}"
    );
    let changed = page.api("graph.changed", json!({ "worktree": root }));
    assert_eq!(changed["files"], json!([]), "{changed}");

    // Without the token a graph method is refused like the others.
    let r = send(
        page.port,
        "POST",
        "/api/graph.modules",
        &[("Host", &page.host()), ("Content-Type", "application/json")],
        format!("{{\"repo\": {}}}", json!(path)).as_bytes(),
    );
    assert_eq!(r.status, 403, "{}", r.body);
}

#[test]
fn the_graph_tab_its_script_and_each_graph_method_with_the_pages_parameters() {
    let (dir, repo) = common::repo("ui", "graph-tab");
    let home = dir.join("home");
    let _guard = Guard(home.clone());
    // Two modules by the manifest adapter: `shop` needs `core` and imports it through its barrel.
    for (path, text) in [
        (
            "src/core/manifest.ts",
            "export default { kind: 'domain' };
",
        ),
        (
            "src/core/price.ts",
            "export function price(n: number): number {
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
            "src/shop/manifest.ts",
            "export default { kind: 'feature', requires: ['core'] };
",
        ),
        (
            "src/shop/cart.ts",
            "import { price } from '../core';

export function total(): number {
  return price(2);
}
",
        ),
    ] {
        common::write(&repo, path, text);
    }
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "one"]);
    common::write(
        &home,
        "profiles/repo.toml",
        "[modules]
adapter = \"manifest\"
roots = [\"src/*\"]
",
    );
    let page = open(&home);

    // The page has the tab and loads the graph's script, served like the other assets.
    let html = page.get(&format!("/?t={}", page.token)).body;
    assert!(html.contains("data-tab=\"graph\""), "{html}");
    assert!(
        html.contains("<script src=\"/graph.js\"></script>"),
        "{html}"
    );
    let js = page.get("/graph.js");
    assert_eq!(js.status, 200);
    assert_eq!(
        js.header("content-type"),
        Some("text/javascript; charset=utf-8")
    );
    assert_eq!(
        js.header("content-security-policy"),
        Some("default-src 'self'; frame-ancestors 'none'")
    );
    assert_eq!(js.header("cache-control"), Some("no-store"));
    assert!(js.body.contains("window.beaconGraph"), "{}", js.body);
    // The 3D renderer is served the same way and loaded before graph.js, which uses it.
    let three = html.find("<script src=\"/graph3d.js\"></script>");
    let flat = html.find("<script src=\"/graph.js\"></script>");
    assert!(
        matches!((three, flat), (Some(a), Some(b)) if a < b),
        "{html}"
    );
    let js3 = page.get("/graph3d.js");
    assert_eq!(js3.status, 200);
    assert_eq!(
        js3.header("content-type"),
        Some("text/javascript; charset=utf-8")
    );
    assert_eq!(
        js3.header("content-security-policy"),
        Some("default-src 'self'; frame-ancestors 'none'")
    );
    assert_eq!(js3.header("cache-control"), Some("no-store"));
    assert!(js3.body.contains("window.beaconGraph3d"), "{}", js3.body);

    // The page tracks the repo, then names it by `repo.list`'s `repo` in every graph call.
    page.api("repo.add", json!({"path": repo.to_string_lossy()}));
    let list = page.api("repo.list", json!({}));
    let common = list["repos"][0]["repo"].as_str().unwrap().to_string();
    let modules = page.api("graph.modules", json!({ "repo": common }));
    assert_eq!(
        modules["edges"],
        json!([{"from": "shop", "to": "core", "imports": 1, "uses": 1, "declared": true}]),
        "{modules}"
    );
    let module = page.api("graph.module", json!({"repo": common, "module": "core"}));
    assert_eq!(
        module["outside"],
        json!([{"module": "shop", "in": 1, "out": 0}])
    );
    let file = page.api(
        "graph.file",
        json!({"repo": common, "path": "src/core/price.ts"}),
    );
    assert_eq!(file["symbols"][0]["used_by"], json!(1), "{file}");
    let symbol = page.api(
        "graph.symbol",
        json!({"repo": common, "target": "src/core/price.ts:1-3"}),
    );
    assert_eq!(symbol["used_by"][0]["name"], json!("total"), "{symbol}");
    assert!(
        symbol["symbol"]["pointer"]
            .as_str()
            .unwrap()
            .starts_with("src/core/price.ts:1-3  function price"),
        "{symbol}"
    );
    let found = page.api(
        "graph.find",
        json!({"repo": common, "query": "pri", "limit": 10}),
    );
    assert_eq!(found["symbols"][0]["name"], json!("price"), "{found}");
}

#[test]
fn folder_buttons_exclude_exactly_a_folder_with_glob_characters_in_its_name() {
    let (dir, home) = folder("ui", "glob-names");
    let _guard = Guard(home.clone());
    let shop = repo(&dir, "shop");
    let mut names = vec!["[id]", "i", "d", "{a,b}", "a"];
    if cfg!(unix) {
        names.extend(["a*b", "axb", "q?", "qq"]);
    }
    for n in &names {
        let f = shop.join("app").join(n).join("page.ts");
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(f, format!("export const p = {:?};\n", n)).unwrap();
    }
    git(&shop, &["add", "."]);
    git(&shop, &["commit", "-q", "-m", "two"]);
    let page = open(&home);
    let common = page.api("repo.add", json!({"path": shop.to_string_lossy()}))["repo"]
        .as_str()
        .unwrap()
        .to_string();
    let folders = || {
        let f = page.api("repo.folders", json!({"repo": common, "path": "app"}));
        f["folders"].as_array().unwrap().clone()
    };
    let states = || -> Vec<(String, String)> {
        folders()
            .iter()
            .map(|f| {
                (
                    f["name"].as_str().unwrap().to_string(),
                    f["state"].as_str().unwrap().to_string(),
                )
            })
            .collect()
    };
    for n in names.iter().filter(|n| n.contains(['[', '{', '*', '?'])) {
        // The pattern the page's button sends, as the server gives it.
        let pattern = folders()
            .iter()
            .find(|f| f["name"] == **n)
            .unwrap_or_else(|| panic!("{n}"))["pattern"]
            .as_str()
            .unwrap_or_else(|| panic!("no pattern for {n}"))
            .to_string();
        page.api("repo.exclude", json!({"repo": common, "search": [pattern]}));
        for (name, state) in states() {
            let want = if name == *n {
                "search-excluded"
            } else {
                "indexed"
            };
            assert_eq!(state, want, "after excluding {n} ({pattern}): {name}");
        }
        let ex = page.api("repo.exclude", json!({"repo": common, "remove": [pattern]}));
        assert_eq!(ex["search"], json!(["**/*.min.*"]), "{ex}");
        assert!(
            states().iter().all(|(_, s)| s == "indexed"),
            "{:?}",
            states()
        );
    }
}

/// Second look F6: when `ui.json` cannot be rewritten after the page moved, it is deleted, so
/// the next start does not serve the old port and token again once the old port is free.
#[test]
fn f6_a_failed_write_after_a_move_keeps_no_old_address() {
    let (_dir, home) = folder("ui", "f6");
    let _guard = Guard(home.clone());
    let page = open(&home);
    let file = beacon::ui::remembered(&home);
    let kept = home.join("ui.json.kept");
    common::stop(&home);
    // A daemon started without the page, so its pid names the temporary file it will write.
    std::fs::rename(&file, &kept).unwrap();
    start_plainly(&home);
    let pid = beacon::client::Client::connect_existing(&home)
        .unwrap()
        .unwrap()
        .call("ping", Value::Null)
        .unwrap()["pid"]
        .as_u64()
        .unwrap();
    std::fs::rename(&kept, &file).unwrap();
    std::fs::create_dir(home.join(format!("ui.json.{pid}.tmp"))).unwrap();
    let squatter = std::net::TcpListener::bind(("127.0.0.1", page.port)).unwrap();
    let moved = open(&home);
    assert_ne!(moved.port, page.port);
    assert!(!file.exists(), "F6: the old address is still remembered");
    let log = std::fs::read_to_string(home.join("daemon.log")).unwrap();
    assert!(
        log.contains("error: cannot remember the ui address: ")
            && log.contains("; deleted the old one; `beacon ui` writes it again"),
        "{log}"
    );
    drop(squatter);
    common::stop(&home);
    start_plainly(&home);
    assert_eq!(page_served(page.port, &page.token), None);
}

/// The machine's LAN address, or `None` with the reason printed: the LAN parts of a test are
/// then skipped (a machine with no route out has no LAN address to send from).
fn lan_or_skip(what: &str) -> Option<IpAddr> {
    let ip = beacon::ui::lan_address().map(IpAddr::V4);
    if ip.is_none() {
        println!("skipped {what}: this machine has no LAN address (no route out)");
    }
    ip
}

/// Parameters that make each read-only method answer for the repo `common`.
fn read_only_params(method: &str, common: &str) -> Value {
    match method {
        "daemon" | "repo.list" | "stats.overview" | "stats.baseline" | "stats.bench"
        | "stats.misses" => json!({}),
        "repo.worktrees" | "repo.folders" | "graph.modules" | "graph.map" | "graph.changed" => {
            json!({ "repo": common })
        }
        "stats.activity" => json!({"days": 7, "repo": common}),
        "graph.module" => json!({"repo": common, "module": "src"}),
        "graph.file" => json!({"repo": common, "path": "src/cart.ts"}),
        "graph.symbol" => json!({"repo": common, "target": "cartTotal"}),
        "graph.find" => json!({"repo": common, "query": "cart"}),
        _ => panic!("give {method} its parameters in read_only_params"),
    }
}

/// Decision 0043: a request from another computer (here: from this machine's own LAN address,
/// which the daemon sees as a peer on the LAN) gets the page and the read-only methods with the
/// token, 403 on `fs.list` and every method that changes something, 403 without the token and
/// with a `Host` that is not this machine's; this machine keeps every method.
#[test]
fn a_peer_on_the_lan_gets_the_page_read_only() {
    let (dir, home) = folder("ui", "lan");
    let _guard = Guard(home.clone());
    let shop = repo(&dir, "shop");
    let page = open(&home);
    let common = page.api("repo.add", json!({"path": shop.to_string_lossy()}))["repo"]
        .as_str()
        .unwrap()
        .to_string();
    // This machine: full rights, told so, and given the LAN address to share.
    let d = page.api("daemon", json!({}));
    assert_eq!(d["read_only"], json!(false), "{d}");
    let Some(ip) = lan_or_skip("the LAN requests") else {
        return;
    };
    assert_eq!(
        d["lan"],
        json!(format!("http://{ip}:{}/?t={}", page.port, page.token)),
        "{d}"
    );
    let host = format!("{ip}:{}", page.port);
    let headers = |host: &str, token: &str| -> Vec<(String, String)> {
        vec![
            ("Host".into(), host.into()),
            ("Content-Type".into(), "application/json".into()),
            ("X-Beacon-Token".into(), token.into()),
        ]
    };
    let call = |method: &str, headers: &[(String, String)], params: &Value| {
        let h: Vec<(&str, &str)> = headers
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        send_to(
            ip,
            page.port,
            "POST",
            &format!("/api/{method}"),
            &h,
            params.to_string().as_bytes(),
        )
    };
    let good = headers(&host, &page.token);

    // The page and its files, with the token.
    let get = |path: &str, host: &str| send_to(ip, page.port, "GET", path, &[("Host", host)], b"");
    let r = get(&format!("/?t={}", page.token), &host);
    assert_eq!(r.status, 200, "{}", r.body);
    assert!(r.body.contains("<main id=\"app\""));
    assert_eq!(r.header("cache-control"), Some("no-store"));
    assert_eq!(get("/app.js", &host).status, 200);
    assert_eq!(get("/", &host).status, 403);

    // Every read-only method answers; `daemon` says read-only and gives no address.
    for method in beacon::ui::READ_ONLY_METHODS {
        let r = call(method, &good, &read_only_params(method, &common));
        assert_eq!(r.status, 200, "{method}: {}", r.body);
        if *method != "graph.module" {
            assert_eq!(r.json()["ok"], json!(true), "{method}: {}", r.body);
        }
    }
    let d = call("daemon", &good, &json!({})).json()["result"].clone();
    assert_eq!(d["read_only"], json!(true), "{d}");
    assert!(d.get("lan").is_none(), "{d}");
    let list = call("repo.list", &good, &json!({})).json()["result"].clone();
    assert_eq!(list["repos"][0]["state"], json!("active"), "{list}");

    // Every other method: 403, and nothing changed.
    let root = shop.to_string_lossy().to_string();
    for method in beacon::ui::LOCAL_ONLY_METHODS {
        let params = json!({"repo": common, "path": root, "root": root, "policy": "ignore"});
        let r = call(method, &good, &params);
        assert_eq!(r.status, 403, "{method}: {}", r.body);
        assert_eq!(r.json()["ok"], json!(false), "{method}");
    }
    let after = page.api("repo.list", json!({}));
    assert_eq!(after["repos"][0]["state"], json!("active"), "{after}");
    assert_eq!(after["unlisted"], json!("track"), "{after}");

    // A read-only method by a path or a worktree root: refused, not a probe of the disk.
    for params in [
        json!({ "repo": root }),
        json!({"repo": dir.join("nothing").to_string_lossy()}),
        json!({ "worktree": root }),
    ] {
        let r = call("graph.modules", &good, &params);
        assert_eq!(r.status, 403, "{params}: {}", r.body);
    }

    // Without the token, with a wrong one, or with a Host that is not this machine's on the LAN.
    let wrong = "0".repeat(64);
    let cases = [
        ("no token", headers(&host, "")),
        ("wrong token", headers(&host, &wrong)),
        ("loopback host", headers(&page.host(), &page.token)),
        (
            "localhost",
            headers(&format!("localhost:{}", page.port), &page.token),
        ),
        (
            "rebound host",
            headers(&format!("attacker.test:{}", page.port), &page.token),
        ),
        ("wrong port", headers(&format!("{ip}:1"), &page.token)),
    ];
    for (what, h) in &cases {
        let r = call("repo.list", h, &json!({}));
        assert_eq!(r.status, 403, "{what}: {}", r.body);
    }
    assert_eq!(
        get(&format!("/?t={}", page.token), "evil.example").status,
        403
    );
    // The machine's name is this machine's too.
    if let Some(name) = beacon::desktop::host_name() {
        let r = call(
            "repo.list",
            &headers(&format!("{name}:{}", page.port), &page.token),
            &json!({}),
        );
        assert_eq!(r.status, 200, "{name}: {}", r.body);
    }
    // A foreign Origin is refused from the LAN as from this machine.
    let mut h = good.clone();
    h.push(("Origin".into(), "http://evil.example".into()));
    assert_eq!(call("repo.list", &h, &json!({})).status, 403);
    let mut h = good.clone();
    h.push(("Origin".into(), format!("http://{host}")));
    assert_eq!(call("repo.list", &h, &json!({})).status, 200);

    // This machine keeps every method.
    let paused = page.api("repo.pause", json!({ "repo": common }));
    assert_eq!(paused["state"], json!("paused"));
}

/// Deny by default: every method `/api/` answers is either read-only (open to the LAN) or
/// local-only, never both and never neither, so a method added later must be placed by hand.
#[test]
fn every_api_method_is_read_only_or_local_only() {
    let all = beacon::ui::api_methods();
    for m in &all {
        let ro = beacon::ui::READ_ONLY_METHODS.contains(m);
        let local = beacon::ui::LOCAL_ONLY_METHODS.contains(m);
        assert!(ro != local, "{m}: read-only {ro}, local-only {local}");
    }
    for m in beacon::ui::READ_ONLY_METHODS
        .iter()
        .chain(beacon::ui::LOCAL_ONLY_METHODS)
    {
        assert!(all.contains(m), "{m} is not an API method");
    }
}

/// Decision 0043's limits: headers over `HEAD_LIMIT` get 431; a request not sent in time is
/// closed; a LAN peer gets at most `PEER_CONNECTIONS` connections at once, while this machine's
/// are not counted.
#[test]
fn the_listener_limits_headers_time_and_connections() {
    let (_dir, home) = folder("ui", "limits");
    let _guard = Guard(home.clone());
    let page = open(&home);
    let big = "x".repeat(beacon::ui::HEAD_LIMIT);
    let r = send(
        page.port,
        "GET",
        "/app.js",
        &[("Host", &page.host()), ("X-Big", &big)],
        b"",
    );
    assert_eq!(r.status, 431, "{}", r.body);

    // Half a request, then nothing: closed once its time is up.
    let mut slow = TcpStream::connect(("127.0.0.1", page.port)).unwrap();
    slow.write_all(b"GET / HTTP/1.1\r\nHost: ").unwrap();
    slow.set_read_timeout(Some(beacon::ui::REQUEST_TIME * 3))
        .unwrap();
    let t = std::time::Instant::now();
    let mut buf = Vec::new();
    let _ = slow.read_to_end(&mut buf);
    let took = t.elapsed();
    assert!(
        took >= beacon::ui::REQUEST_TIME - std::time::Duration::from_secs(1)
            && took < beacon::ui::REQUEST_TIME * 2,
        "closed after {took:?}"
    );
    assert!(buf.is_empty(), "{}", String::from_utf8_lossy(&buf));

    let Some(ip) = lan_or_skip("the connection limit") else {
        return;
    };
    let idle: Vec<TcpStream> = (0..beacon::ui::PEER_CONNECTIONS)
        .map(|_| TcpStream::connect((ip, page.port)).unwrap())
        .collect();
    // One more from the same peer is closed at once, unanswered.
    let started = std::time::Instant::now();
    let refused = loop {
        let mut extra = TcpStream::connect((ip, page.port)).unwrap();
        extra
            .set_read_timeout(Some(std::time::Duration::from_secs(2)))
            .unwrap();
        let _ = extra.write_all(b"GET /app.js HTTP/1.1\r\n\r\n");
        let mut buf = [0u8; 16];
        match extra.read(&mut buf) {
            Ok(0) => break true,
            Err(e)
                if e.kind() != std::io::ErrorKind::WouldBlock
                    && e.kind() != std::io::ErrorKind::TimedOut =>
            {
                break true;
            }
            _ if started.elapsed() > std::time::Duration::from_secs(5) => break false,
            _ => {}
        }
    };
    assert!(refused, "a connection over the limit was kept open");
    // This machine is not counted.
    assert_eq!(page.get("/app.js").status, 200);
    drop(idle);
    let host = format!("{ip}:{}", page.port);
    let back = (0..50).any(|_| {
        std::thread::sleep(std::time::Duration::from_millis(100));
        let mut s = TcpStream::connect((ip, page.port)).unwrap();
        let req = format!("GET /app.js HTTP/1.1\r\nHost: {host}\r\n\r\n");
        let mut buf = Vec::new();
        s.write_all(req.as_bytes()).is_ok()
            && s.read_to_end(&mut buf).is_ok()
            && buf.starts_with(b"HTTP/1.1 200")
    });
    assert!(back, "the LAN peer's connections were not given back");
}
/// Decision 0043: `beacon doctor` says whether the page answers on the LAN address, and never
/// counts it as a problem, since other computers cannot be tried from here.
#[test]
fn doctor_says_whether_the_page_answers_on_the_lan() {
    let (dir, home) = folder("ui", "doctor");
    let _guard = Guard(home.clone());
    let doctor = || {
        let out = Command::new(exe())
            .args(["doctor", "--claude-dir"])
            .arg(dir.join("claude"))
            .current_dir(&dir)
            .env("BEACON_HOME", &home)
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    std::fs::create_dir_all(&home).unwrap();
    let said = doctor();
    assert!(said.contains("note: the page is not served"), "{said}");
    let page = open(&home);
    let said = doctor();
    match lan_or_skip("the LAN line") {
        Some(ip) => {
            let line = format!("note: the page answers on http://{ip}:{}/", page.port);
            assert!(said.contains(&line), "{said}");
        }
        None => assert!(said.contains("no LAN address"), "{said}"),
    }
    assert!(
        !said.contains(&page.token),
        "the token is in doctor's output"
    );
    assert!(!said.contains("PROBLEM  the page"), "{said}");
}

/// Decision 0043: the page's listener on `0.0.0.0` shares its port with nothing, so no program
/// started later can take this machine's or the LAN's traffic (and the token bookmarks send) by
/// binding the same port on a more specific address (Windows allows that without
/// `SO_EXCLUSIVEADDRUSE`).
#[test]
fn no_other_program_can_take_the_pages_port() {
    let (_dir, home) = folder("ui", "exclusive");
    let _guard = Guard(home.clone());
    let page = open(&home);
    let mut addrs = vec![IpAddr::from([127, 0, 0, 1]), IpAddr::from([0, 0, 0, 0])];
    addrs.extend(lan_or_skip("the LAN address"));
    for ip in addrs {
        assert!(
            std::net::TcpListener::bind((ip, page.port)).is_err(),
            "another listener took {ip}:{}",
            page.port
        );
    }
    assert_eq!(page.get("/app.js").status, 200);
}

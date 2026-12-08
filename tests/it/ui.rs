//! `beacon ui`: the page and `/api/` over raw HTTP/1.1 on a `TcpStream`, the access rules, and
//! one full flow. Each test uses its own Beacon home and stops its daemon in a guard.

use crate::common;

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
    // The fonts (decision 0054): woff2, the one answer the browser may keep.
    for (name, file) in fonts() {
        let r = page.get(&format!("/fonts/{name}"));
        assert_eq!(r.status, 200, "{name}");
        assert_eq!(r.header("content-type"), Some("font/woff2"), "{name}");
        assert_eq!(r.header("cache-control"), Some("max-age=604800"), "{name}");
        assert_eq!(
            r.header("content-length"),
            Some(std::fs::metadata(&file).unwrap().len().to_string().as_str()),
            "{name}"
        );
        assert!(r.body.starts_with("wOF2"), "{name}");
    }
    assert_eq!(page.get("/fonts/LICENSE-ibm-plex-sans.txt").status, 404);
    assert_eq!(page.get("/fonts/").status, 404);
    let r = page.get("/nothing");
    assert_eq!(r.status, 404);
    assert_eq!(r.header("x-content-type-options"), Some("nosniff"));
    assert_eq!(page.get("/api/nothing").status, 404);

    // The listener stays: a second `beacon ui` prints the same address.
    let again = open(&home);
    assert_eq!((again.port, again.token), (page.port, page.token));
}

/// The page's font files in `assets/ui/fonts/`: name and path.
fn fonts() -> Vec<(String, PathBuf)> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/ui/fonts");
    let mut v: Vec<(String, PathBuf)> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|x| x == "woff2"))
        .map(|p| (p.file_name().unwrap().to_string_lossy().into_owned(), p))
        .collect();
    v.sort();
    assert_eq!(v.len(), 6, "{v:?}");
    v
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
    // N2 (sixth audit): on `[::]` (IPv6 and IPv4), or `0.0.0.0` where there is no IPv6.
    assert!(
        log.contains(&format!("ui listening on [::]:{}", moved.port))
            || log.contains(&format!("ui listening on 0.0.0.0:{}", moved.port)),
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
    let savings = page.api("stats.savings", json!({"days": 7}));
    assert_eq!(savings["per_day"].as_array().unwrap().len(), 7, "{savings}");
    assert_eq!(savings["totals"]["never_loaded"], json!(0));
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
        "stats.activity" | "stats.savings" => json!({"days": 7, "repo": common}),
        "graph.module" => json!({"repo": common, "module": "src"}),
        "graph.file" => json!({"repo": common, "path": "src/cart.ts"}),
        "graph.symbol" => json!({"repo": common, "target": "cartTotal"}),
        "graph.find" => json!({"repo": common, "query": "cart"}),
        "graph.board" => json!({"repo": common, "file": "src/cart.ts"}),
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
    for (name, _) in fonts() {
        let r = get(&format!("/fonts/{name}"), &host);
        assert_eq!(r.status, 200, "{name}");
        assert_eq!(r.header("content-type"), Some("font/woff2"), "{name}");
    }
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

    // Every other method: 403 from the method gate itself, and nothing changed. N3 (sixth
    // audit): the parameters pass the LAN's parameter check (a known repo by name, no `root` or
    // `worktree`), so only the gate stands between them and the method.
    let root = shop.to_string_lossy().to_string();
    for method in beacon::ui::LOCAL_ONLY_METHODS {
        let params = match *method {
            "fs.list" => json!({ "path": root }),
            "repo.add" => json!({ "path": root }),
            "repo.unlisted" => json!({"policy": "ignore"}),
            "repo.read_gate" => json!({"value": "off"}),
            "repo.exclude" => json!({"repo": common, "never": ["src/**"]}),
            _ => json!({ "repo": common }),
        };
        let r = call(method, &good, &params);
        assert_eq!(r.status, 403, "{method}: {}", r.body);
        let v = r.json();
        assert_eq!(v["ok"], json!(false), "{method}");
        let why = v["error"].as_str().unwrap_or_default();
        assert!(
            why.contains("read-only from another computer"),
            "{method}: {why}"
        );
    }
    let after = page.api("repo.list", json!({}));
    assert_eq!(after["repos"][0]["state"], json!("active"), "{after}");
    assert_eq!(after["unlisted"], json!("track"), "{after}");
    assert_eq!(after["read_gate"], json!("on"), "{after}");
    assert_eq!(list["read_gate"], json!("on"), "{list}");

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

/// Decision 0048, "The switch": the page sets the read gate's switch through `repo.read_gate`,
/// a method only this machine may call; `repo.list` gives the switch and each repo's own.
#[test]
fn the_page_sets_the_read_gate_from_this_machine_only() {
    assert!(beacon::ui::LOCAL_ONLY_METHODS.contains(&"repo.read_gate"));
    assert!(!beacon::ui::READ_ONLY_METHODS.contains(&"repo.read_gate"));
    let (dir, home) = folder("ui", "read-gate");
    let _guard = Guard(home.clone());
    let shop = repo(&dir, "shop");
    let page = open(&home);
    page.api("repo.add", json!({"path": shop.to_string_lossy()}));
    let g = page.api("repo.read_gate", json!({}));
    assert_eq!(g["read_gate"], json!("on"), "{g}");
    assert_eq!(g["overrides"], json!([]), "{g}");
    let g = page.api("repo.read_gate", json!({"value": "off"}));
    assert_eq!(g["read_gate"], json!("off"), "{g}");
    let list = page.api("repo.list", json!({}));
    assert_eq!(list["read_gate"], json!("off"), "{list}");
    assert_eq!(list["repos"][0]["read_gate"], Value::Null, "{list}");
    let text = std::fs::read_to_string(home.join("repos.toml")).unwrap();
    assert!(text.contains("read_gate = \"off\""), "{text}");
    // A bad value is an error and changes nothing.
    let r = send(
        page.port,
        "POST",
        "/api/repo.read_gate",
        &[
            ("Host", &page.host()),
            ("Content-Type", "application/json"),
            ("X-Beacon-Token", &page.token),
        ],
        json!({"value": "maybe"}).to_string().as_bytes(),
    );
    assert_eq!(r.json()["ok"], json!(false), "{}", r.body);
    assert_eq!(
        page.api("repo.read_gate", json!({}))["read_gate"],
        json!("off")
    );
    // From the LAN: refused, and nothing changed.
    let Some(ip) = lan_or_skip("the LAN request") else {
        return;
    };
    let r = lan_call(ip, &page, "repo.read_gate", &json!({"value": "on"}));
    assert_eq!(r.status, 403, "{}", r.body);
    assert_eq!(
        page.api("repo.read_gate", json!({}))["read_gate"],
        json!("off")
    );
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

/// Decision 0057: the page's `daemon` answer names a newer release from the stored check,
/// read from `<home>/update.json` (no network: a build under `target/` does not check), with
/// its address only when it is one of the project's pages; nothing for a release that is not
/// newer.
#[test]
fn the_daemon_answer_names_a_newer_release_from_the_stored_check() {
    let (_dir, home) = folder("ui", "update");
    let _guard = Guard(home.clone());
    std::fs::create_dir_all(&home).unwrap();
    let store = |latest: &str, url: &str| {
        let s = json!({"latest": latest, "url": url, "published": "2026-11-30T09:00:00Z", "checked": 1});
        std::fs::write(home.join("update.json"), s.to_string()).unwrap();
    };
    let release = "https://github.com/thxraph/beacon/releases/tag/v99.0.0";
    store("99.0.0", release);
    let page = open(&home);
    let update = |page: &Page| page.api("daemon", json!({}))["update"].clone();
    assert_eq!(
        update(&page),
        json!({"version": "99.0.0", "url": release, "published": "2026-11-30T09:00:00Z"})
    );
    store("99.0.0", "https://example.com/beacon/releases/tag/v99.0.0");
    assert_eq!(update(&page)["url"], Value::Null);
    store(env!("CARGO_PKG_VERSION"), release);
    assert_eq!(update(&page), Value::Null);
    std::fs::remove_file(home.join("update.json")).unwrap();
    assert_eq!(update(&page), Value::Null);
}

/// Decision 0043: the page's listener shares its port with nothing, so no program started later
/// can take this machine's or the LAN's traffic (and the token bookmarks send) by binding the
/// same port on a more specific address (Windows allows that without `SO_EXCLUSIVEADDRUSE`).
/// N2 (sixth audit): on IPv6 too, `[::]` (on Windows a v6-only socket, as the audit's squatter)
/// and `[::1]`, where `localhost` resolves first; and `localhost` reaches Beacon on every address
/// it resolves to, as this machine.
#[test]
fn no_other_program_can_take_the_pages_port() {
    let (_dir, home) = folder("ui", "exclusive");
    let _guard = Guard(home.clone());
    let page = open(&home);
    let mut addrs = vec![IpAddr::from([127, 0, 0, 1]), IpAddr::from([0, 0, 0, 0])];
    addrs.extend(lan_or_skip("the LAN address"));
    // Where this machine has no IPv6, nothing can listen there to begin with.
    let v6 = std::net::TcpListener::bind(("::1", 0)).is_ok();
    if v6 {
        addrs.extend([
            IpAddr::from([0u16, 0, 0, 0, 0, 0, 0, 0]),
            IpAddr::from([0u16, 0, 0, 0, 0, 0, 0, 1]),
        ]);
    } else {
        println!("skipped the IPv6 addresses: this machine has no IPv6");
    }
    for ip in addrs {
        assert!(
            std::net::TcpListener::bind((ip, page.port)).is_err(),
            "another listener took {ip}:{}",
            page.port
        );
    }
    assert_eq!(page.get("/app.js").status, 200);
    let host = format!("localhost:{}", page.port);
    let resolved: Vec<std::net::SocketAddr> =
        std::net::ToSocketAddrs::to_socket_addrs(&("localhost", page.port))
            .unwrap()
            .collect();
    assert!(!resolved.is_empty());
    for addr in resolved {
        let r = send_to(
            addr.ip(),
            page.port,
            "POST",
            "/api/daemon",
            &[
                ("Host", &host),
                ("Content-Type", "application/json"),
                ("X-Beacon-Token", &page.token),
            ],
            b"{}",
        );
        assert_eq!(r.status, 200, "{addr}: {}", r.body);
        assert_eq!(r.json()["result"]["read_only"], json!(false), "{addr}");
    }
}

/// N2 (sixth audit): a program already listening on the page's port on IPv6 only (here
/// `[::1]`) makes the daemon move the page to a new port with a new token, as one on IPv4 does.
#[test]
fn n2_a_port_taken_on_ipv6_moves_the_page() {
    let (_dir, home) = folder("ui", "taken6");
    let _guard = Guard(home.clone());
    let page = open(&home);
    common::stop(&home);
    let Ok(squatter) = std::net::TcpListener::bind(("::1", page.port)) else {
        println!("skipped: this machine has no IPv6");
        return;
    };
    start_plainly(&home);
    let moved = open(&home);
    assert_ne!(moved.port, page.port);
    assert_ne!(moved.token, page.token);
    let log = std::fs::read_to_string(home.join("daemon.log")).unwrap();
    assert!(
        log.contains(&format!("ui port {} is not free", page.port)),
        "{log}"
    );
    drop(squatter);
}

/// N1 (sixth audit): a LAN peer gets no source text. A constant's value, a default argument and
/// a doc comment carry a marker; every read-only method a LAN peer may call, asked about that
/// file and its symbols, answers without it, signatures as `kind name` and pointer lines as
/// `path:start-end  name  [hash7]`. This machine still gets the signatures. The board's
/// descriptions (decision 0080): a module's summary from its manifest, a symbol's doc, a file's
/// leading comment, a README and a note's text carry the marker too, and no level of
/// `graph.board` gives it to the LAN, which gets the notes' counts only.
#[test]
fn n1_a_lan_peer_gets_no_source_text() {
    const MARK: &str = "SECRET_MARKER_VALUE";
    let (dir, home) = folder("ui", "nosource");
    let _guard = Guard(home.clone());
    let repo = dir.join("vault");
    write(
        &repo,
        "src/secret.ts",
        &format!(
            "/** {MARK} doc */\nexport const key = \"{MARK}\";\n\
             export function keyed(a = \"{MARK}\") {{\n  return a;\n}}\n\
             export class Keys {{\n  keyOf(x = \"{MARK}\") {{\n    return x;\n  }}\n}}\n"
        ),
    );
    write(
        &repo,
        "src/use.ts",
        "import { key, keyed } from \"./secret\";\nexport const both = keyed(key);\n",
    );
    write(
        &repo,
        "src/lib.rs",
        &format!("/// {MARK}\npub const KEY: &str = \"{MARK}\";\n"),
    );
    write(
        &repo,
        "src/mods/vault/manifest.ts",
        &format!("/** {MARK} summary. */\nexport default {{ kind: 'domain' }};\n"),
    );
    write(
        &repo,
        "src/mods/vault/open.ts",
        &format!(
            "import {{ keyed }} from '../../secret';\n/** {MARK} opens. */\n\
             export function open() {{\n  return keyed();\n}}\n"
        ),
    );
    write(
        &repo,
        "src/plain/lead.ts",
        &format!("// {MARK} lead.\nexport const lead = 1;\n"),
    );
    write(
        &repo,
        "src/plain/README.md",
        &format!("# Plain\n\n{MARK} readme.\n"),
    );
    write(
        &home,
        "profiles/vault.toml",
        &format!(
            "[modules]\nadapter = \"manifest\"\nroots = [\"src/mods/*\"]\n\n\
             [tests]\ncommand = \"{MARK}=1 npx vitest run {{files}}\"\n"
        ),
    );
    // A test of `use.ts`, so `secret.ts`'s card has a test badge with a `run:` line holding the
    // profile's command.
    write(
        &repo,
        "src/use.test.ts",
        "import { both } from \"./use\";\ntest(\"t\", () => both);\n",
    );
    init(&repo);
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "one"]);
    let page = open(&home);
    let common = page.api("repo.add", json!({"path": repo.to_string_lossy()}))["repo"]
        .as_str()
        .unwrap()
        .to_string();
    // The calls a LAN peer may make about the file and its symbols.
    let mut calls: Vec<(&str, Value)> = vec![
        ("graph.find", json!({"repo": common, "query": "key"})),
        ("graph.find", json!({"repo": common, "query": "KEY"})),
        (
            "graph.file",
            json!({"repo": common, "path": "src/secret.ts"}),
        ),
        ("graph.file", json!({"repo": common, "path": "src/lib.rs"})),
        ("graph.symbol", json!({"repo": common, "target": "key"})),
        ("graph.symbol", json!({"repo": common, "target": "keyed"})),
        (
            "graph.symbol",
            json!({"repo": common, "target": "Keys.keyOf"}),
        ),
        ("graph.symbol", json!({"repo": common, "target": "KEY"})),
        ("graph.board", json!({"repo": common})),
        ("graph.board", json!({"repo": common, "module": "vault"})),
        ("graph.board", json!({"repo": common, "folder": ""})),
        (
            "graph.board",
            json!({"repo": common, "file": "src/secret.ts"}),
        ),
        (
            "graph.board",
            json!({"repo": common, "file": "src/mods/vault/open.ts"}),
        ),
        (
            "graph.board",
            json!({"repo": common, "folder": "src/plain"}),
        ),
    ];
    // A note pointing at a file in no module: its text is on the repo level's card.
    let noted = Command::new(exe())
        .args([
            "note",
            "decision",
            &format!("{MARK} note."),
            "--pointer",
            "src/secret.ts",
        ])
        .current_dir(&repo)
        .env("BEACON_HOME", &home)
        .env("BEACON_UPDATE_URL", "off")
        .output()
        .unwrap();
    assert!(noted.status.success(), "{noted:?}");
    for method in beacon::ui::READ_ONLY_METHODS {
        calls.push((method, read_only_params(method, &common)));
    }
    // The misses report's missed files are this machine's (decision 0081, audit 48): the LAN's
    // `stats.misses` has no `missed_files`.
    write(
        &home,
        "reports/misses-2026-12-01.json",
        &json!({"since": "2026-12-01T00:00:00Z", "now": "2026-12-08T00:00:00Z", "summary": [],
            "top_names": [], "top_files": [], "note_actions": [], "total": {},
            "repos": [{"name": "vault", "repo": common,
                "missed_files": [{"path": format!("src/{MARK}.ts"), "count": 3, "best_rank": 2}]}]})
        .to_string(),
    );
    let local = page.api("stats.misses", json!({}));
    assert!(
        local["report"]["repos"][0]["missed_files"]
            .to_string()
            .contains(MARK),
        "{local}"
    );
    calls.push(("graph.board", json!({"repo": common, "session": "s1"})));
    // This machine sees the value in the signatures: the marker is there to be found.
    let local = page.api("graph.find", json!({"repo": common, "query": "key"}));
    assert!(local.to_string().contains(MARK), "{local}");
    // And in the board's descriptions: a module's summary, a file's and a symbol's doc, a
    // leading comment and a README, a note's text.
    for (_, params) in calls.iter().filter(|(m, _)| *m == "graph.board").take(6) {
        let local = page.api("graph.board", params.clone());
        assert!(local.to_string().contains(MARK), "{params}: {local}");
    }

    let Some(ip) = lan_or_skip("the LAN requests") else {
        return;
    };
    let host = format!("{ip}:{}", page.port);
    let lan = |method: &str, params: &Value| {
        send_to(
            ip,
            page.port,
            "POST",
            &format!("/api/{method}"),
            &[
                ("Host", &host),
                ("Content-Type", "application/json"),
                ("X-Beacon-Token", &page.token),
            ],
            params.to_string().as_bytes(),
        )
    };
    for (method, params) in &calls {
        let r = lan(method, params);
        assert_eq!(r.status, 200, "{method} {params}: {}", r.body);
        assert!(!r.body.contains(MARK), "{method} {params}: {}", r.body);
    }
    // The test badge: the files on the LAN, not the command, which is the profile's text
    // (decision 0043, 2026-12-08). `graph.changed` gives no `run` (its answer is the changed
    // files); a command list in any answer is nulled by the same rule (unit test in src/ui.rs).
    let secret = |v: &Value| -> Value {
        v["inside"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["path"] == json!("src/secret.ts"))
            .unwrap_or_else(|| panic!("{v}"))["tests"]
            .clone()
    };
    let here = secret(&page.api("graph.board", json!({"repo": common, "folder": ""})));
    assert!(
        here["run"].as_str().is_some_and(|r| r.contains(MARK)),
        "{here}"
    );
    let there =
        secret(&lan("graph.board", &json!({"repo": common, "folder": ""})).json()["result"]);
    assert_eq!(there["run"], json!(null), "{there}");
    assert_eq!(there["files"], json!(["src/use.test.ts"]));
    // The LAN gets the notes' counts.
    let board = lan("graph.board", &json!({"repo": common})).json()["result"].clone();
    let loose = board["inside"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["label"] == json!("(no module)"))
        .unwrap_or_else(|| panic!("{board}"))
        .clone();
    assert_eq!(
        loose["notes"],
        json!({"decisions": 1, "dead_ends": 0, "doc": null})
    );
    let found = lan("graph.find", &calls[0].1).json()["result"].clone();
    let key = found["symbols"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["name"] == json!("key"))
        .unwrap_or_else(|| panic!("{found}"))
        .clone();
    assert_eq!(
        key["signature"],
        json!(format!("{} key", key["kind"].as_str().unwrap())),
        "{key}"
    );
    let file = lan("graph.file", &calls[2].1).json()["result"].clone();
    let hash7 = &file["hash"].as_str().unwrap()[..7];
    let symbols = file["symbols"].as_array().unwrap();
    assert!(symbols.len() >= 3, "{file}");
    for s in symbols {
        let name = s["name"].as_str().unwrap();
        let label = match s["parent"].as_str() {
            Some(p) => format!("{p}.{name}"),
            None => name.to_string(),
        };
        let want = format!(
            "src/secret.ts:{}-{}  {label}  [{hash7}]",
            s["start"], s["end"]
        );
        assert_eq!(s["pointer"], json!(want), "{s}");
    }
}

/// N5 (sixth audit): only private addresses count as the LAN; loopback is this machine, and any
/// other peer (a public address) is refused. The machine's own LAN address, when it has one, is
/// private.
#[test]
fn n5_only_private_addresses_count_as_the_lan() {
    let lan = [
        "10.1.2.3",
        "172.16.0.1",
        "172.31.255.255",
        "192.168.1.1",
        "100.64.0.1",
        "100.127.255.255",
        "169.254.1.1",
        "fc00::1",
        "fdae:12cc::1",
        "fe80::1",
        "febf::1",
        "::ffff:10.0.0.1",
        "::ffff:192.168.0.1",
    ];
    let not = [
        "8.8.8.8",
        "11.0.0.1",
        "172.15.255.255",
        "172.32.0.1",
        "192.169.0.1",
        "100.63.255.255",
        "100.128.0.1",
        "127.0.0.1",
        "0.0.0.0",
        "::1",
        "::",
        "2001:db8::1",
        "2606:4700::1",
        "fec0::1",
        "::ffff:8.8.8.8",
        "::ffff:127.0.0.1",
    ];
    for a in lan {
        assert!(beacon::ui::on_lan(a.parse().unwrap()), "{a} is on the LAN");
    }
    for a in not {
        assert!(!beacon::ui::on_lan(a.parse().unwrap()), "{a} is not");
    }
    if let Some(ip) = beacon::ui::lan_address() {
        assert!(beacon::ui::on_lan(IpAddr::V4(ip)), "{ip}");
    }
}

/// Sends `raw` as it is to the page and returns the answer's status, 0 when the connection was
/// closed unanswered.
fn raw_status(port: u16, raw: &[u8]) -> u16 {
    let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.set_read_timeout(Some(beacon::ui::REQUEST_TIME * 2))
        .unwrap();
    s.write_all(raw).unwrap();
    let mut buf = Vec::new();
    let _ = s.read_to_end(&mut buf);
    String::from_utf8_lossy(&buf)
        .split(' ')
        .nth(1)
        .and_then(|c| c.parse().ok())
        .unwrap_or(0)
}

/// N7 (sixth audit): strict request parsing. `Content-Length` is digits only and comes once;
/// the version is `HTTP/1.0` or `HTTP/1.1`; a header name is a token and a value holds no
/// control byte but tab; `Origin` and `X-Beacon-Token` come once.
#[test]
fn n7_requests_are_parsed_strictly() {
    let (_dir, home) = folder("ui", "strict");
    let _guard = Guard(home.clone());
    let page = open(&home);
    let req = |version: &str, extra: &str, length: &str| -> Vec<u8> {
        format!(
            "POST /api/repo.list {version}\r\nHost: {}\r\nContent-Type: application/json\r\n\
             X-Beacon-Token: {}\r\n{extra}Content-Length: {length}\r\n\r\n{{}}",
            page.host(),
            page.token
        )
        .into_bytes()
    };
    assert_eq!(raw_status(page.port, &req("HTTP/1.1", "", "2")), 200);
    assert_eq!(raw_status(page.port, &req("HTTP/1.0", "", "2")), 200);
    assert_eq!(
        raw_status(page.port, &req("HTTP/1.1", "X-A: a\tb\r\n", "2")),
        200
    );
    let two_tokens = format!("X-Beacon-Token: {}\r\n", page.token);
    let two_origins = format!("Origin: http://{0}\r\nOrigin: http://{0}\r\n", page.host());
    let cases = [
        ("a sign", req("HTTP/1.1", "", "+2")),
        ("a space inside", req("HTTP/1.1", "", "0 2")),
        ("a list", req("HTTP/1.1", "", "2, 2")),
        ("two lengths", req("HTTP/1.1", "Content-Length: 2\r\n", "2")),
        (
            "two lengths, the second long",
            req("HTTP/1.1", "Content-Length: 2\r\n", "50"),
        ),
        ("HTTP/1.9x", req("HTTP/1.9x", "", "2")),
        ("HTTP/1.2", req("HTTP/1.2", "", "2")),
        ("NUL in a value", req("HTTP/1.1", "X-A: a\0b\r\n", "2")),
        ("NUL in a name", req("HTTP/1.1", "X-\0A: b\r\n", "2")),
        ("DEL in a value", req("HTTP/1.1", "X-A: a\x7fb\r\n", "2")),
        (
            "a bare LF in a value",
            req("HTTP/1.1", "X-A: a\nb\r\n", "2"),
        ),
        ("a name not a token", req("HTTP/1.1", "X(A): b\r\n", "2")),
        ("two tokens", req("HTTP/1.1", &two_tokens, "2")),
        ("two origins", req("HTTP/1.1", &two_origins, "2")),
    ];
    for (what, raw) in &cases {
        let t = std::time::Instant::now();
        assert_eq!(raw_status(page.port, raw), 400, "{what}");
        assert!(
            t.elapsed() < std::time::Duration::from_secs(5),
            "{what}: answered after {:?}",
            t.elapsed()
        );
    }
}

/// One rule as `netsh advfirewall firewall show rule ... verbose` prints it.
fn netsh_rule(fields: &[(&str, &str)]) -> String {
    let mut out = String::new();
    for (k, v) in fields {
        out.push_str(&format!("{:<38}{v}\r\n", format!("{k}:")));
        if *k == "Rule Name" {
            out.push_str(&format!("{}\r\n", "-".repeat(70)));
        }
    }
    out.push_str("\r\n");
    out
}

/// N6 (sixth audit): doctor reads the firewall rule properly: enabled, inbound, Allow, TCP, a
/// local port list holding the page's port (a range too), any program or Beacon's, and every
/// profile in use; any Block rule for Beacon's program or the port is named. Synthetic `netsh`
/// text; the old check took any run of digits equal to the port anywhere in the text.
#[test]
fn n6_doctor_reads_the_firewall_rule_properly() {
    let port = 29033u16;
    let exe = Path::new("C:\\tools\\beacon.exe");
    let ip: IpAddr = "10.0.0.5".parse().unwrap();
    let addr = "http://10.0.0.5:29033/";
    let page = |changes: &[(&'static str, &'static str)]| -> String {
        let mut fields: Vec<(&str, &str)> = vec![
            ("Rule Name", "Beacon page"),
            ("Description", ""),
            ("Enabled", "Yes"),
            ("Direction", "In"),
            ("Profiles", "Private"),
            ("Grouping", ""),
            ("LocalIP", "Any"),
            ("RemoteIP", "Any"),
            ("Protocol", "TCP"),
            ("LocalPort", "29033"),
            ("RemotePort", "Any"),
            ("Edge traversal", "No"),
            ("InterfaceTypes", "Any"),
            ("Security", "NotRequired"),
            ("Rule source", "Local Setting"),
            ("Action", "Allow"),
        ];
        for &(k, v) in changes {
            match fields.iter_mut().find(|(f, _)| *f == k) {
                Some(f) => f.1 = v,
                None => fields.push((k, v)),
            }
        }
        netsh_rule(&fields)
    };
    let other = netsh_rule(&[
        ("Rule Name", "Something else"),
        ("Enabled", "Yes"),
        ("Direction", "In"),
        ("Profiles", "Domain,Private,Public"),
        ("Protocol", "TCP"),
        ("LocalPort", "Any"),
        ("Program", "C:\\other\\app.exe"),
        ("Action", "Block"),
    ]);
    let beacon_block = netsh_rule(&[
        ("Rule Name", "beacon.exe"),
        ("Enabled", "Yes"),
        ("Direction", "In"),
        ("Profiles", "Private"),
        ("Protocol", "TCP"),
        ("LocalPort", "Any"),
        ("Program", "C:\\tools\\beacon.exe"),
        ("Action", "Block"),
    ]);
    let private = "\r\nPrivate Profile Settings: \r\n----------\r\nState    ON\r\nOk.\r\n";
    let both = "\r\nPrivate Profile Settings: \r\nState ON\r\n\r\n\
                Public Profile Settings: \r\nState ON\r\nOk.\r\n";
    let note = |rules: &str, profiles: &str| {
        let text = format!("\r\n{other}{rules}Ok.\r\n");
        beacon::doctor::firewall_note(ip, port, exe, &text, profiles, &[])
    };
    let allows = "the firewall rule \"Beacon page\" allows its port";
    let not_port = "is not for port 29033";
    let cases = [
        ("the docs' rule", page(&[]), private, allows),
        (
            "a range",
            page(&[("LocalPort", "29000-29999")]),
            private,
            allows,
        ),
        (
            "a list",
            page(&[("LocalPort", "80,29033")]),
            private,
            allows,
        ),
        (
            "every profile",
            page(&[("Profiles", "Domain,Private,Public")]),
            both,
            allows,
        ),
        (
            "Beacon's program",
            page(&[("Program", "C:\\tools\\beacon.exe")]),
            private,
            allows,
        ),
        (
            "disabled",
            page(&[("Enabled", "No")]),
            private,
            "is disabled",
        ),
        (
            "the port only in the description",
            page(&[("Description", "port 29033"), ("LocalPort", "29034")]),
            private,
            not_port,
        ),
        (
            "a range without it",
            page(&[("LocalPort", "29000-29032")]),
            private,
            not_port,
        ),
        (
            "UDP",
            page(&[("Protocol", "UDP")]),
            private,
            "is not an inbound Allow rule for TCP",
        ),
        (
            "another program",
            page(&[("Program", "C:\\other\\app.exe")]),
            private,
            "is for another program",
        ),
        (
            "another profile",
            page(&[("Profiles", "Public")]),
            private,
            "is not for the network profile in use",
        ),
        (
            "one of two profiles",
            page(&[]),
            both,
            "is not for the public network profile in use",
        ),
        (
            "a Block rule",
            page(&[("Action", "Block")]),
            private,
            "the firewall rule \"Beacon page\" blocks it",
        ),
        (
            "the prompt's Block rule for Beacon",
            page(&[]) + &beacon_block,
            private,
            "the firewall rule \"beacon.exe\" blocks it",
        ),
        (
            "no rule",
            String::new(),
            private,
            "has no rule \"Beacon page\"",
        ),
    ];
    for (what, rules, profiles, want) in &cases {
        let said = note(rules, profiles);
        let start = format!("the page answers on {addr}");
        assert!(said.starts_with(&start), "{what}: {said}");
        assert!(said.contains(want), "{what}: {said}");
    }
    // `netsh` in another language: nothing to read, and it says so.
    let localized = "\r\nRegelname:   Beacon page\r\nOK.\r\n";
    let said = beacon::doctor::firewall_note(ip, port, exe, localized, private, &[]);
    assert!(said.contains("could not be read"), "{said}");
}

/// A POST to `/api/<method>` from the LAN address `ip`, with the page's token and that address
/// as `Host`.
fn lan_call(ip: IpAddr, page: &Page, method: &str, params: &Value) -> Resp {
    let host = format!("{ip}:{}", page.port);
    send_to(
        ip,
        page.port,
        "POST",
        &format!("/api/{method}"),
        &[
            ("Host", &host),
            ("Content-Type", "application/json"),
            ("X-Beacon-Token", &page.token),
        ],
        params.to_string().as_bytes(),
    )
}

/// W1 (sixth audit, second look): no profile text reaches another computer. A profile that does
/// not parse makes the parser quote its offending line; from the LAN, `repo.list`'s
/// `profile_error`, `stats.overview`'s sentence and the error of every method the profile breaks
/// say only that the profile of the repo has an error. Both a home profile and an in-repo
/// `.beacon.toml`. This machine still gets the parser's text.
#[test]
fn w1_a_lan_peer_gets_no_profile_text() {
    const MARK: &str = "SECRET_PROFILE_MARK";
    let (dir, home) = folder("ui", "noprofile");
    let _guard = Guard(home.clone());
    let vault = repo(&dir, "vault");
    let page = open(&home);
    let common = page.api("repo.add", json!({"path": vault.to_string_lossy()}))["repo"]
        .as_str()
        .unwrap()
        .to_string();
    let Some(ip) = lan_or_skip("the LAN requests") else {
        return;
    };
    let profiles = home.join("profiles");
    let calls = [
        ("repo.list", json!({})),
        ("stats.overview", json!({})),
        ("repo.folders", json!({"repo": "vault"})),
        ("graph.modules", json!({"repo": "vault"})),
        ("graph.map", json!({"repo": "vault"})),
        ("graph.find", json!({"repo": "vault", "query": "cart"})),
    ];
    let said = "the profile of vault has an error";
    let check = |what: &str| {
        // This machine sees the parser's text: the marker is there to be kept back.
        let local = page.api("repo.list", json!({}));
        assert!(local.to_string().contains(MARK), "{what}: {local}");
        for (method, params) in &calls {
            let r = lan_call(ip, &page, method, params);
            assert_eq!(r.status, 200, "{what} {method}: {}", r.body);
            assert!(!r.body.contains(MARK), "{what} {method}: {}", r.body);
            assert!(
                !r.body.contains("TOML parse error"),
                "{what} {method}: {}",
                r.body
            );
            let v = r.json();
            match *method {
                "repo.list" => {
                    let entry = &v["result"]["repos"][0];
                    assert_eq!(entry["repo"], json!(common), "{what}: {v}");
                    let e = entry["profile_error"].as_str().unwrap_or_default();
                    assert!(e.starts_with(said), "{what}: {v}");
                }
                "stats.overview" => {
                    let attention = v["result"]["attention"].as_array().unwrap();
                    let told = attention.iter().any(|a| {
                        a["text"]
                            .as_str()
                            .unwrap_or_default()
                            .starts_with("The profile of vault has an error")
                    });
                    assert!(told, "{what}: {v}");
                }
                _ => assert!(
                    v["error"].as_str().unwrap_or_default().starts_with(said),
                    "{what} {method}: {v}"
                ),
            }
        }
    };
    // A home profile that does not parse, which `profile::find` makes every repo's error.
    std::fs::create_dir_all(&profiles).unwrap();
    std::fs::write(
        profiles.join("zz.toml"),
        format!("[repo]\nsecret = \"{MARK}\n"),
    )
    .unwrap();
    check("home profile");
    // No home profile; the repo's own `.beacon.toml`, a file of the indexed repo.
    std::fs::remove_dir_all(&profiles).unwrap();
    std::fs::write(
        vault.join(".beacon.toml"),
        format!("[repo]\nname = \"vault\"\ntoken = \"{MARK}\n"),
    )
    .unwrap();
    check("in-repo profile");
}

/// W2 (sixth audit, second look): a TS method named by a string literal or a computed key does
/// not carry that text to another computer: `name` is `[computed]`, the signature and pointer
/// are built from it, `target` is `path:start-end` (which `graph.symbol` resolves to the same
/// method), and `graph.find` does not search inside such names. This machine keeps the names.
#[test]
fn w2_a_lan_peer_gets_no_string_literal_names() {
    const MARK: &str = "SECRET_LITERAL_MARK";
    let (dir, home) = folder("ui", "literal");
    let _guard = Guard(home.clone());
    let vault = dir.join("vault");
    write(
        &vault,
        "src/secret.ts",
        &format!(
            "export class Keys {{\n  [\"{MARK}_COMPUTED\"]() {{\n    return 1;\n  }}\n  \
             \"{MARK}_STRING\"() {{\n    return 2;\n  }}\n  plain() {{\n    return 3;\n  }}\n}}\n"
        ),
    );
    init(&vault);
    git(&vault, &["add", "."]);
    git(&vault, &["commit", "-q", "-m", "one"]);
    let page = open(&home);
    page.api("repo.add", json!({"path": vault.to_string_lossy()}));
    let find = json!({"repo": "vault", "query": "SECRET"});
    let local = page.api("graph.find", find.clone());
    assert_eq!(local["symbols_total"], json!(2), "{local}");
    let Some(ip) = lan_or_skip("the LAN requests") else {
        return;
    };
    let r = lan_call(ip, &page, "graph.find", &find);
    assert!(!r.body.contains(MARK), "{}", r.body);
    assert_eq!(r.json()["result"]["symbols_total"], json!(0), "{}", r.body);
    let keys = json!({"repo": "vault", "query": "Keys"});
    let r = lan_call(ip, &page, "graph.find", &keys);
    assert!(!r.body.contains(MARK), "{}", r.body);

    let path = json!({"repo": "vault", "path": "src/secret.ts"});
    let r = lan_call(ip, &page, "graph.file", &path);
    assert!(!r.body.contains(MARK), "{}", r.body);
    let file = r.json()["result"].clone();
    let hash7 = &file["hash"].as_str().unwrap()[..7];
    let methods: Vec<&Value> = file["symbols"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|s| s["kind"] == json!("method"))
        .collect();
    assert_eq!(methods.len(), 3, "{file}");
    for m in &methods[..2] {
        assert_eq!(m["name"], json!("[computed]"), "{m}");
        let lines = format!("src/secret.ts:{}-{}", m["start"], m["end"]);
        assert_eq!(m["target"], json!(lines), "{m}");
        assert_eq!(
            m["pointer"],
            json!(format!("{lines}  Keys.[computed]  [{hash7}]")),
            "{m}"
        );
        // The page opens it by its target: the same method, its name kept back.
        let target = json!({"repo": "vault", "target": lines});
        let r = lan_call(ip, &page, "graph.symbol", &target);
        assert!(!r.body.contains(MARK), "{}", r.body);
        let s = r.json()["result"]["symbol"].clone();
        assert_eq!(s["start"], m["start"], "{s}");
        assert_eq!(s["name"], json!("[computed]"), "{s}");
        assert_eq!(s["signature"], json!("method Keys.[computed]"), "{s}");
    }
    assert_eq!(methods[2]["name"], json!("plain"));
    assert_eq!(
        methods[2]["target"],
        json!(format!(
            "src/secret.ts:{}-{}#Keys.plain",
            methods[2]["start"], methods[2]["end"]
        ))
    );
}

/// W4 (sixth audit, second look): a neighbour on one of this machine's own links counts as the
/// LAN even with a global IPv6 or public IPv4 address: inside an on-link prefix of at least /64
/// (IPv6) or a subnet of at least /16 (IPv4), not Teredo's. Synthetic prefixes, then this
/// machine's own addresses (`desktop::interface_prefixes`).
#[test]
fn w4_neighbours_on_this_machines_links_count_as_the_lan() {
    let p = |a: &str, len: u8| (a.parse::<IpAddr>().unwrap(), len);
    let own = [
        p("2001:db8:5:6::10", 64),
        p("203.0.113.20", 24),
        p("2001:0:4136:e378::1", 64),
        p("2001:db8:9::1", 48),
        p("198.51.100.1", 8),
        p("127.0.0.1", 8),
    ];
    for a in [
        "2001:db8:5:6::99",
        "2001:db8:5:6:a:b:c:d",
        "203.0.113.7",
        "::ffff:203.0.113.7",
    ] {
        let ip: IpAddr = a.parse().unwrap();
        assert!(beacon::ui::on_link(ip, &own), "{a} is a neighbour");
    }
    for a in [
        "2001:db8:5:7::1",
        "203.0.114.1",
        "2001:0:4136:e378::2",
        "2001:db8:9::2",
        "198.1.1.1",
        "8.8.8.8",
        "127.0.0.2",
    ] {
        let ip: IpAddr = a.parse().unwrap();
        assert!(!beacon::ui::on_link(ip, &own), "{a} is not");
    }
    let public: IpAddr = "203.0.113.7".parse().unwrap();
    assert!(!beacon::ui::on_link(public, &[]));

    // This machine's own addresses: the LAN address `beacon ui` prints is among them, none is
    // loopback, and each one kept as an on-link prefix holds itself.
    let mine = beacon::desktop::interface_prefixes();
    println!("{mine:?}");
    if let Some(lan) = beacon::ui::lan_address() {
        assert!(
            mine.iter().any(|&(a, _)| a == IpAddr::V4(lan)),
            "{lan} is not in {mine:?}"
        );
    }
    for &(a, len) in &mine {
        assert!(!a.is_loopback(), "{a}");
        let kept = beacon::ui::on_link_prefixes(&mine).any(|x| x == (a, len));
        assert_eq!(beacon::ui::on_link(a, &mine), kept, "{a}/{len}");
    }
}

/// W5 (sixth audit, second look): doctor takes a firewall rule's remote addresses, local
/// addresses and interface types into account. A Block rule for outside addresses only (an IP
/// ban) drops no LAN computer; an Allow rule for outside addresses only lets none in; a rule
/// covering part of the LAN is named `limited to …`.
#[test]
fn w5_doctor_reads_the_rules_address_scope() {
    let port = 29033u16;
    let exe = Path::new("C:\\tools\\beacon.exe");
    let ip: IpAddr = "10.0.0.5".parse().unwrap();
    let rule = |name: &str, action: &str, changes: &[(&str, &str)]| -> String {
        let mut fields: Vec<(&str, &str)> = vec![
            ("Rule Name", name),
            ("Enabled", "Yes"),
            ("Direction", "In"),
            ("Profiles", "Domain,Private,Public"),
            ("LocalIP", "Any"),
            ("RemoteIP", "Any"),
            ("Protocol", "TCP"),
            ("LocalPort", "29033"),
            ("InterfaceTypes", "Any"),
            ("Action", action),
        ];
        for &(k, v) in changes {
            if let Some(f) = fields.iter_mut().find(|(f, _)| *f == k) {
                f.1 = v;
            }
        }
        netsh_rule(&fields)
    };
    let page = |changes: &[(&str, &str)]| rule("Beacon page", "Allow", changes);
    let ban = |changes: &[(&str, &str)]| {
        let mut all = vec![("Protocol", "Any"), ("LocalPort", "Any")];
        all.extend_from_slice(changes);
        rule("IPBan_Block_0", "Block", &all)
    };
    let private = "\r\nPrivate Profile Settings: \r\nState ON\r\nOk.\r\n";
    let own = [("2001:db8:5:6::10".parse::<IpAddr>().unwrap(), 64u8)];
    let note = |rules: &str| {
        let text = format!("\r\n{rules}Ok.\r\n");
        beacon::doctor::firewall_note(ip, port, exe, &text, private, &own)
    };
    let allows = "the firewall rule \"Beacon page\" allows its port";
    let outside = "203.0.113.1-203.0.113.9,198.51.100.0/255.255.255.0";
    let cases: Vec<(&str, String, Vec<&str>, Vec<&str>)> = vec![
        (
            "an IP ban for one outside address",
            page(&[]) + &ban(&[("RemoteIP", "203.0.113.7/32")]),
            vec![allows, "so they get in"],
            vec!["blocks it"],
        ),
        (
            "an IP ban for an outside range and subnet",
            page(&[]) + &ban(&[("RemoteIP", outside)]),
            vec![allows],
            vec!["blocks it"],
        ),
        (
            "a Block rule for the Internet",
            page(&[]) + &ban(&[("RemoteIP", "Internet")]),
            vec![allows],
            vec!["blocks it"],
        ),
        (
            "a Block rule for remote access only",
            page(&[]) + &ban(&[("InterfaceTypes", "RemoteAccess")]),
            vec![allows],
            vec!["blocks it"],
        ),
        (
            "a Block rule for another local address",
            page(&[]) + &ban(&[("LocalIP", "10.0.0.99")]),
            vec![allows],
            vec!["blocks it"],
        ),
        (
            "a Block rule for a private subnet",
            page(&[]) + &ban(&[("RemoteIP", "10.0.0.0/255.0.0.0")]),
            vec![
                "\"IPBan_Block_0\" (limited to remote addresses 10.0.0.0/255.0.0.0) blocks it",
                "the computers it covers are dropped",
            ],
            vec![allows],
        ),
        (
            "a Block rule for this machine's own on-link prefix",
            page(&[]) + &ban(&[("RemoteIP", "2001:db8:5:6::/64")]),
            vec!["limited to remote addresses 2001:db8:5:6::/64) blocks it"],
            vec![allows],
        ),
        (
            "a Block rule for the local subnet",
            page(&[]) + &ban(&[("RemoteIP", "LocalSubnet")]),
            vec!["blocks it", "limited to remote addresses LocalSubnet"],
            vec![allows],
        ),
        (
            "a Block rule for everyone",
            page(&[]) + &ban(&[]),
            vec!["\"IPBan_Block_0\" blocks it", "other computers are dropped"],
            vec!["limited to"],
        ),
        (
            "the page rule for one outside address",
            page(&[("RemoteIP", "198.51.100.9/32")]),
            vec![
                "\"Beacon page\" is limited to remote addresses 198.51.100.9/32, which holds no \
                 computer on the LAN",
            ],
            vec![allows],
        ),
        (
            "the page rule for remote access only",
            page(&[("InterfaceTypes", "RemoteAccess")]),
            vec!["is limited to interface types RemoteAccess"],
            vec![allows],
        ),
        (
            "the page rule for the local subnet",
            page(&[("RemoteIP", "LocalSubnet")]),
            vec![allows, "limited to remote addresses LocalSubnet"],
            vec!["blocks it"],
        ),
        (
            "the page rule for part of the LAN",
            page(&[("RemoteIP", "192.168.1.0-192.168.1.255")]),
            vec![
                allows,
                "limited to remote addresses 192.168.1.0-192.168.1.255, so the computers it \
                 covers get in",
            ],
            vec!["blocks it"],
        ),
        (
            "the page rule for the machine's LAN address",
            page(&[("LocalIP", "10.0.0.5")]),
            vec![allows, "limited to local addresses 10.0.0.5"],
            vec!["blocks it"],
        ),
        (
            "the page rule for another local address",
            page(&[("LocalIP", "10.0.0.99")]),
            vec!["is limited to local addresses 10.0.0.99"],
            vec![allows],
        ),
    ];
    for (what, rules, want, not) in &cases {
        let said = note(rules);
        for w in want {
            assert!(said.contains(w), "{what}: {said}");
        }
        for n in not {
            assert!(!said.contains(n), "{what}: {said}");
        }
    }
}

/// Audit 15 U2: ledger rows outlive a removed repo. This machine still sees such a repo by its
/// path and name in `stats.savings` and `stats.activity`; a LAN peer sees it only as "a repo not
/// in the list", with no path or name, and cannot ask for more.
#[test]
fn a_lan_peer_sees_no_repo_that_is_no_longer_known() {
    const GONE: &str = "/work/vanished-repo/.git";
    let (dir, home) = folder("ui", "not-listed");
    let _guard = Guard(home.clone());
    let shop = repo(&dir, "shop");
    let page = open(&home);
    let common = page.api("repo.add", json!({"path": shop.to_string_lossy()}))["repo"]
        .as_str()
        .unwrap()
        .to_string();
    let state = beacon::state::State::open(&home.join("state.db")).unwrap();
    for (session, repo) in [("s-shop", common.as_str()), ("s-gone", GONE)] {
        state
            .record(&beacon::state::Call {
                time: beacon::note::now() - 10,
                session: session.into(),
                repo: Some(repo.into()),
                worktree: Some(repo.trim_end_matches("/.git").into()),
                tool: "read".into(),
                request_bytes: 10,
                served_bytes: 40,
                tokens: 10,
                millis: 1,
                ok: true,
                full_bytes: Some(400),
                given: true,
                failure: None,
            })
            .unwrap();
    }
    drop(state);
    let gone_row = |v: &Value| -> Value {
        v["repos"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| {
                r["calls"] == json!(1) && r["sessions"] == json!(1) && r["repo"] != json!(common)
            })
            .cloned()
            .unwrap_or_else(|| panic!("no row for the gone repo: {v}"))
    };
    let recent = |v: &Value, session: &str| -> Value {
        v["sessions"]["recent"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["session"] == json!(session))
            .cloned()
            .unwrap_or_else(|| panic!("no session {session}: {v}"))
    };

    // This machine: by path and name.
    let local = page.api("stats.savings", json!({"days": 7}));
    let row = gone_row(&local);
    assert_eq!(
        (&row["repo"], &row["name"]),
        (&json!(GONE), &json!("vanished-repo")),
        "{local}"
    );
    let local = page.api("stats.activity", json!({"days": 7}));
    assert_eq!(
        recent(&local, "s-gone")["name"],
        json!("vanished-repo"),
        "{local}"
    );

    let Some(ip) = lan_or_skip("the LAN requests") else {
        return;
    };
    let host = format!("{ip}:{}", page.port);
    let lan = |method: &str, params: Value| {
        let r = send_to(
            ip,
            page.port,
            "POST",
            &format!("/api/{method}"),
            &[
                ("Host", &host),
                ("Content-Type", "application/json"),
                ("X-Beacon-Token", &page.token),
            ],
            params.to_string().as_bytes(),
        );
        assert_eq!(r.status, 200, "{method}: {}", r.body);
        assert!(!r.body.contains("vanished"), "{method}: {}", r.body);
        r.json()["result"].clone()
    };
    // A peer's own `listed_only: false` is replaced, as `plain_names` is.
    for params in [json!({"days": 7}), json!({"days": 7, "listed_only": false})] {
        let v = lan("stats.savings", params.clone());
        let row = gone_row(&v);
        assert_eq!(row["repo"], Value::Null, "{v}");
        assert_eq!(row["name"], json!(beacon::stats::NOT_LISTED));
        assert_eq!(row["never_loaded"], json!(90));
        assert_eq!(v["totals"]["repos"], json!(2));
        assert!(
            v["repos"]
                .as_array()
                .unwrap()
                .iter()
                .any(|r| r["repo"] == json!(common) && r["name"] == json!("shop")),
            "{v}"
        );
        let v = lan("stats.activity", params);
        let gone = recent(&v, "s-gone");
        assert_eq!(gone["repo"], Value::Null, "{v}");
        assert_eq!(gone["name"], json!(beacon::stats::NOT_LISTED));
        assert_eq!(recent(&v, "s-shop")["name"], json!("shop"));
    }
}

//! `beacon ui`: the daemon's HTTP listener, started on first request, serving the page and
//! `/api/<method>` on top of the same handler the socket uses. It listens on every IPv4 address:
//! a request from this machine (a loopback peer) may use the whole page; a request from another
//! computer on the LAN gets the page read-only (`READ_ONLY_METHODS`). Every request needs the
//! token the page was opened with. See docs/ui.md and decisions 0028, 0039 and 0043.

use crate::ops::Ops;
use anyhow::{Context, Result, anyhow, bail};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::{ErrorKind, Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const INDEX: &str = include_str!("../assets/ui/index.html");
const CSS: &str = include_str!("../assets/ui/app.css");
const JS: &str = include_str!("../assets/ui/app.js");
const GRAPH_JS: &str = include_str!("../assets/ui/graph.js");
const FAVICON: &str = include_str!("../assets/ui/favicon.svg");
const GRAPH3D_JS: &str = include_str!("../assets/ui/graph3d.js");

/// The API methods only the page has, beside the repo, stats and graph methods.
const PAGE_METHODS: [&str; 2] = ["daemon", "fs.list"];

/// The API methods another computer on the LAN may call: they change nothing and browse no
/// folder. Every other method answers 403 there, so a method added later stays closed to the
/// LAN until it is put here (decision 0043).
pub const READ_ONLY_METHODS: &[&str] = &[
    "daemon",
    "repo.list",
    "repo.worktrees",
    "repo.folders",
    "stats.overview",
    "stats.activity",
    "stats.baseline",
    "stats.bench",
    "stats.misses",
    "graph.modules",
    "graph.module",
    "graph.file",
    "graph.symbol",
    "graph.find",
    "graph.map",
    "graph.changed",
];

/// The API methods only this machine may call: they change something, browse folders
/// (`fs.list`), or both read and change (`repo.exclude`, `repo.unlisted`). Not used to decide
/// anything (anything outside `READ_ONLY_METHODS` is closed to the LAN); a test checks that
/// every API method is in exactly one of the two lists.
pub const LOCAL_ONLY_METHODS: &[&str] = &[
    "fs.list",
    "repo.add",
    "repo.remove",
    "repo.pause",
    "repo.resume",
    "repo.forget",
    "repo.sync",
    "repo.exclude",
    "repo.unlisted",
];

/// Every method `/api/` answers.
pub fn api_methods() -> Vec<&'static str> {
    PAGE_METHODS
        .iter()
        .chain(crate::repo::METHODS)
        .chain(crate::stats::METHODS)
        .chain(crate::graph::METHODS)
        .copied()
        .collect()
}

/// The largest request body accepted.
pub const BODY_LIMIT: usize = 64 * 1024;
/// The largest request line and headers accepted.
pub const HEAD_LIMIT: usize = 16 * 1024;
/// How long a peer has to send a whole request (line, headers and body).
pub const REQUEST_TIME: Duration = Duration::from_secs(10);
/// How long one write of an answer may wait for the peer to read.
const WRITE_TIME: Duration = Duration::from_secs(30);
/// Most connections open at once from other computers, and from any one of them. Connections
/// from this machine are not counted, so the LAN cannot crowd it out.
pub const LAN_CONNECTIONS: usize = 64;
pub const PEER_CONNECTIONS: usize = 16;

const FORBIDDEN_PAGE: &str = "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">\
<title>Beacon</title><link rel=\"stylesheet\" href=\"/app.css\">\
<link rel=\"icon\" type=\"image/svg+xml\" href=\"/favicon.svg\"></head><body>\
<main class=\"forbidden\"><h1>Beacon</h1><p>This page needs the address <code>beacon ui</code> \
prints. Run <code>beacon ui</code> to open it.</p></main><script src=\"/app.js\"></script>\
</body></html>";

/// The file in the home that remembers the page's port and token once `beacon ui` was run, so
/// every later daemon start serves the page at the same address. It holds a secret.
pub fn remembered(home: &Path) -> PathBuf {
    home.join("ui.json")
}

/// The remembered port and token, if the file exists and holds both.
fn recall(home: &Path) -> Option<(u16, String)> {
    let v: Value = serde_json::from_slice(&std::fs::read(remembered(home)).ok()?).ok()?;
    let port = u16::try_from(v["port"].as_u64()?)
        .ok()
        .filter(|&p| p != 0)?;
    let token = v["token"].as_str()?;
    let hex = token.len() == 64 && token.bytes().all(|b| b.is_ascii_hexdigit());
    hex.then(|| (port, token.to_string()))
}

/// The remembered port, if `beacon ui` was run for this home.
pub fn remembered_port(home: &Path) -> Option<u16> {
    recall(home).map(|(port, _)| port)
}

/// The name of the Windows firewall rule docs/ui.md gives for the page's port, which
/// `beacon doctor` looks for.
pub const FIREWALL_RULE: &str = "Beacon page";

/// At daemon start: serves the page again if `beacon ui` was run for this home before.
pub fn resume(ops: &Arc<Ops>) {
    if remembered(ops.home()).exists()
        && let Err(e) = start(ops)
    {
        crate::daemon::write_log(&ops.home().join("daemon.log"), &format!("error: ui: {e:#}"));
    }
}

/// The ports a new address is picked from: below the dynamic ranges Windows (49152 and up,
/// where Hyper-V and WSL reserve blocks at boot) and Linux (32768 and up) hand out.
pub const PORTS: std::ops::RangeInclusive<u16> = 20000..=32767;

/// A listener on a random free port of `PORTS` (50 tries), else on one the system picks. The
/// listener takes the port on every IPv4 address and shares it with nothing
/// (`desktop::listen_exclusive`), so a port another program listens on, on any address, fails to
/// bind and is skipped: no traffic of another program is taken, and none of the page's is left
/// to another program (S7, fourth audit, re-checked for the wider bind in decision 0043).
fn listen_new() -> Result<TcpListener> {
    let span = u32::from(PORTS.end() - PORTS.start()) + 1;
    for _ in 0..50 {
        let n = getrandom::u32().map_err(|e| anyhow!("no random port: {e}"))?;
        if let Ok(l) = crate::desktop::listen_exclusive(PORTS.start() + (n % span) as u16) {
            return Ok(l);
        }
    }
    crate::desktop::listen_exclusive(0).map_err(|e| anyhow!("cannot listen: {e}"))
}

/// A new token: 32 bytes from the system's random source, in hex.
fn new_token() -> Result<String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|e| anyhow!("no random token: {e}"))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

/// The machine's address on the LAN: the source address of its route to the internet (a UDP
/// socket's `connect` sends nothing), when that is not a loopback or link-local one. `None`
/// on a machine with no such route.
pub fn lan_address() -> Option<Ipv4Addr> {
    let s = UdpSocket::bind(("0.0.0.0", 0)).ok()?;
    // TEST-NET-1 (RFC 5737): routed like any outside address, never answered.
    s.connect(("192.0.2.1", 9)).ok()?;
    match s.local_addr().ok()?.ip() {
        IpAddr::V4(ip) if !ip.is_loopback() && !ip.is_unspecified() && !ip.is_link_local() => {
            Some(ip)
        }
        _ => None,
    }
}

/// The page's address on the LAN for the local one `url`, when the machine has a LAN address.
pub fn lan_url(url: &str) -> Option<String> {
    let ip = lan_address()?;
    url.strip_prefix("http://127.0.0.1:")
        .map(|rest| format!("http://{ip}:{rest}"))
}

/// The page's address, starting the listener the first time: `http://127.0.0.1:<port>/?t=<token>`.
/// The port and token are the remembered ones when there are. A remembered port taken by
/// something else is replaced by a new port with a new token (S1, fourth audit): whatever holds
/// the old port may have been sent the old token by a bookmark or an open tab, so the old token
/// must not open the page at its new address.
pub fn start(ops: &Arc<Ops>) -> Result<String> {
    let mut guard = ops.ui.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(url) = guard.as_ref() {
        return Ok(url.clone());
    }
    let log = ops.home().join("daemon.log");
    let saved = recall(ops.home());
    let (server, token) = match &saved {
        Some((port, token)) => match crate::desktop::listen_exclusive(*port) {
            Ok(server) => (server, token.clone()),
            Err(e) => {
                crate::daemon::write_log(
                    &log,
                    &format!("ui port {port} is not free: {e}; moving the page with a new token"),
                );
                (listen_new()?, new_token()?)
            }
        },
        None => (listen_new()?, new_token()?),
    };
    let port = server
        .local_addr()
        .context("the listener has no port")?
        .port();
    if saved.as_ref() != Some(&(port, token.clone())) {
        remember(ops.home(), &log, port, &token);
    }
    let url = format!("http://127.0.0.1:{port}/?t={token}");
    let listener = Arc::new(Listener {
        ops: Arc::clone(ops),
        port,
        token,
        machine: crate::desktop::host_name(),
        lan: Arc::new(Mutex::new(HashMap::new())),
    });
    std::thread::spawn(move || {
        for conn in server.incoming() {
            let Ok(stream) = conn else {
                // Out of sockets or threads, say: give the system a moment.
                std::thread::sleep(Duration::from_millis(50));
                continue;
            };
            let Ok(peer) = stream.peer_addr() else {
                continue;
            };
            // A connection over the LAN limits is closed at once.
            let Some(slot) = Slot::take(&listener.lan, peer.ip()) else {
                continue;
            };
            let listener = Arc::clone(&listener);
            std::thread::spawn(move || {
                listener.serve(stream, peer);
                drop(slot);
            });
        }
    });
    crate::daemon::write_log(&log, &format!("ui listening on 0.0.0.0:{port}"));
    *guard = Some(url.clone());
    Ok(url)
}

/// Writes the page's port and token to `ui.json`. When that fails, the file is deleted: after
/// a move it still holds the old port and token, which the next daemon start would serve again
/// once the old port is free (second look F6). Both are logged.
fn remember(home: &Path, log: &Path, port: u16, token: &str) {
    let path = remembered(home);
    let text = json!({"port": port, "token": token}).to_string();
    let Err(e) = crate::desktop::write_private(&path, text.as_bytes()) else {
        return;
    };
    let then = match std::fs::remove_file(&path) {
        Ok(()) => "deleted the old one; `beacon ui` writes it again".to_string(),
        Err(r) if r.kind() == std::io::ErrorKind::NotFound => "none was remembered".to_string(),
        Err(r) => format!(
            "cannot delete the old one either ({r}); delete {} by hand",
            path.display()
        ),
    };
    crate::daemon::write_log(
        log,
        &format!("error: cannot remember the ui address: {e}; {then}"),
    );
}

/// Open connections per LAN peer.
type Peers = Arc<Mutex<HashMap<IpAddr, usize>>>;

/// One open connection from another computer, counted until dropped; nothing for this machine.
struct Slot(Option<(Peers, IpAddr)>);

impl Slot {
    /// A slot for a connection from `ip`, `None` when the LAN limits are reached.
    fn take(peers: &Peers, ip: IpAddr) -> Option<Slot> {
        if ip.is_loopback() {
            return Some(Slot(None));
        }
        let mut open = peers.lock().unwrap_or_else(|e| e.into_inner());
        let all: usize = open.values().sum();
        let mine = open.entry(ip).or_default();
        if all >= LAN_CONNECTIONS || *mine >= PEER_CONNECTIONS {
            return None;
        }
        *mine += 1;
        Some(Slot(Some((Arc::clone(peers), ip))))
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        if let Some((peers, ip)) = &self.0 {
            let mut open = peers.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(n) = open.get_mut(ip) {
                *n -= 1;
                if *n == 0 {
                    open.remove(ip);
                }
            }
        }
    }
}

struct Listener {
    ops: Arc<Ops>,
    port: u16,
    token: String,
    /// The machine's name, accepted in the `Host` of a request from the LAN.
    machine: Option<String>,
    lan: Peers,
}

/// Equal strings, compared without stopping at the first difference.
fn same_token(a: &str, b: &str) -> bool {
    a.len() == b.len()
        && a.bytes()
            .zip(b.bytes())
            .fold(0u8, |acc, (x, y)| acc | (x ^ y))
            == 0
}

/// A request's line and headers, and what is needed to read its body. One request per
/// connection: every answer says `Connection: close`, so no connection waits idle.
struct Request {
    method: String,
    url: String,
    headers: Vec<(String, String)>,
    /// The address the peer connected to (one of this machine's).
    local: IpAddr,
    /// Bytes read past the headers: the start of the body.
    rest: Vec<u8>,
    stream: TcpStream,
    deadline: Instant,
}

/// Why a request could not be read: an answer to send, or nothing (the peer is gone or slow).
type Unread = Option<(u16, &'static str)>;

impl Request {
    /// The value of the header `name` (any case), if it has one.
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    /// Reads from the stream into `buf`, waiting no later than the deadline.
    fn fill(stream: &mut TcpStream, deadline: Instant, buf: &mut [u8]) -> std::io::Result<usize> {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(ErrorKind::TimedOut.into());
        }
        stream.set_read_timeout(Some(left))?;
        stream.read(buf)
    }

    /// Reads the request line and headers, at most `HEAD_LIMIT` bytes within `REQUEST_TIME`.
    fn read(mut stream: TcpStream) -> std::result::Result<Request, (Unread, TcpStream)> {
        let deadline = Instant::now() + REQUEST_TIME;
        let mut buf = Vec::new();
        let mut chunk = [0u8; 4096];
        let end = loop {
            if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                break i;
            }
            if buf.len() > HEAD_LIMIT {
                return Err((Some((431, "the request headers are too large")), stream));
            }
            match Self::fill(&mut stream, deadline, &mut chunk) {
                Ok(0) | Err(_) => return Err((None, stream)),
                Ok(n) => buf.extend_from_slice(&chunk[..n]),
            }
        };
        if end > HEAD_LIMIT {
            return Err((Some((431, "the request headers are too large")), stream));
        }
        let bad = |stream: TcpStream| Err((Some((400, "a malformed request")), stream));
        let Ok(head) = std::str::from_utf8(&buf[..end]) else {
            return bad(stream);
        };
        let mut lines = head.split("\r\n");
        let parts: Vec<&str> = lines.next().unwrap_or_default().split(' ').collect();
        let [method, url, version] = parts[..] else {
            return bad(stream);
        };
        if !version.starts_with("HTTP/1.") || method.is_empty() || !url.starts_with('/') {
            return bad(stream);
        }
        let mut headers = Vec::new();
        for line in lines {
            let Some((name, value)) = line.split_once(':') else {
                return bad(stream);
            };
            // No folded lines, no space in a name.
            if name.is_empty() || name.contains([' ', '\t']) {
                return bad(stream);
            }
            headers.push((name.to_string(), value.trim().to_string()));
        }
        let hosts = headers
            .iter()
            .filter(|(n, _)| n.eq_ignore_ascii_case("host"))
            .count();
        let Ok(local) = stream.local_addr() else {
            return Err((None, stream));
        };
        if hosts > 1 {
            return bad(stream);
        }
        Ok(Request {
            method: method.to_string(),
            url: url.to_string(),
            headers,
            local: local.ip(),
            rest: buf[end + 4..].to_vec(),
            stream,
            deadline,
        })
    }

    /// The body, by its `Content-Length` (none: empty), at most `BODY_LIMIT` bytes.
    fn body(&mut self) -> std::result::Result<Vec<u8>, (u16, &'static str)> {
        if self.header("Transfer-Encoding").is_some() {
            return Err((411, "send the body with a Content-Length"));
        }
        let len = match self.header("Content-Length") {
            None => 0,
            Some(v) => v
                .parse::<usize>()
                .map_err(|_| (400, "a malformed Content-Length"))?,
        };
        if len > BODY_LIMIT {
            return Err((413, "the request body is too large"));
        }
        if self
            .header("Expect")
            .is_some_and(|e| e.eq_ignore_ascii_case("100-continue"))
        {
            let _ = self.stream.write_all(b"HTTP/1.1 100 Continue\r\n\r\n");
        }
        let mut body = std::mem::take(&mut self.rest);
        let mut chunk = [0u8; 8192];
        while body.len() < len {
            match Self::fill(&mut self.stream, self.deadline, &mut chunk) {
                Ok(0) | Err(_) => return Err((400, "cannot read the request body")),
                Ok(n) => body.extend_from_slice(&chunk[..n]),
            }
        }
        if body.len() > len {
            return Err((400, "the body is longer than its Content-Length"));
        }
        Ok(body)
    }
}

fn reason(status: u16) -> &'static str {
    match status {
        100 => "Continue",
        200 => "OK",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        411 => "Length Required",
        413 => "Content Too Large",
        415 => "Unsupported Media Type",
        431 => "Request Header Fields Too Large",
        _ => "",
    }
}

/// Writes one answer with the page's headers, always with a `Content-Length` and
/// `Connection: close`, then closes the connection without resetting it: what the peer still
/// sends (a body that was refused unread) is read and dropped for a moment, so it gets the answer.
fn respond(mut stream: TcpStream, status: u16, kind: &str, body: &str) {
    let _ = stream.set_write_timeout(Some(WRITE_TIME));
    let head = format!(
        "HTTP/1.1 {status} {}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\n\
         Connection: close\r\n\
         Content-Security-Policy: default-src 'self'; frame-ancestors 'none'\r\n\
         X-Content-Type-Options: nosniff\r\nReferrer-Policy: no-referrer\r\n\
         Cache-Control: no-store\r\n\r\n",
        reason(status),
        body.len()
    );
    if stream.write_all(head.as_bytes()).is_err() || stream.write_all(body.as_bytes()).is_err() {
        return;
    }
    let _ = stream.flush();
    let _ = stream.shutdown(std::net::Shutdown::Write);
    let deadline = Instant::now() + Duration::from_secs(2);
    let mut chunk = [0u8; 8192];
    let mut dropped = 0;
    while dropped < 1 << 20 {
        match Request::fill(&mut stream, deadline, &mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(n) => dropped += n,
        }
    }
}

/// An API call a LAN peer may not make with these parameters: answered 403.
#[derive(Debug)]
struct Refused(String);

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Refused {}

const JSON: &str = "application/json";

fn refuse(status: u16, msg: &str) -> (u16, &'static str, String) {
    (status, JSON, json!({"ok": false, "error": msg}).to_string())
}

impl Listener {
    fn serve(&self, stream: TcpStream, peer: SocketAddr) {
        let (stream, (status, kind, body)) = match Request::read(stream) {
            Ok(mut req) => {
                let answer = self.answer(&mut req, !peer.ip().is_loopback());
                (req.stream, answer)
            }
            Err((Some((status, msg)), stream)) => (stream, refuse(status, msg)),
            Err((None, _)) => return,
        };
        respond(stream, status, kind, &body);
    }

    /// Whether `host` is this page's own: `127.0.0.1` or `localhost` for this machine; for the
    /// LAN, the address the peer connected to, the machine's name or `<name>.local`. Any other
    /// `Host` (a rebound name above all) is refused.
    fn own_host(&self, host: &str, read_only: bool, local: IpAddr) -> bool {
        let names: Vec<String> = if read_only {
            let mut v = vec![local.to_string()];
            if let Some(n) = &self.machine {
                v.push(n.clone());
                v.push(format!("{n}.local"));
            }
            v
        } else {
            vec!["127.0.0.1".to_string(), "localhost".to_string()]
        };
        names
            .iter()
            .any(|n| host.eq_ignore_ascii_case(&format!("{n}:{}", self.port)))
    }

    /// Status, content type and body for one request. `read_only`: the peer is another computer.
    fn answer(&self, req: &mut Request, read_only: bool) -> (u16, &'static str, String) {
        const HTML: &str = "text/html; charset=utf-8";
        let host = req.header("Host").unwrap_or_default().to_string();
        if !self.own_host(&host, read_only, req.local) {
            return refuse(403, "wrong Host header");
        }
        if let Some(origin) = req.header("Origin")
            && origin != format!("http://{host}")
        {
            return refuse(403, "requests from another origin are refused");
        }
        let url = req.url.clone();
        let (path, query) = url.split_once('?').unwrap_or((&url, ""));
        let is_get = req.method == "GET";
        match path {
            "/" if is_get => {
                let t = query
                    .split('&')
                    .find_map(|kv| kv.strip_prefix("t="))
                    .unwrap_or_default();
                if same_token(t, &self.token) {
                    (200, HTML, INDEX.to_string())
                } else {
                    (403, HTML, FORBIDDEN_PAGE.to_string())
                }
            }
            "/app.css" if is_get => (200, "text/css; charset=utf-8", CSS.to_string()),
            "/app.js" if is_get => (200, "text/javascript; charset=utf-8", JS.to_string()),
            "/graph.js" if is_get => (200, "text/javascript; charset=utf-8", GRAPH_JS.to_string()),
            "/favicon.svg" if is_get => (200, "image/svg+xml", FAVICON.to_string()),
            "/graph3d.js" if is_get => (
                200,
                "text/javascript; charset=utf-8",
                GRAPH3D_JS.to_string(),
            ),
            _ => match path.strip_prefix("/api/") {
                Some(method) if api_methods().contains(&method) => {
                    if read_only && !READ_ONLY_METHODS.contains(&method) {
                        return refuse(
                            403,
                            "the page is read-only from another computer; open it on the \
                             machine Beacon runs on to change things",
                        );
                    }
                    if req.method != "POST" {
                        return refuse(405, "API calls must be POST");
                    }
                    let json_type = req
                        .header("Content-Type")
                        .is_some_and(|t| t.split(';').next().unwrap_or_default().trim() == JSON);
                    if !json_type {
                        return refuse(415, "API calls must be application/json");
                    }
                    if !req
                        .header("X-Beacon-Token")
                        .is_some_and(|t| same_token(t, &self.token))
                    {
                        return refuse(403, "missing or wrong token; run beacon ui again");
                    }
                    let body = match req.body() {
                        Ok(body) => body,
                        Err((status, msg)) => return refuse(status, msg),
                    };
                    let (status, v) = self.call(method, &body, read_only);
                    (status, JSON, v.to_string())
                }
                _ => refuse(404, "not found"),
            },
        }
    }

    /// `daemon`: version, pid, uptime, home folder, list file and index file size; whether the
    /// asker gets the page read-only, the machine's name, and for this machine the page's
    /// address on the LAN.
    fn daemon(&self, read_only: bool) -> Value {
        let home = self.ops.home();
        let mut v = crate::stats::daemon_info(&self.ops);
        v["list_file"] = json!(crate::registry::file(home).to_string_lossy());
        v["index_bytes"] = json!(std::fs::metadata(home.join("index.db")).map_or(0, |m| m.len()));
        v["read_only"] = json!(read_only);
        v["machine"] = json!(self.machine);
        if !read_only {
            v["lan"] = json!(
                lan_address().map(|ip| format!("http://{ip}:{}/?t={}", self.port, self.token))
            );
        }
        v
    }

    /// A LAN peer names repos only as `repo.list` gives them (a name or common dir Beacon
    /// knows), never by a path, and no worktree root: a path would let it ask about any folder
    /// of this machine and have Beacon track a repo it does not know.
    fn check_lan_params(&self, params: &Value) -> Result<()> {
        for key in ["worktree", "root"] {
            if !params[key].is_null() {
                bail!(Refused(format!(
                    "`{key}` is not accepted from another computer; name the repo"
                )));
            }
        }
        if let Some(repo) = params["repo"].as_str().filter(|r| !r.is_empty())
            && !crate::repo::names_known(&self.ops, repo)?
        {
            bail!(Refused(format!(
                "no repo named {repo}; another computer names repos as repo.list gives them"
            )));
        }
        Ok(())
    }

    /// Runs one API method through the daemon's handler: the status and the answer.
    fn call(&self, method: &str, body: &[u8], read_only: bool) -> (u16, Value) {
        let params: Value = if body.iter().all(u8::is_ascii_whitespace) {
            json!({})
        } else {
            match serde_json::from_slice(body) {
                Ok(v @ Value::Object(_)) => v,
                _ => {
                    return (
                        200,
                        json!({"ok": false, "error": "the body must be a JSON object"}),
                    );
                }
            }
        };
        let mut params = params;
        // Paths from the page are absolute; nothing is relative to the daemon's folder.
        if let Some(m) = params.as_object_mut() {
            m.remove("cwd");
        }
        let result = self
            .ops
            .gate
            .call(method, || {
                if read_only {
                    self.check_lan_params(&params)?;
                }
                match method {
                    "daemon" => Ok(self.daemon(read_only)),
                    "fs.list" => fs_list(params["path"].as_str().filter(|p| !p.is_empty())),
                    _ => self.ops.handle(method, params),
                }
            })
            .unwrap_or_else(|| Err(anyhow!("the daemon is stopping")));
        match result {
            Ok(result) => (200, json!({"ok": true, "result": result})),
            Err(e) if e.is::<Refused>() => (403, json!({"ok": false, "error": e.to_string()})),
            Err(e) => (200, json!({"ok": false, "error": format!("{e:#}")})),
        }
    }
}

/// `fs.list`: the folders directly under `path`, each marked when it is a git worktree root,
/// and the parent; with no path, the home folder and (on Windows) the drives. Names only.
fn fs_list(path: Option<&str>) -> Result<Value> {
    let entry = |p: &Path, name: String| {
        json!({
            "name": name,
            "path": p.to_string_lossy(),
            "git": p.join(".git").exists(),
        })
    };
    let Some(path) = path else {
        let folders: Vec<Value> = crate::desktop::roots()
            .iter()
            .map(|p| entry(p, p.to_string_lossy().into_owned()))
            .collect();
        return Ok(json!({"path": null, "parent": null, "folders": folders}));
    };
    let dir = Path::new(path);
    if !dir.is_absolute() {
        bail!("{path} is not an absolute path");
    }
    let mut folders: Vec<(String, PathBuf)> = std::fs::read_dir(dir)
        .with_context(|| dir.display().to_string())?
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name() != ".git" && e.path().is_dir())
        .map(|e| (e.file_name().to_string_lossy().into_owned(), e.path()))
        .collect();
    folders.sort_by_key(|(n, _)| n.to_lowercase());
    Ok(json!({
        "path": dir.to_string_lossy(),
        "parent": dir.parent().map(|p| p.to_string_lossy().into_owned()),
        "git": dir.join(".git").exists(),
        "folders": folders.iter().map(|(n, p)| entry(p, n.clone())).collect::<Vec<_>>(),
    }))
}

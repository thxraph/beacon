//! `beacon ui`: the daemon's HTTP listener, started on first request, serving the page and
//! `/api/<method>` on top of the same handler the socket uses. It listens on every address,
//! IPv6 and IPv4: a request from this machine (a loopback peer) may use the whole page; a
//! request from another computer on a private network (`on_lan`) gets the page read-only
//! (`READ_ONLY_METHODS`, with no source text in the answers); any other peer gets 403. Every
//! request needs the token the page was opened with. See docs/ui.md and decisions 0028, 0039
//! and 0043.

use crate::ops::Ops;
use anyhow::{Context, Result, anyhow, bail};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::{ErrorKind, Read, Write};
use std::net::{IpAddr, Ipv4Addr, TcpListener, TcpStream, UdpSocket};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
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
/// Most API calls from other computers being answered at once, from any one of them and in all
/// (sixth audit N4): one computer on the LAN cannot keep the daemon busy for this machine. A
/// call over either limit waits up to `CALL_WAIT` for one to finish, else gets 503 with
/// `Retry-After`.
pub const PEER_CALLS: usize = 2;
pub const LAN_CALLS: usize = 4;
pub const CALL_WAIT: Duration = Duration::from_secs(10);

/// Whether `ip` is another computer on a private network, which gets the page read-only (sixth
/// audit N5): IPv4 RFC 1918 (10/8, 172.16/12, 192.168/16), the shared range 100.64/10 (carrier
/// NAT, used by some VPNs) and link-local 169.254/16; IPv6 unique local fc00::/7 and link-local
/// fe80::/10 (an IPv4 address in IPv6 form counts as that IPv4 address). Loopback is this
/// machine, not the LAN; any other address (a public one) is refused.
pub fn on_lan(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(v4) => {
            let [a, b, ..] = v4.octets();
            v4.is_private() || v4.is_link_local() || (a == 100 && (64..128).contains(&b))
        }
        IpAddr::V6(v6) => {
            let first = v6.segments()[0];
            first & 0xfe00 == 0xfc00 || first & 0xffc0 == 0xfe80
        }
    }
}

/// Who a peer is: this machine, another computer on a private network, or anyone else.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Peer {
    Local,
    Lan,
    Other,
}

impl Peer {
    fn of(ip: IpAddr) -> Peer {
        if ip.to_canonical().is_loopback() {
            Peer::Local
        } else if on_lan(ip) {
            Peer::Lan
        } else {
            Peer::Other
        }
    }
}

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
/// socket's `connect` sends nothing), when that is a private address (`on_lan`) and not a
/// link-local one. `None` on a machine with no such route, or whose route out has a public
/// address: computers on such a network are not served (sixth audit N5).
pub fn lan_address() -> Option<Ipv4Addr> {
    let s = UdpSocket::bind(("0.0.0.0", 0)).ok()?;
    // TEST-NET-1 (RFC 5737): routed like any outside address, never answered.
    s.connect(("192.0.2.1", 9)).ok()?;
    match s.local_addr().ok()?.ip() {
        IpAddr::V4(ip) if on_lan(IpAddr::V4(ip)) && !ip.is_link_local() => Some(ip),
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
    let bound = server.local_addr().context("the listener has no address")?;
    let url = format!("http://127.0.0.1:{port}/?t={token}");
    let listener = Arc::new(Listener {
        ops: Arc::clone(ops),
        port,
        token,
        machine: crate::desktop::host_name(),
        lan: Arc::default(),
        others: Arc::default(),
        calls: Arc::default(),
    });
    let accept_log = log.clone();
    std::thread::Builder::new()
        .spawn(move || {
            for conn in server.incoming() {
                let Ok(stream) = conn else {
                    // Out of sockets or threads, say: give the system a moment.
                    std::thread::sleep(Duration::from_millis(50));
                    continue;
                };
                let Ok(addr) = stream.peer_addr() else {
                    continue;
                };
                // An IPv4 peer of the dual-stack socket is `::ffff:a.b.c.d`.
                let ip = addr.ip().to_canonical();
                let who = Peer::of(ip);
                // A connection over its limits is closed at once; this machine's are not counted.
                let counted = match who {
                    Peer::Local => None,
                    Peer::Lan => Some(&listener.lan),
                    Peer::Other => Some(&listener.others),
                };
                let Some(slot) = Slot::take(counted, ip) else {
                    continue;
                };
                let listener = Arc::clone(&listener);
                hand_off(std::thread::Builder::new(), &accept_log, move || {
                    listener.serve(stream, ip, who);
                    drop(slot);
                });
            }
        })
        .context("cannot start the page's listener thread")?;
    crate::daemon::write_log(&log, &format!("ui listening on {bound}"));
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

/// Runs `work`, which owns one accepted connection, on a thread `builder` starts. When the
/// system cannot start one, `work` is dropped unrun, which closes the connection and gives its
/// slot back, a line is logged, and the accept loop goes on (sixth audit N8: `thread::spawn`
/// panicked there and ended the accept loop for good). Whether a thread started.
fn hand_off(
    builder: std::thread::Builder,
    log: &Path,
    work: impl FnOnce() + Send + 'static,
) -> bool {
    match builder.spawn(work) {
        Ok(_) => true,
        Err(e) => {
            crate::daemon::write_log(
                log,
                &format!("error: ui: cannot start a thread for a connection ({e}); closed it"),
            );
            false
        }
    }
}

/// Open connections per peer.
type Peers = Arc<Mutex<HashMap<IpAddr, usize>>>;

/// One open connection from another computer, counted until dropped; nothing for this machine.
struct Slot(Option<(Peers, IpAddr)>);

impl Slot {
    /// A slot for a connection from `ip` counted in `peers` (`None`: this machine, not counted),
    /// `None` when `PEER_CONNECTIONS` or `LAN_CONNECTIONS` is reached. A refused peer leaves no
    /// entry behind.
    fn take(peers: Option<&Peers>, ip: IpAddr) -> Option<Slot> {
        let Some(peers) = peers else {
            return Some(Slot(None));
        };
        let mut open = peers.lock().unwrap_or_else(|e| e.into_inner());
        let all: usize = open.values().sum();
        let mine = open.get(&ip).copied().unwrap_or(0);
        if all >= LAN_CONNECTIONS || mine >= PEER_CONNECTIONS {
            return None;
        }
        open.insert(ip, mine + 1);
        Some(Slot(Some((Arc::clone(peers), ip))))
    }
}

/// API calls from other computers being answered, per peer (sixth audit N4).
#[derive(Default)]
struct Calls {
    open: Mutex<HashMap<IpAddr, usize>>,
    freed: Condvar,
}

/// One API call from another computer being answered, counted until dropped.
struct Call(Arc<Calls>, IpAddr);

impl Calls {
    /// A place for a call from `ip` once fewer than `PEER_CALLS` of its calls and fewer than
    /// `LAN_CALLS` in all are being answered, waiting up to `wait` for one; `None` after that.
    fn enter(self: &Arc<Self>, ip: IpAddr, wait: Duration) -> Option<Call> {
        let deadline = Instant::now() + wait;
        let mut open = self.open.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            let all: usize = open.values().sum();
            let mine = open.get(&ip).copied().unwrap_or(0);
            if all < LAN_CALLS && mine < PEER_CALLS {
                open.insert(ip, mine + 1);
                return Some(Call(Arc::clone(self), ip));
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return None;
            }
            open = self
                .freed
                .wait_timeout(open, left)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }
}

impl Drop for Call {
    fn drop(&mut self) {
        let mut open = self.0.open.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(n) = open.get_mut(&self.1) {
            *n -= 1;
            if *n == 0 {
                open.remove(&self.1);
            }
        }
        self.0.freed.notify_all();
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
    /// Open connections from the LAN, and from other peers (answered 403), counted apart so
    /// the others cannot crowd the LAN out.
    lan: Peers,
    others: Peers,
    calls: Arc<Calls>,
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
        if !matches!(version, "HTTP/1.0" | "HTTP/1.1") || method.is_empty() || !url.starts_with('/')
        {
            return bad(stream);
        }
        // A header name is an HTTP token (no space, no control byte, no folded line); a value
        // holds no control byte but tab (sixth audit N7).
        let token = |b: u8| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b);
        let mut headers = Vec::new();
        for line in lines {
            let Some((name, value)) = line.split_once(':') else {
                return bad(stream);
            };
            if name.is_empty()
                || !name.bytes().all(token)
                || value.bytes().any(|b| (b < b' ' && b != b'\t') || b == 0x7f)
            {
                return bad(stream);
            }
            headers.push((
                name.to_string(),
                value.trim_matches([' ', '\t']).to_string(),
            ));
        }
        let Ok(local) = stream.local_addr() else {
            return Err((None, stream));
        };
        // A header that decides something comes once: which of two would count is not guessed.
        let twice = ["Host", "Content-Length", "Origin", "X-Beacon-Token"]
            .iter()
            .any(|h| {
                headers
                    .iter()
                    .filter(|(n, _)| n.eq_ignore_ascii_case(h))
                    .count()
                    > 1
            });
        if twice {
            return bad(stream);
        }
        Ok(Request {
            method: method.to_string(),
            url: url.to_string(),
            headers,
            local: local.ip().to_canonical(),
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
        // Digits only: no sign, no space inside, no list (sixth audit N7).
        let len = match self.header("Content-Length") {
            None => 0,
            Some(v) if !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit()) => v
                .parse::<usize>()
                .map_err(|_| (400, "a malformed Content-Length"))?,
            Some(_) => return Err((400, "a malformed Content-Length")),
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
        503 => "Service Unavailable",
        _ => "",
    }
}

/// Writes one answer with the page's headers, always with a `Content-Length` and
/// `Connection: close`, then closes the connection without resetting it: what the peer still
/// sends (a body that was refused unread) is read and dropped for a moment, so it gets the answer.
fn respond(mut stream: TcpStream, status: u16, kind: &str, body: &str) {
    let _ = stream.set_write_timeout(Some(WRITE_TIME));
    let retry = if status == 503 {
        "Retry-After: 1\r\n"
    } else {
        ""
    };
    let head = format!(
        "HTTP/1.1 {status} {}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\n{retry}\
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
    /// Answers the one request of a connection from `ip`; a peer neither on this machine nor on
    /// a private network gets 403 without its request being looked at (sixth audit N5).
    fn serve(&self, stream: TcpStream, ip: IpAddr, who: Peer) {
        if who == Peer::Other {
            let (status, kind, body) = refuse(
                403,
                "the page answers this machine and computers on a private network only",
            );
            respond(stream, status, kind, &body);
            return;
        }
        let (stream, (status, kind, body)) = match Request::read(stream) {
            Ok(mut req) => {
                let answer = self.answer(&mut req, ip, who == Peer::Lan);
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
            let mut v = vec![match local {
                IpAddr::V4(ip) => ip.to_string(),
                IpAddr::V6(ip) => format!("[{ip}]"),
            }];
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

    /// Status, content type and body for one request from `ip`. `read_only`: the peer is another
    /// computer.
    fn answer(
        &self,
        req: &mut Request,
        ip: IpAddr,
        read_only: bool,
    ) -> (u16, &'static str, String) {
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
                    let call = read_only.then(|| self.calls.enter(ip, CALL_WAIT));
                    if let Some(None) = call {
                        return refuse(
                            503,
                            "the daemon is answering other calls from the LAN; try again",
                        );
                    }
                    let (status, v) = self.call(method, &body, read_only);
                    drop(call);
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
            Ok(mut result) => {
                if read_only {
                    strip_source(&mut result);
                }
                (200, json!({"ok": true, "result": result}))
            }
            Err(e) if e.is::<Refused>() => (403, json!({"ok": false, "error": e.to_string()})),
            Err(e) => (200, json!({"ok": false, "error": format!("{e:#}")})),
        }
    }
}

/// Takes the source text out of an answer for another computer (sixth audit N1), by field name
/// wherever it sits in the answer, so a field of one of these names added to any method later is
/// covered too: a `signature` becomes `kind name` (`kind Class.name` for a method), a `doc`
/// nothing, and a `pointer` line `path:start-end  name  [hash7]`, without the signature and the
/// `# doc` a pointer line carries. A signature holds a constant's value or a default argument.
pub fn strip_source(v: &mut Value) {
    match v {
        Value::Array(items) => items.iter_mut().for_each(strip_source),
        Value::Object(m) => {
            let text = |k: &str| m.get(k).and_then(Value::as_str).map(str::to_string);
            let label = match (text("name"), text("parent")) {
                (Some(n), Some(p)) => Some(format!("{p}.{n}")),
                (n, _) => n,
            };
            let kind = text("kind");
            for (key, field) in m.iter_mut() {
                match key.as_str() {
                    "signature" if !field.is_null() => {
                        *field = match (&kind, &label) {
                            (Some(k), Some(l)) => json!(format!("{k} {l}")),
                            _ => Value::Null,
                        };
                    }
                    "doc" if !field.is_null() => *field = Value::Null,
                    "pointer" if !field.is_null() => {
                        let line = field.as_str().unwrap_or_default();
                        *field = json!(bare_pointer(line, label.as_deref()));
                    }
                    _ => strip_source(field),
                }
            }
        }
        _ => {}
    }
}

/// A pointer line as `path:start-end  label  [hash7]`; a line that is not a pointer (a file's
/// own node: its path) keeps only what comes before its first double space.
fn bare_pointer(line: &str, label: Option<&str>) -> String {
    let Ok(p) = crate::pointer::parse(line) else {
        return line.split("  ").next().unwrap_or_default().to_string();
    };
    let mut out = format!("{}:{}-{}", p.path, p.start, p.end);
    if let Some(l) = label {
        out.push_str("  ");
        out.push_str(l);
    }
    if let Some(h) = p.hash {
        out.push_str(&format!("  [{}]", &h[..h.len().min(7)]));
    }
    out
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

#[cfg(test)]
mod tests {
    use super::*;

    /// N8 (sixth audit): a peer refused at the total cap leaves no entry behind.
    #[test]
    fn n8_a_peer_refused_at_the_cap_leaves_no_entry() {
        let peers: Peers = Arc::default();
        let ip = |n: u8| IpAddr::from([10, 0, 0, n]);
        let per = LAN_CONNECTIONS / PEER_CONNECTIONS;
        let held: Vec<Slot> = (0..per as u8)
            .flat_map(|n| (0..PEER_CONNECTIONS).map(move |_| ip(n)))
            .map(|a| Slot::take(Some(&peers), a).unwrap())
            .collect();
        assert!(Slot::take(Some(&peers), ip(200)).is_none());
        assert!(!peers.lock().unwrap().contains_key(&ip(200)));
        drop(held);
        assert!(peers.lock().unwrap().is_empty());
    }

    /// N8 (sixth audit): when no thread can be started for a connection, the connection is
    /// closed, its slot given back and a line logged, and the caller goes on.
    #[test]
    fn n8_a_failed_thread_start_closes_that_connection_and_logs() {
        let dir = std::env::temp_dir().join(format!("beacon-ui-n8-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let log = dir.join("daemon.log");
        let server = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let mut client = TcpStream::connect(server.local_addr().unwrap()).unwrap();
        let (stream, _) = server.accept().unwrap();
        let peers: Peers = Arc::default();
        let slot = Slot::take(Some(&peers), IpAddr::from([10, 0, 0, 1])).unwrap();
        // A stack no system can reserve: the thread cannot start.
        let builder = std::thread::Builder::new().stack_size(1 << 60);
        let started = hand_off(builder, &log, move || {
            drop((stream, slot));
            unreachable!("the thread started");
        });
        assert!(!started);
        assert!(peers.lock().unwrap().is_empty(), "the slot was kept");
        client
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut buf = [0u8; 8];
        assert!(
            matches!(client.read(&mut buf), Ok(0) | Err(_)),
            "still open"
        );
        let text = std::fs::read_to_string(&log).unwrap();
        assert!(
            text.contains("error: ui: cannot start a thread for a connection"),
            "{text}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// N4 (sixth audit): at most `PEER_CALLS` calls of one peer and `LAN_CALLS` in all are
    /// answered at once; one more waits for a place and gives up after its wait.
    #[test]
    fn n4_lan_calls_wait_for_a_place() {
        let calls: Arc<Calls> = Arc::default();
        let a = IpAddr::from([10, 0, 0, 1]);
        let short = Duration::from_millis(50);
        let mine: Vec<Call> = (0..PEER_CALLS)
            .map(|_| calls.enter(a, short).unwrap())
            .collect();
        assert!(calls.enter(a, short).is_none(), "one peer over PEER_CALLS");
        let others: Vec<Call> = (PEER_CALLS..LAN_CALLS)
            .map(|n| {
                calls
                    .enter(IpAddr::from([10, 0, 1, n as u8]), short)
                    .unwrap()
            })
            .collect();
        assert!(
            calls.enter(IpAddr::from([10, 0, 2, 1]), short).is_none(),
            "over LAN_CALLS"
        );
        // A waiting call gets the place a finished one gives back.
        let waiter = {
            let calls = Arc::clone(&calls);
            std::thread::spawn(move || calls.enter(a, Duration::from_secs(10)).is_some())
        };
        std::thread::sleep(Duration::from_millis(100));
        drop(mine);
        assert!(waiter.join().unwrap());
        drop(others);
        assert!(calls.open.lock().unwrap().is_empty());
    }
}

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
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

const INDEX: &str = include_str!("../assets/ui/index.html");
const CSS: &str = include_str!("../assets/ui/app.css");
const JS: &str = include_str!("../assets/ui/app.js");
const GRAPH_JS: &str = include_str!("../assets/ui/graph.js");
const FAVICON: &str = include_str!("../assets/ui/favicon.svg");
const GRAPH3D_JS: &str = include_str!("../assets/ui/graph3d.js");
const BOARD_JS: &str = include_str!("../assets/ui/board.js");

/// The page's fonts, served at `/fonts/<name>` (decision 0054): IBM Plex Sans and Plex Mono,
/// Latin, weights 400, 500 and 600, as woff2; their licence (the SIL OFL) lies beside them in
/// `assets/ui/fonts/`.
const FONTS: [(&str, &[u8]); 6] = [
    (
        "ibm-plex-sans-latin-400-normal.woff2",
        include_bytes!("../assets/ui/fonts/ibm-plex-sans-latin-400-normal.woff2"),
    ),
    (
        "ibm-plex-sans-latin-500-normal.woff2",
        include_bytes!("../assets/ui/fonts/ibm-plex-sans-latin-500-normal.woff2"),
    ),
    (
        "ibm-plex-sans-latin-600-normal.woff2",
        include_bytes!("../assets/ui/fonts/ibm-plex-sans-latin-600-normal.woff2"),
    ),
    (
        "ibm-plex-mono-latin-400-normal.woff2",
        include_bytes!("../assets/ui/fonts/ibm-plex-mono-latin-400-normal.woff2"),
    ),
    (
        "ibm-plex-mono-latin-500-normal.woff2",
        include_bytes!("../assets/ui/fonts/ibm-plex-mono-latin-500-normal.woff2"),
    ),
    (
        "ibm-plex-mono-latin-600-normal.woff2",
        include_bytes!("../assets/ui/fonts/ibm-plex-mono-latin-600-normal.woff2"),
    ),
];

/// The content type of a font; the one answer the browser may keep (`Cache-Control`), since a
/// font's file never changes under its name.
const WOFF2: &str = "font/woff2";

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
    "stats.savings",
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
    "graph.board",
];

/// The API methods only this machine may call: they change something, browse folders
/// (`fs.list`), or both read and change (`repo.exclude`, `repo.unlisted`, `repo.read_gate`;
/// `repo.list` gives the unlisted policy and the read gate's switch to the LAN), or read what
/// sessions did (`stats.recent`, `stats.heat`: a handoff's text, decision 0081). Not used to decide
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
    "repo.read_gate",
    "stats.recent",
    "stats.heat",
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
    PRIVATE.iter().any(|&p| in_prefix(ip, p))
}

/// The private ranges `on_lan` counts, as (network, prefix length).
const PRIVATE: [(IpAddr, u8); 7] = [
    (IpAddr::V4(Ipv4Addr::new(10, 0, 0, 0)), 8),
    (IpAddr::V4(Ipv4Addr::new(172, 16, 0, 0)), 12),
    (IpAddr::V4(Ipv4Addr::new(192, 168, 0, 0)), 16),
    (IpAddr::V4(Ipv4Addr::new(100, 64, 0, 0)), 10),
    (IpAddr::V4(Ipv4Addr::new(169, 254, 0, 0)), 16),
    (IpAddr::V6(Ipv6Addr::new(0xfc00, 0, 0, 0, 0, 0, 0, 0)), 7),
    LINK_LOCAL6,
];

/// IPv6 link-local addresses, `fe80::/10`.
const LINK_LOCAL6: (IpAddr, u8) = (IpAddr::V6(Ipv6Addr::new(0xfe80, 0, 0, 0, 0, 0, 0, 0)), 10);

/// Whether `ip` is inside `net/len`, both of one family (an IPv4 address in IPv6 form counts as
/// that IPv4 address).
pub fn in_prefix(ip: IpAddr, (net, len): (IpAddr, u8)) -> bool {
    let same = |a: u128, b: u128, width: u32| {
        let len = u32::from(len);
        len <= width && (len == 0 || (a ^ b) >> (width - len) == 0)
    };
    match (ip.to_canonical(), net.to_canonical()) {
        (IpAddr::V4(a), IpAddr::V4(n)) => same(u32::from(a).into(), u32::from(n).into(), 32),
        (IpAddr::V6(a), IpAddr::V6(n)) => same(a.to_bits(), n.to_bits(), 128),
        _ => false,
    }
}

/// The prefixes of this machine's own addresses (`desktop::interface_prefixes`, as (address,
/// on-link prefix length)) whose neighbours count as the LAN (second look W4): an IPv4 subnet of
/// at least /16 and an IPv6 prefix of at least /64 (a home or office link's own; a shorter one,
/// such as Teredo's /32 or a provider's, would hold strangers), not loopback, not Teredo
/// (`2001::/32`, whose /64 is shared by every client of one server).
pub fn on_link_prefixes(own: &[(IpAddr, u8)]) -> impl Iterator<Item = (IpAddr, u8)> + '_ {
    own.iter()
        .copied()
        .filter(|&(a, len)| match a.to_canonical() {
            IpAddr::V4(v4) => (16..=32).contains(&len) && !v4.is_loopback() && !v4.is_unspecified(),
            IpAddr::V6(v6) => {
                let teredo = (IpAddr::V6(Ipv6Addr::new(0x2001, 0, 0, 0, 0, 0, 0, 0)), 32);
                (64..=128).contains(&len)
                    && !v6.is_loopback()
                    && !v6.is_unspecified()
                    && !in_prefix(IpAddr::V6(v6), teredo)
            }
        })
}

/// Whether `ip` is a neighbour on one of this machine's own links (`on_link_prefixes`): a
/// public IPv4 address on one of its subnets or a global IPv6 address in one of its on-link
/// prefixes. A peer outside cannot finish a TCP handshake from such an address: the answer is
/// routed onto the link, not to it.
pub fn on_link(ip: IpAddr, own: &[(IpAddr, u8)]) -> bool {
    on_link_prefixes(own).any(|p| in_prefix(ip, p))
}

/// Every range whose addresses count as the LAN: the private ones (`on_lan`) and this machine's
/// on-link prefixes (`on_link`). `beacon doctor` reads firewall rules' remote addresses against
/// them.
pub fn lan_prefixes(own: &[(IpAddr, u8)]) -> Vec<(IpAddr, u8)> {
    PRIVATE
        .iter()
        .copied()
        .chain(on_link_prefixes(own))
        .collect()
}

/// Who a peer is: this machine, another computer on the LAN, or anyone else.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Peer {
    Local,
    Lan,
    Other,
}

impl Peer {
    /// `own`: this machine's interface prefixes, asked for only when the peer is neither
    /// loopback nor private.
    fn of(ip: IpAddr, own: impl FnOnce() -> Prefixes) -> Peer {
        if ip.to_canonical().is_loopback() {
            Peer::Local
        } else if on_lan(ip) || on_link(ip, &own()) {
            Peer::Lan
        } else {
            Peer::Other
        }
    }
}

/// What the per-peer limits count: one computer, as near as the network lets it be told (second
/// look W3). An IPv4 address; for IPv6 its /64, since a computer gives itself any number of
/// addresses there (temporary ones, several at once); for a link-local IPv6 address its
/// interface (every link-local address shares `fe80::/64`, so all the link-local peers of one
/// interface are one).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum PeerKey {
    V4(Ipv4Addr),
    Net(u64),
    Link(u32),
}

impl PeerKey {
    fn of(addr: SocketAddr) -> PeerKey {
        match (addr.ip().to_canonical(), addr) {
            (IpAddr::V4(v4), _) => PeerKey::V4(v4),
            (IpAddr::V6(v6), SocketAddr::V6(a)) if in_prefix(IpAddr::V6(v6), LINK_LOCAL6) => {
                PeerKey::Link(a.scope_id())
            }
            (IpAddr::V6(v6), _) => PeerKey::Net((v6.to_bits() >> 64) as u64),
        }
    }
}

/// How long this machine's interface prefixes are kept before they are read again.
const OWN_PREFIXES_AGE: Duration = Duration::from_secs(30);

/// Addresses with prefix lengths: this machine's (`desktop::interface_prefixes`).
type Prefixes = Vec<(IpAddr, u8)>;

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
        own: Mutex::default(),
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
                let who = Peer::of(ip, || listener.own_prefixes());
                let key = PeerKey::of(addr);
                // A connection over its limits is closed at once; this machine's are not counted.
                let counted = match who {
                    Peer::Local => None,
                    Peer::Lan => Some(&listener.lan),
                    Peer::Other => Some(&listener.others),
                };
                let Some(slot) = Slot::take(counted, key) else {
                    continue;
                };
                let listener = Arc::clone(&listener);
                hand_off(std::thread::Builder::new(), &accept_log, move || {
                    listener.serve(stream, key, who);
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
type Peers = Arc<Mutex<HashMap<PeerKey, usize>>>;

/// One open connection from another computer, counted until dropped; nothing for this machine.
struct Slot(Option<(Peers, PeerKey)>);

impl Slot {
    /// A slot for a connection from `peer` counted in `peers` (`None`: this machine, not
    /// counted), `None` when `PEER_CONNECTIONS` or `LAN_CONNECTIONS` is reached. A refused peer
    /// leaves no entry behind.
    fn take(peers: Option<&Peers>, peer: PeerKey) -> Option<Slot> {
        let Some(peers) = peers else {
            return Some(Slot(None));
        };
        let mut open = peers.lock().unwrap_or_else(|e| e.into_inner());
        let all: usize = open.values().sum();
        let mine = open.get(&peer).copied().unwrap_or(0);
        if all >= LAN_CONNECTIONS || mine >= PEER_CONNECTIONS {
            return None;
        }
        open.insert(peer, mine + 1);
        Some(Slot(Some((Arc::clone(peers), peer))))
    }
}

/// API calls from other computers being answered, per peer (sixth audit N4).
#[derive(Default)]
struct Calls {
    open: Mutex<HashMap<PeerKey, usize>>,
    freed: Condvar,
}

/// One API call from another computer being answered, counted until dropped.
struct Call(Arc<Calls>, PeerKey);

impl Calls {
    /// A place for a call from `peer` once fewer than `PEER_CALLS` of its calls and fewer
    /// than `LAN_CALLS` in all are being answered, waiting up to `wait` for one; `None` after that.
    fn enter(self: &Arc<Self>, peer: PeerKey, wait: Duration) -> Option<Call> {
        let deadline = Instant::now() + wait;
        let mut open = self.open.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            let all: usize = open.values().sum();
            let mine = open.get(&peer).copied().unwrap_or(0);
            if all < LAN_CALLS && mine < PEER_CALLS {
                open.insert(peer, mine + 1);
                return Some(Call(Arc::clone(self), peer));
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
        if let Some((peers, peer)) = &self.0 {
            let mut open = peers.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(n) = open.get_mut(peer) {
                *n -= 1;
                if *n == 0 {
                    open.remove(peer);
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
    /// This machine's interface prefixes and when they were read (`own_prefixes`).
    own: Mutex<Option<(Instant, Prefixes)>>,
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
fn respond(mut stream: TcpStream, status: u16, kind: &str, body: &[u8]) {
    let _ = stream.set_write_timeout(Some(WRITE_TIME));
    let retry = if status == 503 {
        "Retry-After: 1\r\n"
    } else {
        ""
    };
    let cache = if kind == WOFF2 {
        "max-age=604800"
    } else {
        "no-store"
    };
    let head = format!(
        "HTTP/1.1 {status} {}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\n{retry}\
         Connection: close\r\n\
         Content-Security-Policy: default-src 'self'; frame-ancestors 'none'\r\n\
         X-Content-Type-Options: nosniff\r\nReferrer-Policy: no-referrer\r\n\
         Cache-Control: {cache}\r\n\r\n",
        reason(status),
        body.len()
    );
    if stream.write_all(head.as_bytes()).is_err() || stream.write_all(body).is_err() {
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

/// A refusal: Beacon's own fixed text, never anything read from a file (second look W1).
fn refuse(status: u16, msg: &'static str) -> (u16, &'static str, Vec<u8>) {
    (
        status,
        JSON,
        json!({"ok": false, "error": msg}).to_string().into_bytes(),
    )
}

impl Listener {
    /// This machine's interface prefixes for `Peer::of`, read again when older than
    /// `OWN_PREFIXES_AGE` (an address may come and go while the daemon runs).
    fn own_prefixes(&self) -> Prefixes {
        let mut own = self.own.lock().unwrap_or_else(|e| e.into_inner());
        if own
            .as_ref()
            .is_none_or(|(at, _)| at.elapsed() >= OWN_PREFIXES_AGE)
        {
            *own = Some((Instant::now(), crate::desktop::interface_prefixes()));
        }
        own.as_ref().map(|(_, p)| p.clone()).unwrap_or_default()
    }

    /// Answers the one request of a connection from `peer`; a peer neither on this
    /// machine nor on the LAN gets 403 without its request being looked at (sixth audit N5).
    fn serve(&self, stream: TcpStream, peer: PeerKey, who: Peer) {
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
                let answer = self.answer(&mut req, peer, who == Peer::Lan);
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

    /// Status, content type and body for one request from `peer`. `read_only`: the peer is another
    /// computer.
    fn answer(
        &self,
        req: &mut Request,
        peer: PeerKey,
        read_only: bool,
    ) -> (u16, &'static str, Vec<u8>) {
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
                    (200, HTML, INDEX.into())
                } else {
                    (403, HTML, FORBIDDEN_PAGE.into())
                }
            }
            "/app.css" if is_get => (200, "text/css; charset=utf-8", CSS.into()),
            "/app.js" if is_get => (200, "text/javascript; charset=utf-8", JS.into()),
            "/graph.js" if is_get => (200, "text/javascript; charset=utf-8", GRAPH_JS.into()),
            "/favicon.svg" if is_get => (200, "image/svg+xml", FAVICON.into()),
            "/graph3d.js" if is_get => (200, "text/javascript; charset=utf-8", GRAPH3D_JS.into()),
            "/board.js" if is_get => (200, "text/javascript; charset=utf-8", BOARD_JS.into()),
            _ if is_get && path.starts_with("/fonts/") => {
                match FONTS
                    .iter()
                    .find(|(name, _)| path.strip_prefix("/fonts/") == Some(*name))
                {
                    Some((_, bytes)) => (200, WOFF2, bytes.to_vec()),
                    None => refuse(404, "not found"),
                }
            }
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
                    let call = read_only.then(|| self.calls.enter(peer, CALL_WAIT));
                    if let Some(None) = call {
                        return refuse(
                            503,
                            "the daemon is answering other calls from the LAN; try again",
                        );
                    }
                    let (status, v) = self.call(method, &body, read_only);
                    drop(call);
                    (status, JSON, v.to_string().into_bytes())
                }
                _ => refuse(404, "not found"),
            },
        }
    }

    /// `daemon`: version, pid, uptime, home folder, list file and index file size; whether the
    /// asker gets the page read-only, the machine's name, a newer release when the stored check
    /// found one (decision 0057), and for this machine the page's address on the LAN.
    fn daemon(&self, read_only: bool) -> Value {
        let home = self.ops.home();
        let mut v = crate::stats::daemon_info(&self.ops);
        v["list_file"] = json!(crate::registry::file(home).to_string_lossy());
        v["index_bytes"] = json!(std::fs::metadata(home.join("index.db")).map_or(0, |m| m.len()));
        v["read_only"] = json!(read_only);
        v["machine"] = json!(self.machine);
        let stored = crate::update::load(home);
        v["update"] = crate::update::notice(stored.as_ref(), env!("CARGO_PKG_VERSION"));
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
        page_params(&mut params, read_only);
        let repo = params["repo"]
            .as_str()
            .filter(|r| !r.is_empty())
            .map(str::to_string);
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
        if read_only {
            return for_lan(result, repo.as_deref());
        }
        match result {
            Ok(result) => (200, json!({"ok": true, "result": result})),
            Err(e) => (200, json!({"ok": false, "error": format!("{e:#}")})),
        }
    }
}

/// The parameters of a page's API call as the daemon gets them. Paths from the page are
/// absolute; nothing is relative to the daemon's folder. Another computer's search does not look
/// inside names written as literals (W2), and its statistics name no repo Beacon no longer knows
/// (audit 15 U2). What sessions did is this machine's (decision 0081, audit 48 WO-3): for another
/// computer the board neither reads it nor takes a session; only this function sets `activity`.
fn page_params(params: &mut Value, read_only: bool) {
    if let Some(m) = params.as_object_mut() {
        m.remove("cwd");
        m.remove("plain_names");
        m.remove("listed_only");
        m.remove("activity");
        if read_only {
            m.insert("plain_names".to_string(), json!(true));
            m.insert("listed_only".to_string(), json!(true));
            m.remove("session");
            m.insert("activity".to_string(), json!(false));
        }
    }
}

/// The status and answer another computer gets for an API call's `result`: the one way out of
/// the daemon to a LAN peer, success and error alike (second look W1). A result goes through
/// `strip_source`. An error becomes a short text of its kind, never a line of a file: a refusal
/// stays Beacon's own sentence (403); a profile that does not parse (a `profile::ProfileError`
/// anywhere in its chain; the parser quotes the offending line) becomes `the profile of <repo>
/// has an error`, `repo` being the repo the call named; any other error keeps its first line
/// only, so a parser's quoted line and caret are left out. (The other refusals, `refuse`, are
/// `&'static str`.)
fn for_lan(result: Result<Value>, repo: Option<&str>) -> (u16, Value) {
    let error = match result {
        Ok(mut result) => {
            strip_source(&mut result);
            return (200, json!({"ok": true, "result": result}));
        }
        Err(e) if e.is::<Refused>() => {
            return (403, json!({"ok": false, "error": e.to_string()}));
        }
        Err(e) if e.downcast_ref::<crate::profile::ProfileError>().is_some() => match repo {
            Some(repo) => profile_error_text(repo),
            None => format!("a profile has an error; {SEE_IT_THERE}"),
        },
        Err(e) => format!("{e:#}")
            .lines()
            .next()
            .unwrap_or_default()
            .to_string(),
    };
    (200, json!({"ok": false, "error": error}))
}

/// Where a LAN peer is sent for what it is not shown.
const SEE_IT_THERE: &str = "open the page on the machine Beacon runs on to see it";

/// What another computer is told of a profile's error (second look W1).
fn profile_error_text(repo: &str) -> String {
    format!("the profile of {repo} has an error; {SEE_IT_THERE}")
}

/// Takes the source text out of an answer for another computer (sixth audit N1), by field name
/// wherever it sits in the answer, so a field of one of these names added to any method later is
/// covered too: a `signature` becomes `kind name` (`kind Class.name` for a method), a `doc`
/// nothing, and a `pointer` line `path:start-end  name  [hash7]`, without the signature and the
/// `# doc` a pointer line carries. A signature holds a constant's value or a default argument.
///
/// Second look: a symbol's (an object with lines, `start`) `name` or `parent` written as a
/// string literal or a computed key (`graph::computed_name`: `"key"()`, `["key"]()`) becomes
/// `[computed]` (`COMPUTED`), in the signature and pointer built from it too, and its `target`
/// `path:start-end`, which `graph.symbol` resolves to the same symbol by its lines (W2). An
/// object with a `profile_error` (a repo of `repo.list`, a sentence of `stats.overview`'s
/// `attention`) gets `the profile of <name> has an error` there and in its `text`, without the
/// parser's message, which quotes the offending line of the profile (W1).
///
/// Decision 0043, 2026-12-08 (audit 47): a `run` (the test command a test badge of `graph.board`
/// gives, built from the profile's `[tests] command`, which can hold an environment value)
/// becomes null; the test files' paths stay.
///
/// Decision 0081: what sessions did, which `graph.board` lays on its cards (`heat`, `missed`,
/// `edited`), is this machine's only and becomes null; the misses report's `missed_files` is
/// left out (audit 48).
pub fn strip_source(v: &mut Value) {
    match v {
        Value::Array(items) => items.iter_mut().for_each(strip_source),
        Value::Object(m) => {
            let mut hidden = false;
            if m.get("start").is_some_and(Value::is_number) {
                for key in ["name", "parent"] {
                    if let Some(Value::String(s)) = m.get_mut(key)
                        && crate::graph::computed_name(s)
                    {
                        *s = COMPUTED.to_string();
                        hidden = true;
                    }
                }
            }
            if hidden
                && let (Some(start), Some(end)) = (
                    m.get("start").and_then(Value::as_u64),
                    m.get("end").and_then(Value::as_u64),
                )
                && let Some(Value::String(t)) = m.get_mut("target")
            {
                let lines = format!(":{start}-{end}");
                if let Some(at) = t.find(&format!("{lines}#")) {
                    t.truncate(at + lines.len());
                }
            }
            // A card of the board (decision 0080) names its symbol in `label` too.
            if hidden && m.get("label").is_some_and(Value::is_string) {
                let text = |k: &str| m.get(k).and_then(Value::as_str).map(str::to_string);
                let label = match (text("name"), text("parent")) {
                    (Some(n), Some(p)) => format!("{p}.{n}"),
                    (n, _) => n.unwrap_or_default(),
                };
                m.insert("label".to_string(), json!(label));
            }
            if m.get("profile_error").is_some_and(Value::is_string) {
                let name = m.get("name").and_then(Value::as_str).unwrap_or("this repo");
                let said = profile_error_text(name);
                if m.get("text").is_some_and(Value::is_string) {
                    m["text"] = json!(format!("The{}", &said[3..]));
                }
                m["profile_error"] = json!(said);
            }
            let text = |k: &str| m.get(k).and_then(Value::as_str).map(str::to_string);
            let label = match (text("name"), text("parent")) {
                (Some(n), Some(p)) => Some(format!("{p}.{n}")),
                (n, _) => n,
            };
            let kind = text("kind");
            // The misses report's files agents missed are this machine's (decision 0081).
            m.remove("missed_files");
            for (key, field) in m.iter_mut() {
                match key.as_str() {
                    "signature" if !field.is_null() => {
                        *field = match (&kind, &label) {
                            (Some(k), Some(l)) => json!(format!("{k} {l}")),
                            _ => Value::Null,
                        };
                    }
                    "doc" | "run" | "heat" | "missed" | "edited" if !field.is_null() => {
                        *field = Value::Null
                    }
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

/// What another computer gets for a symbol name written as a literal or a computed key (W2).
pub const COMPUTED: &str = "[computed]";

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

    /// The key of a peer at `ip` (no scope).
    fn key(ip: impl Into<IpAddr>) -> PeerKey {
        PeerKey::of(SocketAddr::new(ip.into(), 0))
    }

    /// Decision 0080: a board's symbol card named by a literal gets `[computed]` in its label
    /// too, its doc dropped and its target cut to its lines, for another computer.
    #[test]
    fn a_board_card_named_by_a_literal_is_hidden_in_its_label() {
        let mut card = json!({
            "kind": "symbol", "label": "Keys.\"SECRET\"", "name": "\"SECRET\"", "parent": "Keys",
            "start": 2, "end": 4, "target": "src/a.ts:2-4#Keys.\"SECRET\"", "doc": "SECRET doc",
            "defines": "method",
        });
        strip_source(&mut card);
        assert_eq!(
            card,
            json!({
                "kind": "symbol", "label": "Keys.[computed]", "name": "[computed]",
                "parent": "Keys", "start": 2, "end": 4, "target": "src/a.ts:2-4", "doc": null,
                "defines": "method",
            })
        );
    }

    /// Decision 0043, 2026-12-08 (audit 47): a test command is profile text; the paths stay.
    #[test]
    fn a_test_badges_run_line_is_dropped_and_its_files_kept() {
        let mut card =
            json!({"tests": {"count": 1, "files": ["a.test.ts"], "run": "run: TOKEN=x t"}});
        strip_source(&mut card);
        assert_eq!(
            card,
            json!({"tests": {"count": 1, "files": ["a.test.ts"], "run": null}})
        );
        // A list of commands, as `impact --changed --json` gives one, goes the same way.
        let mut changed = json!({"tests": ["a.test.ts"], "run": ["X=1 cmd a.test.ts"]});
        strip_source(&mut changed);
        assert_eq!(changed, json!({"tests": ["a.test.ts"], "run": null}));
    }

    /// Audit 48 WO-3: another computer's board call carries no session and tells the board to
    /// leave what sessions did out; this machine's cannot set the marker.
    #[test]
    fn a_lan_board_call_reads_no_activity() {
        let mut lan = json!({"repo": "r", "session": "s1", "activity": true, "cwd": "/x"});
        page_params(&mut lan, true);
        assert_eq!(
            lan,
            json!({"repo": "r", "plain_names": true, "listed_only": true, "activity": false})
        );
        let mut local = json!({"repo": "r", "session": "s1", "activity": false});
        page_params(&mut local, false);
        assert_eq!(local, json!({"repo": "r", "session": "s1"}));
    }

    /// Decision 0081: a board card's heat, missed files and a session's edits stay on this
    /// machine.
    #[test]
    fn what_sessions_did_is_dropped_for_the_lan() {
        let mut v = json!({"inside": [{"label": "a.ts", "heat": {"reads": 3, "edits": 1, "step": 3},
            "missed": {"files": 1, "count": 2, "best_rank": null}, "edited": 1}]});
        strip_source(&mut v);
        assert_eq!(
            v,
            json!({"inside": [{"label": "a.ts", "heat": null, "missed": null, "edited": null}]})
        );
        let mut report = json!({"repos": [{"name": "r", "missed_files": [{"path": "a.ts"}]}]});
        strip_source(&mut report);
        assert_eq!(report, json!({"repos": [{"name": "r"}]}));
    }

    /// Audit 46 WO-1: a symbol folded into `N more` carries its name, parent and lines, so its
    /// label is hidden as a card's is.
    #[test]
    fn a_folded_symbol_named_by_a_literal_is_hidden_in_its_label() {
        let mut answer = json!({"folded": [{
            "label": "Keys.\"SECRET\"", "kind": "symbol", "open": null, "path": "src/a.ts",
            "name": "\"SECRET\"", "parent": "Keys", "start": 2, "end": 4,
        }, {"label": "b/", "kind": "folder", "open": {"folder": "b"}, "path": "b/"}]});
        strip_source(&mut answer);
        assert!(!answer.to_string().contains("SECRET"), "{answer}");
        assert_eq!(answer["folded"][0]["label"], json!("Keys.[computed]"));
        assert_eq!(answer["folded"][1]["label"], json!("b/"));
    }

    /// N8 (sixth audit): a peer refused at the total cap leaves no entry behind.
    #[test]
    fn n8_a_peer_refused_at_the_cap_leaves_no_entry() {
        let peers: Peers = Arc::default();
        let ip = |n: u8| key([10, 0, 0, n]);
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
        let slot = Slot::take(Some(&peers), key([10, 0, 0, 1])).unwrap();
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
        let a = key([10, 0, 0, 1]);
        let short = Duration::from_millis(50);
        let mine: Vec<Call> = (0..PEER_CALLS)
            .map(|_| calls.enter(a, short).unwrap())
            .collect();
        assert!(calls.enter(a, short).is_none(), "one peer over PEER_CALLS");
        let others: Vec<Call> = (PEER_CALLS..LAN_CALLS)
            .map(|n| calls.enter(key([10, 0, 1, n as u8]), short).unwrap())
            .collect();
        assert!(
            calls.enter(key([10, 0, 2, 1]), short).is_none(),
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

    /// W3 (sixth audit, second look): the per-peer limits count computers, not addresses. Four
    /// IPv6 addresses of one /64 (one computer's stable, temporary and other addresses) share
    /// one peer's connections and call places; an IPv4 peer in IPv6 form is that IPv4 peer;
    /// link-local peers are counted per interface; another /64 and another IPv4 address are
    /// other peers.
    #[test]
    fn w3_four_addresses_of_one_slash64_share_one_peers_places() {
        let one: Vec<Ipv6Addr> = [
            "fdae:1:2:3::10",
            "fdae:1:2:3::11",
            "fdae:1:2:3:a:b:c:d",
            "fdae:1:2:3:ffff::1",
        ]
        .iter()
        .map(|a| a.parse().unwrap())
        .collect();
        let peers: Peers = Arc::default();
        let held: Vec<Slot> = (0..PEER_CONNECTIONS)
            .map(|i| Slot::take(Some(&peers), key(one[i % 4])).unwrap())
            .collect();
        for a in &one {
            assert!(
                Slot::take(Some(&peers), key(*a)).is_none(),
                "{a} took a 17th"
            );
        }
        let other: Ipv6Addr = "fdae:1:2:4::10".parse().unwrap();
        assert!(Slot::take(Some(&peers), key(other)).is_some());
        drop(held);

        let calls: Arc<Calls> = Arc::default();
        let short = Duration::from_millis(50);
        let mine: Vec<Call> = (0..PEER_CALLS)
            .map(|i| calls.enter(key(one[i]), short).unwrap())
            .collect();
        for a in &one {
            assert!(
                calls.enter(key(*a), short).is_none(),
                "{a} got a call place"
            );
        }
        assert!(calls.enter(key(other), short).is_some());
        drop(mine);

        assert_eq!(
            key("::ffff:10.0.0.7".parse::<IpAddr>().unwrap()),
            key([10, 0, 0, 7])
        );
        assert_ne!(key([10, 0, 0, 7]), key([10, 0, 0, 8]));
        let link = |a: &str, scope: u32| {
            PeerKey::of(SocketAddr::V6(std::net::SocketAddrV6::new(
                a.parse().unwrap(),
                0,
                0,
                scope,
            )))
        };
        assert_eq!(link("fe80::1", 12), link("fe80::abcd:1", 12));
        assert_ne!(link("fe80::1", 12), link("fe80::1", 22));
    }
}

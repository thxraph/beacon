//! `beacon ui`: the daemon's HTTP listener, started on first request, serving the page and
//! `/api/<method>` on top of the same handler the socket uses. Only reachable from this
//! machine and only with the token the page was opened with. See docs/ui.md.

use crate::ops::Ops;
use anyhow::{Context, Result, anyhow, bail};
use serde_json::{Value, json};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tiny_http::{Header, Method, Request, Response, Server};

const INDEX: &str = include_str!("../assets/ui/index.html");
const CSS: &str = include_str!("../assets/ui/app.css");
const JS: &str = include_str!("../assets/ui/app.js");
const GRAPH_JS: &str = include_str!("../assets/ui/graph.js");
const FAVICON: &str = include_str!("../assets/ui/favicon.svg");
const GRAPH3D_JS: &str = include_str!("../assets/ui/graph3d.js");

/// The API methods only the page has, beside the repo, stats and graph methods.
const PAGE_METHODS: [&str; 2] = ["daemon", "fs.list"];

/// The largest request body accepted.
pub const BODY_LIMIT: usize = 64 * 1024;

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

/// A listener on a random free port of `PORTS` (50 tries), else on one the system picks. A
/// port where something answers is skipped: on Windows binding `127.0.0.1` beside another
/// program's `0.0.0.0` on the same port succeeds and would take that program's local traffic.
fn listen_new() -> Result<Server> {
    let span = u32::from(PORTS.end() - PORTS.start()) + 1;
    for _ in 0..50 {
        let n = getrandom::u32().map_err(|e| anyhow!("no random port: {e}"))?;
        let port = PORTS.start() + (n % span) as u16;
        let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
        if std::net::TcpStream::connect_timeout(&addr, std::time::Duration::from_millis(100))
            .is_ok()
        {
            continue;
        }
        if let Ok(server) = Server::http(addr) {
            return Ok(server);
        }
    }
    Server::http("127.0.0.1:0").map_err(|e| anyhow!("cannot listen: {e}"))
}

/// A new token: 32 bytes from the system's random source, in hex.
fn new_token() -> Result<String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|e| anyhow!("no random token: {e}"))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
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
        Some((port, token)) => match Server::http(("127.0.0.1", *port)) {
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
        .server_addr()
        .to_ip()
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
    });
    std::thread::spawn(move || {
        for req in server.incoming_requests() {
            let listener = Arc::clone(&listener);
            std::thread::spawn(move || listener.serve(req));
        }
    });
    crate::daemon::write_log(&log, &format!("ui listening on 127.0.0.1:{port}"));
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

struct Listener {
    ops: Arc<Ops>,
    port: u16,
    token: String,
}

/// Equal strings, compared without stopping at the first difference.
fn same_token(a: &str, b: &str) -> bool {
    a.len() == b.len()
        && a.bytes()
            .zip(b.bytes())
            .fold(0u8, |acc, (x, y)| acc | (x ^ y))
            == 0
}

fn header(name: &str, value: &str) -> Header {
    Header::from_bytes(name.as_bytes(), value.as_bytes()).expect("a valid header")
}

/// The value of the request's header `name`, if it has one.
fn get<'r>(req: &'r Request, name: &'static str) -> Option<&'r str> {
    req.headers()
        .iter()
        .find(|h| h.field.equiv(name))
        .map(|h| h.value.as_str())
}

impl Listener {
    fn serve(&self, mut req: Request) {
        let (status, kind, body) = self.answer(&mut req);
        // Always a Content-Length, never a chunked body.
        let mut resp = Response::from_string(body)
            .with_chunked_threshold(usize::MAX)
            .with_status_code(status)
            .with_header(header("Content-Type", kind));
        for (name, value) in [
            (
                "Content-Security-Policy",
                "default-src 'self'; frame-ancestors 'none'",
            ),
            ("X-Content-Type-Options", "nosniff"),
            ("Referrer-Policy", "no-referrer"),
            ("Cache-Control", "no-store"),
        ] {
            resp.add_header(header(name, value));
        }
        let _ = req.respond(resp);
    }

    /// Status, content type and body for one request.
    fn answer(&self, req: &mut Request) -> (u16, &'static str, String) {
        const HTML: &str = "text/html; charset=utf-8";
        const JSON: &str = "application/json";
        let refuse =
            |status: u16, msg: &str| (status, JSON, json!({"ok": false, "error": msg}).to_string());
        let host = get(req, "Host").unwrap_or_default().to_string();
        let own = [
            format!("127.0.0.1:{}", self.port),
            format!("localhost:{}", self.port),
        ];
        if !own.contains(&host) {
            return refuse(403, "wrong Host header");
        }
        if let Some(origin) = get(req, "Origin")
            && origin != format!("http://{host}")
        {
            return refuse(403, "requests from another origin are refused");
        }
        let url = req.url().to_string();
        let (path, query) = url.split_once('?').unwrap_or((&url, ""));
        let is_get = *req.method() == Method::Get;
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
                Some(method)
                    if crate::repo::is_method(method)
                        || crate::stats::is_method(method)
                        || crate::graph::is_method(method)
                        || PAGE_METHODS.contains(&method) =>
                {
                    if *req.method() != Method::Post {
                        return refuse(405, "API calls must be POST");
                    }
                    let json_type = get(req, "Content-Type")
                        .is_some_and(|t| t.split(';').next().unwrap_or_default().trim() == JSON);
                    if !json_type {
                        return refuse(415, "API calls must be application/json");
                    }
                    if !get(req, "X-Beacon-Token").is_some_and(|t| same_token(t, &self.token)) {
                        return refuse(403, "missing or wrong token; run beacon ui again");
                    }
                    if req.body_length().is_some_and(|n| n > BODY_LIMIT) {
                        return refuse(413, "the request body is too large");
                    }
                    let mut body = Vec::new();
                    let read = req
                        .as_reader()
                        .take(BODY_LIMIT as u64 + 1)
                        .read_to_end(&mut body);
                    if read.is_err() {
                        return refuse(400, "cannot read the request body");
                    }
                    if body.len() > BODY_LIMIT {
                        return refuse(413, "the request body is too large");
                    }
                    (200, JSON, self.call(method, &body).to_string())
                }
                _ => refuse(404, "not found"),
            },
        }
    }

    /// `daemon`: version, pid, uptime, home folder, list file and index file size.
    fn daemon(&self) -> Value {
        let home = self.ops.home();
        let mut v = crate::stats::daemon_info(&self.ops);
        v["list_file"] = json!(crate::registry::file(home).to_string_lossy());
        v["index_bytes"] = json!(std::fs::metadata(home.join("index.db")).map_or(0, |m| m.len()));
        v
    }

    /// Runs one API method through the daemon's handler.
    fn call(&self, method: &str, body: &[u8]) -> Value {
        let params: Value = if body.iter().all(u8::is_ascii_whitespace) {
            json!({})
        } else {
            match serde_json::from_slice(body) {
                Ok(v @ Value::Object(_)) => v,
                _ => return json!({"ok": false, "error": "the body must be a JSON object"}),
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
            .call(method, || match method {
                "daemon" => Ok(self.daemon()),
                "fs.list" => fs_list(params["path"].as_str().filter(|p| !p.is_empty())),
                _ => self.ops.handle(method, params),
            })
            .unwrap_or_else(|| Err(anyhow!("the daemon is stopping")));
        match result {
            Ok(result) => json!({"ok": true, "result": result}),
            Err(e) => json!({"ok": false, "error": format!("{e:#}")}),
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

//! The long-running daemon: one per Beacon home, newline-delimited JSON over the local socket.

pub mod spawn;

use anyhow::{Context, Result, bail};
use interprocess::local_socket::Stream;
use interprocess::local_socket::traits::Listener as _;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

/// Size and modification time of an executable; a change means the binary was rebuilt.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExeStamp {
    pub size: u64,
    pub modified_ns: u128,
}

impl ExeStamp {
    pub fn of(exe: &Path) -> Result<ExeStamp> {
        let meta = std::fs::metadata(exe).with_context(|| format!("{}", exe.display()))?;
        let modified = meta.modified()?;
        Ok(ExeStamp {
            size: meta.len(),
            modified_ns: modified
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos(),
        })
    }

    /// The stamp of the running executable.
    pub fn current() -> Result<ExeStamp> {
        ExeStamp::of(&std::env::current_exe()?)
    }
}

type Handler = dyn Fn(&str, Value) -> Result<Value> + Send + Sync;

struct State {
    home: PathBuf,
    log: PathBuf,
    started: Instant,
    stamp: ExeStamp,
    handler: Box<Handler>,
    stopping: AtomicBool,
    in_flight: AtomicUsize,
}

/// Binds the home's socket and serves connections, one thread each, until a `shutdown`
/// request. Methods other than `ping` and `shutdown` go to `handler`.
pub fn run(
    home: &Path,
    handler: impl Fn(&str, Value) -> Result<Value> + Send + Sync + 'static,
) -> Result<()> {
    std::fs::create_dir_all(home).with_context(|| format!("{}", home.display()))?;
    let log = home.join("daemon.log");
    let listener = match crate::ipc::listen(home) {
        Ok(l) => l,
        Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => {
            let msg = format!("a Beacon daemon is already running for {}", home.display());
            write_log(&log, &format!("error: {msg}"));
            bail!(msg);
        }
        Err(e) => {
            write_log(&log, &format!("error: cannot listen: {e}"));
            return Err(e).context("cannot listen on the daemon socket");
        }
    };
    let state = Arc::new(State {
        home: home.to_path_buf(),
        log,
        started: Instant::now(),
        stamp: ExeStamp::current()?,
        handler: Box::new(handler),
        stopping: AtomicBool::new(false),
        in_flight: AtomicUsize::new(0),
    });
    write_log(
        &state.log,
        &format!(
            "start pid {} version {}",
            std::process::id(),
            env!("CARGO_PKG_VERSION")
        ),
    );

    loop {
        let conn = listener.accept();
        if state.stopping.load(Ordering::SeqCst) {
            break;
        }
        match conn {
            Ok(conn) => {
                let state = Arc::clone(&state);
                std::thread::spawn(move || serve(&state, conn));
            }
            Err(e) => {
                write_log(&state.log, &format!("error: accept: {e}"));
                std::thread::sleep(Duration::from_millis(50));
            }
        }
    }
    drop(listener);
    while state.in_flight.load(Ordering::SeqCst) > 0 {
        std::thread::sleep(Duration::from_millis(10));
    }
    write_log(&state.log, &format!("stop pid {}", std::process::id()));
    Ok(())
}

/// Answers one connection's requests in order until the client hangs up.
fn serve(state: &State, conn: Stream) {
    let mut reader = BufReader::new(conn);
    let mut line = String::new();
    loop {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) => return,
            Ok(_) => {}
            Err(e) => {
                write_log(&state.log, &format!("error: read: {e}"));
                return;
            }
        }
        if line.trim().is_empty() {
            continue;
        }
        state.in_flight.fetch_add(1, Ordering::SeqCst);
        let Some((response, shutdown)) = respond(state, &line) else {
            // Stopping: close the connection unanswered, so the client reconnects to the next
            // daemon as it does after any lost connection.
            state.in_flight.fetch_sub(1, Ordering::SeqCst);
            return;
        };
        let mut out = response.to_string();
        out.push('\n');
        let written = reader.get_mut().write_all(out.as_bytes());
        let written = written.and_then(|()| reader.get_mut().flush());
        if shutdown {
            state.stopping.store(true, Ordering::SeqCst);
            // Wake the accept loop so it sees the flag.
            let _ = crate::ipc::connect(&state.home);
        }
        state.in_flight.fetch_sub(1, Ordering::SeqCst);
        if let Err(e) = written {
            write_log(&state.log, &format!("error: write: {e}"));
            return;
        }
    }
}

/// The response to one request line, and whether it asked the daemon to stop; `None` once the
/// daemon is stopping.
fn respond(state: &State, line: &str) -> Option<(Value, bool)> {
    #[derive(Deserialize)]
    struct Request {
        id: Value,
        method: String,
        #[serde(default)]
        params: Value,
    }
    let req: Request = match serde_json::from_str(line) {
        Ok(r) => r,
        Err(e) => {
            return Some((
                error(state, Value::Null, format!("bad request: {e}")),
                false,
            ));
        }
    };
    if state.stopping.load(Ordering::SeqCst) {
        return None;
    }
    let result = match req.method.as_str() {
        "ping" => Ok(json!({
            "pid": std::process::id(),
            "uptime_seconds": state.started.elapsed().as_secs(),
            "exe_stamp": state.stamp,
            "version": env!("CARGO_PKG_VERSION"),
        })),
        "shutdown" => return Some((json!({"id": req.id, "result": {"ok": true}}), true)),
        method => match catch_unwind(AssertUnwindSafe(|| (state.handler)(method, req.params))) {
            Ok(r) => r,
            Err(panic) => {
                let msg = panic
                    .downcast_ref::<&str>()
                    .map(|s| s.to_string())
                    .or_else(|| panic.downcast_ref::<String>().cloned())
                    .unwrap_or_default();
                Err(anyhow::anyhow!("{method} panicked: {msg}"))
            }
        },
    };
    Some(match result {
        Ok(v) => (json!({"id": req.id, "result": v}), false),
        Err(e) => (error(state, req.id, format!("{e:#}")), false),
    })
}

fn error(state: &State, id: Value, msg: String) -> Value {
    write_log(&state.log, &format!("error: {msg}"));
    json!({"id": id, "error": msg})
}

/// Appends one timestamped line to the daemon log; logging failures are ignored.
pub(crate) fn write_log(log: &Path, msg: &str) {
    let t = time::OffsetDateTime::now_utc();
    let line = format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z {msg}\n",
        t.year(),
        u8::from(t.month()),
        t.day(),
        t.hour(),
        t.minute(),
        t.second()
    );
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log)
    {
        let _ = f.write_all(line.as_bytes());
    }
}

//! The long-running daemon: one per Beacon home, newline-delimited JSON over the local socket.

pub mod spawn;

use anyhow::{Context, Result, bail};
use interprocess::local_socket::Stream;
use interprocess::local_socket::traits::Listener as _;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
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

/// Past this size `daemon.log` is renamed to `daemon.log.1`, replacing an older one.
const LOG_LIMIT: u64 = 5 << 20;

/// The longest request line read; a longer one gets an error and the rest of it is dropped.
const LINE_LIMIT: u64 = 4 << 20;

type Handler = dyn Fn(&str, Value) -> Result<Value> + Send + Sync;

/// Counts the requests in progress and refuses new ones once the daemon is stopping. The
/// socket and the page (`ui.rs`) both run their requests through it, so the daemon exits only
/// after both kinds have finished.
#[derive(Default)]
pub struct Gate {
    stopping: AtomicBool,
    in_flight: AtomicUsize,
}

impl Gate {
    /// Runs one request: counted while it runs, `None` once the daemon is stopping, a panic
    /// answered as an error.
    pub fn call(&self, method: &str, f: impl FnOnce() -> Result<Value>) -> Option<Result<Value>> {
        self.in_flight.fetch_add(1, Ordering::SeqCst);
        let result = (!self.stopping.load(Ordering::SeqCst)).then(|| {
            catch_unwind(AssertUnwindSafe(f)).unwrap_or_else(|panic| {
                let msg = panic
                    .downcast_ref::<&str>()
                    .map(|s| s.to_string())
                    .or_else(|| panic.downcast_ref::<String>().cloned())
                    .unwrap_or_default();
                Err(anyhow::anyhow!("{method} panicked: {msg}"))
            })
        });
        self.in_flight.fetch_sub(1, Ordering::SeqCst);
        result
    }

    /// Whether no request is in progress (read, answered or being written back).
    pub fn idle(&self) -> bool {
        self.in_flight.load(Ordering::SeqCst) == 0
    }
}

struct State {
    home: PathBuf,
    log: PathBuf,
    started: Instant,
    stamp: ExeStamp,
    /// The program file it was started from, as it was named then (decision 0053).
    exe: PathBuf,
    handler: Box<Handler>,
    gate: Arc<Gate>,
}

/// Binds the home's socket and serves connections, one thread each, until a `shutdown`
/// request. Methods other than `ping` and `shutdown` go to `handler`, through `gate`.
/// `listening` runs once the socket is bound, before the first connection is accepted, so a
/// daemon that lost the race for the name never runs it.
pub fn run(
    home: &Path,
    gate: Arc<Gate>,
    handler: impl Fn(&str, Value) -> Result<Value> + Send + Sync + 'static,
    listening: impl FnOnce(),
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
        exe: std::env::current_exe()?,
        handler: Box::new(handler),
        gate,
    });
    write_log(
        &state.log,
        &format!(
            "start pid {} version {}",
            std::process::id(),
            env!("CARGO_PKG_VERSION")
        ),
    );
    crate::index::log_panics_to(state.log.clone());
    listening();

    loop {
        let conn = listener.accept();
        if state.gate.stopping.load(Ordering::SeqCst) {
            break;
        }
        match conn {
            Ok(conn) => {
                // Another user's connection is closed unanswered (S3, fourth audit).
                if let Err(who) = crate::ipc::check_peer(&conn) {
                    write_log(&state.log, &format!("refused a connection {who}"));
                    continue;
                }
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
    while state.gate.in_flight.load(Ordering::SeqCst) > 0 {
        std::thread::sleep(Duration::from_millis(10));
    }
    write_log(&state.log, &format!("stop pid {}", std::process::id()));
    Ok(())
}

/// Answers one connection's requests in order until the client hangs up.
fn serve(state: &State, conn: Stream) {
    let mut reader = BufReader::new(conn);
    let mut buf = Vec::new();
    loop {
        buf.clear();
        match (&mut reader)
            .take(LINE_LIMIT + 1)
            .read_until(b'\n', &mut buf)
        {
            Ok(0) => return,
            Ok(_) => {}
            Err(e) => {
                write_log(&state.log, &format!("error: read: {e}"));
                return;
            }
        }
        let line = if buf.len() as u64 > LINE_LIMIT && buf.last() != Some(&b'\n') {
            if let Err(e) = reader.skip_until(b'\n') {
                write_log(&state.log, &format!("error: read: {e}"));
                return;
            }
            Err(format!(
                "bad request: the line is longer than {LINE_LIMIT} bytes"
            ))
        } else {
            std::str::from_utf8(&buf).map_err(|e| format!("bad request: not UTF-8 ({e})"))
        };
        if line.as_ref().is_ok_and(|l| l.trim().is_empty()) {
            continue;
        }
        // Counted until the answer is written, so the process does not exit before it.
        state.gate.in_flight.fetch_add(1, Ordering::SeqCst);
        let answer = match line {
            Ok(line) => respond(state, line),
            Err(msg) => Some((error(state, Value::Null, msg), false)),
        };
        let Some((response, shutdown)) = answer else {
            // Stopping: close the connection unanswered, so the client reconnects to the next
            // daemon as it does after any lost connection.
            state.gate.in_flight.fetch_sub(1, Ordering::SeqCst);
            return;
        };
        let mut out = response.to_string();
        out.push('\n');
        let written = reader.get_mut().write_all(out.as_bytes());
        let written = written.and_then(|()| reader.get_mut().flush());
        if shutdown {
            state.gate.stopping.store(true, Ordering::SeqCst);
            // Wake the accept loop so it sees the flag.
            let _ = crate::ipc::connect(&state.home);
        }
        state.gate.in_flight.fetch_sub(1, Ordering::SeqCst);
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
    let Request { id, method, params } = req;
    if method == "shutdown" {
        let stopping = state.gate.stopping.load(Ordering::SeqCst);
        return (!stopping).then(|| (json!({"id": id, "result": {"ok": true}}), true));
    }
    let result = state.gate.call(&method, || match method.as_str() {
        "ping" => Ok(json!({
            "pid": std::process::id(),
            "uptime_seconds": state.started.elapsed().as_secs(),
            "exe_stamp": state.stamp,
            "exe": state.exe.to_string_lossy(),
            "version": env!("CARGO_PKG_VERSION"),
        })),
        method => (state.handler)(method, params),
    })?;
    Some(match result {
        Ok(v) => (json!({"id": id, "result": v}), false),
        Err(e) => (error(state, id, format!("{e:#}")), false),
    })
}

fn error(state: &State, id: Value, msg: String) -> Value {
    write_log(&state.log, &format!("error: {msg}"));
    json!({"id": id, "error": msg})
}

/// Appends one timestamped line to the daemon log, first moving a log past `LOG_LIMIT` to
/// `<log>.1`; logging failures are ignored.
pub fn write_log(log: &Path, msg: &str) {
    if std::fs::metadata(log).is_ok_and(|m| m.len() > LOG_LIMIT) {
        let mut old = log.as_os_str().to_owned();
        old.push(".1");
        let _ = std::fs::rename(log, old);
    }
    let line = format!(
        "{}Z {msg}\n",
        crate::report::ymd_hms(time::OffsetDateTime::now_utc(), 'T')
    );
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log)
    {
        let _ = f.write_all(line.as_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_gate_answers_a_panic_and_refuses_once_stopping() {
        let gate = Gate::default();
        let err = gate
            .call("boom", || panic!("blew up"))
            .unwrap()
            .unwrap_err();
        assert_eq!(err.to_string(), "boom panicked: blew up");
        gate.stopping.store(true, Ordering::SeqCst);
        assert!(gate.call("echo", || Ok(Value::Null)).is_none());
        assert_eq!(gate.in_flight.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn a_log_past_its_limit_is_moved_aside_and_started_anew() {
        let dir = std::env::temp_dir().join(format!("beacon-log-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let log = dir.join("daemon.log");
        std::fs::write(dir.join("daemon.log.1"), "older\n").unwrap();
        std::fs::write(&log, vec![b'x'; LOG_LIMIT as usize + 1]).unwrap();
        write_log(&log, "next");
        let old = std::fs::metadata(dir.join("daemon.log.1")).unwrap().len();
        assert_eq!(old, LOG_LIMIT + 1);
        let new = std::fs::read_to_string(&log).unwrap();
        // `YYYY-MM-DDTHH:MM:SSZ next`, as before `report::ymd_hms` wrote it (second look K3).
        assert!(new.len() == 26 && new.ends_with("Z next\n"), "{new}");
        assert!(new.bytes().take(19).enumerate().all(|(i, c)| match i {
            4 | 7 => c == b'-',
            10 => c == b'T',
            13 | 16 => c == b':',
            _ => c.is_ascii_digit(),
        }));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

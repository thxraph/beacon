//! The thin client every session uses to reach its home's daemon.

use crate::daemon::{ExeStamp, spawn};
use anyhow::{Context, Result, bail};
use interprocess::local_socket::Stream;
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

const WAIT: Duration = Duration::from_secs(5);
/// How long a newly spawned daemon may take to listen; a fresh build's first start is slow.
const SPAWN_WAIT: Duration = Duration::from_secs(15);
/// How long a client waits for a daemon it asked to stop, or lost, to finish its requests in
/// progress and exit.
const STOP_WAIT: Duration = Duration::from_secs(15);

/// An error the daemon answered with, as opposed to a failure to reach it.
#[derive(Debug)]
pub struct DaemonError(pub String);

impl std::fmt::Display for DaemonError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for DaemonError {}

pub struct Client {
    conn: BufReader<Stream>,
    next_id: u64,
    /// The daemon's pid, when `connect` learned it.
    pid: Option<u32>,
    /// Whether `connect` started the daemon it reached (none ran, or it replaced an older
    /// build's).
    pub started: bool,
}

/// Whether a daemon started from an executable with `daemon` stamp must be replaced by one
/// started from the executable with `own` stamp.
pub fn needs_restart(daemon: &ExeStamp, own: &ExeStamp) -> bool {
    daemon != own
}

impl Client {
    /// Connects to the home's daemon, starting one from the current executable if none is
    /// running, and replacing it if it runs an older build.
    pub fn connect(home: &Path) -> Result<Client> {
        Client::connect_exe(home, &own_exe()?)
    }

    /// `connect`, with `exe` as the Beacon binary to start and to compare stamps against.
    pub fn connect_exe(home: &Path, exe: &Path) -> Result<Client> {
        std::fs::create_dir_all(home).with_context(|| format!("{}", home.display()))?;
        let own = ExeStamp::of(exe)?;
        let mut client = Client::connect_or_spawn(home, exe)?;
        let ping = client.call("ping", Value::Null)?;
        client.pid = pid_of(&ping);
        let theirs: ExeStamp = serde_json::from_value(ping["exe_stamp"].clone())
            .context("the daemon's ping has no exe_stamp")?;
        if !needs_restart(&theirs, &own) {
            return Ok(client);
        }
        // Another client may be replacing it too; either way, wait for the old process to
        // exit. Its name can be free before that (on Linux as soon as it stops listening),
        // while it still finishes a request and writes the index.
        let _ = client.call("shutdown", Value::Null);
        if !client.wait_for_exit() {
            bail!("the old Beacon daemon for {} did not stop", home.display());
        }
        let mut client = Client::connect_or_spawn(home, exe)?;
        client.pid = pid_of(&client.call("ping", Value::Null)?);
        Ok(client)
    }

    /// Drops the connection and waits, up to 15 seconds, for the daemon `connect` reached to
    /// exit; false if it still runs. Called once it stopped or is stopping, so a reconnect does
    /// not start a second daemon beside one still finishing its requests.
    pub fn wait_for_exit(self) -> bool {
        self.pid.is_none_or(process_exited)
    }

    /// Connects only if a daemon is running; never starts one.
    pub fn connect_existing(home: &Path) -> Result<Option<Client>> {
        Ok(crate::ipc::connect(home).ok().map(Client::new))
    }

    fn connect_or_spawn(home: &Path, exe: &Path) -> Result<Client> {
        if let Ok(conn) = crate::ipc::connect(home) {
            return Ok(Client::new(conn));
        }
        let spawned = spawn::spawn_detached(home, exe)?;
        let deadline = Instant::now() + SPAWN_WAIT;
        let mut client = loop {
            match crate::ipc::connect(home) {
                Ok(conn) => break Client::new(conn),
                Err(e) if Instant::now() > deadline => {
                    return Err(e).with_context(|| {
                        format!(
                            "the Beacon daemon for {} did not start (see daemon.log there)",
                            home.display()
                        )
                    });
                }
                Err(_) => std::thread::sleep(Duration::from_millis(20)),
            }
        };
        // If another client's daemon won the race, wait for ours to give up, so it cannot
        // bind later (after that one stopped) and run with nobody knowing.
        let pid = client.call("ping", Value::Null)?["pid"].as_u64();
        client.started = pid == Some(u64::from(spawned));
        if !client.started {
            let deadline = Instant::now() + WAIT;
            while spawn::is_alive(spawned) && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        Ok(client)
    }

    fn new(conn: Stream) -> Client {
        Client {
            conn: BufReader::new(conn),
            next_id: 1,
            pid: None,
            started: false,
        }
    }

    /// Sends one request and waits for its response.
    pub fn call(&mut self, method: &str, params: Value) -> Result<Value> {
        let id = self.next_id;
        self.next_id += 1;
        let mut line = json!({"id": id, "method": method, "params": params}).to_string();
        line.push('\n');
        let conn = self.conn.get_mut();
        conn.write_all(line.as_bytes())?;
        conn.flush()?;
        line.clear();
        if self.conn.read_line(&mut line)? == 0 {
            bail!("the Beacon daemon closed the connection");
        }
        let mut resp: Value = serde_json::from_str(&line).context("bad response")?;
        if resp["id"] != json!(id) {
            bail!("response id {} does not match request {id}", resp["id"]);
        }
        if let Some(e) = resp.get("error") {
            return Err(DaemonError(e.as_str().unwrap_or_default().to_string()).into());
        }
        Ok(resp["result"].take())
    }
}

/// Waits up to 15 seconds for the process `pid` to exit; false if it still runs.
pub fn process_exited(pid: u32) -> bool {
    let deadline = Instant::now() + STOP_WAIT;
    while spawn::is_alive(pid) {
        if Instant::now() > deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    true
}

/// The running executable's path, read on the first call. A long-lived process (the MCP
/// server) calls it at start: after an upgrade unlinks the file on Linux, `current_exe` names
/// the deleted file, while the path read before holds the new build. Its stamp is read afresh
/// on each connect, so such a process keeps the new build's daemon instead of replacing it.
pub fn own_exe() -> Result<PathBuf> {
    static EXE: OnceLock<Result<PathBuf, String>> = OnceLock::new();
    EXE.get_or_init(|| std::env::current_exe().map_err(|e| e.to_string()))
        .clone()
        .map_err(anyhow::Error::msg)
}

fn pid_of(ping: &Value) -> Option<u32> {
    ping["pid"].as_u64().map(|p| p as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restart_only_when_the_stamp_differs() {
        let a = ExeStamp {
            size: 10,
            modified_ns: 5,
        };
        assert!(!needs_restart(&a, &a.clone()));
        let newer = ExeStamp {
            modified_ns: 6,
            ..a.clone()
        };
        assert!(needs_restart(&a, &newer));
        let bigger = ExeStamp {
            size: 11,
            ..a.clone()
        };
        assert!(needs_restart(&a, &bigger));
    }
}

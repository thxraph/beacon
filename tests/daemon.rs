//! Daemon lifecycle and client tests. Each test uses its own Beacon home and stops every
//! daemon it started in a guard, so none outlives the test even when an assertion fails.

mod common;

use beacon::client::Client;
use beacon::daemon::spawn::is_alive;
use common::exe;
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::{Arc, Barrier, OnceLock, mpsc};
use std::time::{Duration, Instant};

fn fresh_home(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("beacon-daemon-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Polls until `done` holds or five seconds pass.
fn wait_for(mut done: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if done() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    done()
}

fn pid_of(client: &mut Client) -> u32 {
    let ping = client.call("ping", Value::Null).unwrap();
    ping["pid"].as_u64().unwrap() as u32
}

/// Stops the home's daemon, if any, and waits for its process to exit.
fn stop(home: &Path) {
    let Ok(Some(mut c)) = Client::connect_existing(home) else {
        return;
    };
    let Ok(ping) = c.call("ping", Value::Null) else {
        return;
    };
    let _ = c.call("shutdown", Value::Null);
    if let Some(pid) = ping["pid"].as_u64() {
        let pid = pid as u32;
        if pid != std::process::id() {
            let gone = wait_for(|| !is_alive(pid));
            // A second panic while the test unwinds would abort the binary and leave the
            // other tests' daemons running.
            assert!(
                gone || std::thread::panicking(),
                "daemon {pid} did not exit"
            );
        }
    }
}

/// Stops the home's daemon when dropped, also when the test panicked.
struct Guard(PathBuf);

impl Drop for Guard {
    fn drop(&mut self) {
        stop(&self.0);
    }
}

fn beacon(home: &Path, args: &[&str]) -> Output {
    Command::new(exe())
        .args(args)
        .current_dir(home)
        .env("BEACON_HOME", home)
        .output()
        .unwrap()
}

#[test]
fn starts_on_demand_and_is_reused() {
    let home = fresh_home("demand");
    let _guard = Guard(home.clone());
    let pid = pid_of(&mut Client::connect_exe(&home, exe()).unwrap());
    assert_ne!(pid, std::process::id());
    assert!(is_alive(pid));
    let again = pid_of(&mut Client::connect_exe(&home, exe()).unwrap());
    assert_eq!(again, pid);
}

#[test]
fn racing_clients_share_one_daemon() {
    let home = fresh_home("race");
    let _guard = Guard(home.clone());
    let barrier = Arc::new(Barrier::new(8));
    let threads: Vec<_> = (0..8)
        .map(|_| {
            let (home, barrier) = (home.clone(), Arc::clone(&barrier));
            std::thread::spawn(move || {
                barrier.wait();
                pid_of(&mut Client::connect_exe(&home, exe()).unwrap())
            })
        })
        .collect();
    let pids: Vec<u32> = threads.into_iter().map(|t| t.join().unwrap()).collect();
    assert!(pids.iter().all(|p| *p == pids[0]), "{pids:?}");
}

#[test]
fn many_connections_under_load() {
    let home = fresh_home("load");
    let _guard = Guard(home.clone());
    let pid = pid_of(&mut Client::connect_exe(&home, exe()).unwrap());
    let threads: Vec<_> = (0..8)
        .map(|_| {
            let home = home.clone();
            std::thread::spawn(move || {
                for _ in 0..50 {
                    let mut c = Client::connect_existing(&home).unwrap().unwrap();
                    assert_eq!(pid_of(&mut c), pid);
                }
            })
        })
        .collect();
    for t in threads {
        t.join().unwrap();
    }
}

#[test]
fn shutdown_stops_the_process_and_the_next_connect_starts_another() {
    let home = fresh_home("shutdown");
    let _guard = Guard(home.clone());
    let mut c = Client::connect_exe(&home, exe()).unwrap();
    let pid = pid_of(&mut c);
    assert_eq!(
        c.call("shutdown", Value::Null).unwrap(),
        json!({"ok": true})
    );
    assert!(wait_for(|| !is_alive(pid)), "daemon {pid} did not exit");
    let next = pid_of(&mut Client::connect_exe(&home, exe()).unwrap());
    assert_ne!(next, pid);
    let log = std::fs::read_to_string(home.join("daemon.log")).unwrap();
    assert!(log.contains(&format!("start pid {pid}")), "{log}");
    assert!(log.contains(&format!("stop pid {pid}")), "{log}");
}

#[test]
fn a_second_daemon_for_the_same_home_refuses_to_start() {
    let home = fresh_home("single");
    let _guard = Guard(home.clone());
    Client::connect_exe(&home, exe()).unwrap();
    let mut child = Command::new(exe())
        .arg("daemon")
        .env("BEACON_HOME", &home)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    if !wait_for(|| child.try_wait().unwrap().is_some()) {
        let _ = child.kill();
        let _ = child.wait();
        panic!("a second daemon kept running");
    }
    let out = child.wait_with_output().unwrap();
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("a Beacon daemon is already running for"),
        "{stderr}"
    );
}

#[test]
fn two_homes_get_two_daemons() {
    let (a, b) = (fresh_home("two-a"), fresh_home("two-b"));
    let (_ga, _gb) = (Guard(a.clone()), Guard(b.clone()));
    assert_ne!(beacon::ipc::socket_name(&a), beacon::ipc::socket_name(&b));
    let pa = pid_of(&mut Client::connect_exe(&a, exe()).unwrap());
    let pb = pid_of(&mut Client::connect_exe(&b, exe()).unwrap());
    assert_ne!(pa, pb);
    stop(&a);
    assert!(!is_alive(pa));
    assert_eq!(
        pid_of(&mut Client::connect_existing(&b).unwrap().unwrap()),
        pb
    );
    stop(&b);
    assert!(!is_alive(pb));
}

/// A daemon running on a thread of this process; shut down and joined when dropped.
struct InProcess {
    home: PathBuf,
    thread: Option<std::thread::JoinHandle<anyhow::Result<()>>>,
}

impl InProcess {
    fn start(name: &str) -> InProcess {
        let home = fresh_home(name);
        let h = home.clone();
        let thread = std::thread::spawn(move || {
            beacon::daemon::run(
                &h,
                Default::default(),
                |method, params| match method {
                    "echo" => Ok(params),
                    "fail" => anyhow::bail!("it failed"),
                    "boom" => panic!("handler blew up"),
                    _ => anyhow::bail!("unknown method {method}"),
                },
                || {},
            )
        });
        assert!(wait_for(|| Client::connect_existing(&home)
            .unwrap()
            .is_some()));
        InProcess {
            home,
            thread: Some(thread),
        }
    }
}

impl Drop for InProcess {
    fn drop(&mut self) {
        stop(&self.home);
        if let Some(t) = self.thread.take() {
            let result = t.join().expect("the daemon thread panicked");
            if !std::thread::panicking() {
                result.unwrap();
            }
        }
    }
}

#[test]
fn handler_results_errors_and_panics() {
    let daemon = InProcess::start("handler");
    let mut c = Client::connect_existing(&daemon.home).unwrap().unwrap();
    let params = json!({"a": [1, 2, "three"]});
    assert_eq!(c.call("echo", params.clone()).unwrap(), params);
    let err = c.call("fail", Value::Null).unwrap_err();
    assert_eq!(err.to_string(), "it failed");
    let err = c.call("boom", Value::Null).unwrap_err();
    assert!(err.to_string().contains("handler blew up"), "{err}");
    assert_eq!(pid_of(&mut c), std::process::id());
    let mut other = Client::connect_existing(&daemon.home).unwrap().unwrap();
    assert_eq!(pid_of(&mut other), std::process::id());
}

#[test]
fn a_malformed_line_gets_an_error_and_the_connection_stays_open() {
    let daemon = InProcess::start("malformed");
    let mut conn = BufReader::new(beacon::ipc::connect(&daemon.home).unwrap());
    let mut exchange = |line: &str| -> Value {
        conn.get_mut().write_all(line.as_bytes()).unwrap();
        let mut out = String::new();
        conn.read_line(&mut out).unwrap();
        serde_json::from_str(&out).unwrap()
    };
    let bad = exchange("this is not json\n");
    assert_eq!(bad["id"], Value::Null);
    assert!(bad["error"].is_string(), "{bad}");
    let two = exchange(
        "{\"id\": 7, \"method\": \"echo\", \"params\": 1}\n{\"id\": 8, \"method\": \"ping\"}\n",
    );
    assert_eq!(two, json!({"id": 7, "result": 1}));
    let mut out = String::new();
    conn.read_line(&mut out).unwrap();
    let ping: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(ping["id"], 8);
    assert_eq!(ping["result"]["version"], env!("CARGO_PKG_VERSION"));
}

#[test]
fn status_reports_the_daemon_and_daemon_stop_stops_it() {
    let home = fresh_home("cli");
    let _guard = Guard(home.clone());
    let last_line = |out: &Output| {
        let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
        stdout.lines().last().unwrap_or_default().to_string()
    };
    // The home folder is outside any git repo, so status fails but still reports the daemon.
    assert_eq!(
        last_line(&beacon(&home, &["status"])),
        "daemon: not running"
    );
    let pid = pid_of(&mut Client::connect_exe(&home, exe()).unwrap());
    let line = last_line(&beacon(&home, &["status"]));
    assert!(
        line.starts_with(&format!("daemon: running (pid {pid}, up ")),
        "{line}"
    );

    let out = beacon(&home, &["daemon", "--stop"]);
    assert_eq!(out.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&out.stdout).contains("stopped"));
    assert!(wait_for(|| !is_alive(pid)), "daemon {pid} did not exit");
    let out = beacon(&home, &["daemon", "--stop"]);
    assert_eq!(out.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&out.stdout).contains("no Beacon daemon"));
    assert_eq!(
        last_line(&beacon(&home, &["status"])),
        "daemon: not running"
    );
}

/// The daemon_client example; cargo builds it and reports where the executable is.
fn daemon_client() -> &'static Path {
    static CLIENT: OnceLock<PathBuf> = OnceLock::new();
    CLIENT.get_or_init(|| {
        let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
        let out = Command::new(cargo)
            .args([
                "build",
                "--example",
                "daemon_client",
                "--message-format=json",
            ])
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .filter_map(|l| serde_json::from_str::<Value>(l).ok())
            .find(|m| m["reason"] == "compiler-artifact" && m["target"]["name"] == "daemon_client")
            .and_then(|m| m["executable"].as_str().map(PathBuf::from))
            .unwrap_or_else(|| panic!("no daemon_client executable: {out:?}"))
    })
}

#[test]
fn a_daemon_started_by_a_short_lived_client_is_detached() {
    let home = fresh_home("detach");
    let _guard = Guard(home.clone());
    let client = daemon_client();
    let (tx, rx) = mpsc::channel();
    let h = home.clone();
    std::thread::spawn(move || {
        let out = Command::new(client)
            .arg(exe())
            .env("BEACON_HOME", &h)
            .stdin(Stdio::null())
            .output();
        let _ = tx.send(out);
    });
    let out = rx
        .recv_timeout(Duration::from_secs(20))
        .expect("capturing the client's output hung")
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let pid: u32 = String::from_utf8_lossy(&out.stdout).trim().parse().unwrap();
    assert!(is_alive(pid));
    assert_eq!(
        pid_of(&mut Client::connect_existing(&home).unwrap().unwrap()),
        pid
    );
}

/// A daemon_client in a new job that refuses breakaway and kills its processes when closed (as
/// a Claude Code session launched by another app is), told to start the home's daemon, with
/// `BEACON_TEST_WMI` set to `wmi` when given. The client stays until the job is closed.
#[cfg(windows)]
struct InJob {
    job: windows_sys::Win32::Foundation::HANDLE,
    helper: std::process::Child,
    stdin: std::process::ChildStdin,
}

/// A new job that refuses breakaway and kills its processes when closed; the caller closes it.
#[cfg(windows)]
fn refusing_job() -> windows_sys::Win32::Foundation::HANDLE {
    use windows_sys::Win32::System::JobObjects::{
        CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JobObjectExtendedLimitInformation, SetInformationJobObject,
    };
    // SAFETY: the job handle is checked and the limits struct outlives the call.
    let job = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
    assert!(!job.is_null());
    let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    let set = unsafe {
        SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            (&raw const limits).cast(),
            size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        )
    };
    assert_ne!(set, 0);
    job
}

#[cfg(windows)]
impl InJob {
    /// The job, and the pid of the daemon the client reached.
    fn start(home: &Path, wmi: Option<&str>) -> (InJob, u32) {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::System::JobObjects::AssignProcessToJobObject;
        // The handle is closed once, in `close`.
        let job = refusing_job();
        let mut cmd = Command::new(daemon_client());
        cmd.arg(exe())
            .arg("--wait")
            .env("BEACON_HOME", home)
            .env_remove("BEACON_TEST_WMI")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped());
        if let Some(wmi) = wmi {
            cmd.env("BEACON_TEST_WMI", wmi);
        }
        let mut helper = cmd.spawn().unwrap();
        assert_ne!(
            unsafe { AssignProcessToJobObject(job, helper.as_raw_handle()) },
            0
        );
        let mut stdin = helper.stdin.take().unwrap();
        stdin.write_all(b"go\n").unwrap();
        let mut line = String::new();
        BufReader::new(helper.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        let Ok(pid) = line.trim().parse() else {
            let _ = helper.kill();
            panic!("the client printed {line:?} and exited {:?}", helper.wait());
        };
        (InJob { job, helper, stdin }, pid)
    }

    /// Closes the job and waits for the client to die with it.
    fn close(mut self) {
        // SAFETY: the handle was made in `start` and is closed once.
        unsafe { windows_sys::Win32::Foundation::CloseHandle(self.job) };
        assert!(
            wait_for(|| self.helper.try_wait().unwrap().is_some()),
            "closing the job did not kill the helper"
        );
        drop(self.stdin);
    }
}

/// A client inside a job that refuses breakaway and kills its processes when closed starts a
/// daemon that outlives the job.
#[cfg(windows)]
#[test]
fn a_daemon_started_inside_a_job_that_refuses_breakaway_outlives_it() {
    let home = fresh_home("job");
    let _guard = Guard(home.clone());
    let (job, pid) = InJob::start(&home, None);
    job.close();
    std::thread::sleep(Duration::from_millis(200));
    assert!(is_alive(pid), "the daemon died with the job");
    let mut client = Client::connect_existing(&home)
        .unwrap()
        .expect("the daemon died with the job");
    assert_eq!(pid_of(&mut client), pid);
}

/// Audit 24 S2: inside a job that refuses breakaway and kills its processes when closed,
/// `beacon run --timeout` runs a command that starts the daemon. The command's own job refuses
/// breakaway too, as the outer job would without it, so the start goes through WMI and the
/// daemon outlives the outer job (decision 0039).
#[cfg(windows)]
#[test]
fn a_daemon_started_under_a_time_limit_inside_a_job_that_refuses_breakaway_outlives_it() {
    use std::os::windows::io::AsRawHandle;
    use std::os::windows::process::CommandExt;
    use windows_sys::Win32::System::JobObjects::AssignProcessToJobObject;
    let home = fresh_home("job-run");
    let _guard = Guard(home.clone());
    let job = refusing_job();
    // The shell waits for a line on stdin, so it is in the job before it starts `beacon run`.
    let mut shell = Command::new("cmd")
        .args(["/d", "/s", "/c"])
        .raw_arg(format!(
            "\"set /p go=& \"{exe}\" run --timeout 600 -- \"{exe}\" stats overview\"",
            exe = exe().display()
        ))
        .current_dir(&home)
        .env("BEACON_HOME", &home)
        .env_remove("BEACON_TEST_WMI")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // SAFETY: both handles are live: the job until it is closed below, the shell's while
    // `shell` is.
    assert_ne!(
        unsafe { AssignProcessToJobObject(job, shell.as_raw_handle()) },
        0
    );
    shell.stdin.take().unwrap().write_all(b"go\n").unwrap();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(shell.wait_with_output());
    });
    let out = rx
        .recv_timeout(Duration::from_secs(60))
        .expect("the run hung")
        .unwrap();
    let pid = pid_of(
        &mut Client::connect_existing(&home)
            .unwrap()
            .unwrap_or_else(|| panic!("no daemon after the run: {out:?}")),
    );
    // SAFETY: the handle was made by `refusing_job` and is closed once.
    unsafe { windows_sys::Win32::Foundation::CloseHandle(job) };
    std::thread::sleep(Duration::from_millis(500));
    assert!(is_alive(pid), "the daemon died with the job: {out:?}");
}

/// S2 and S8 (fourth audit): when WMI fails with an error COM describes (forced by
/// `BEACON_TEST_WMI=fail`, which names a class that does not exist), the client does not crash:
/// it logs the fallback line and starts the daemon inside its job, which then dies with it.
#[cfg(windows)]
#[test]
fn a_failing_wmi_call_falls_back_to_a_daemon_inside_the_job() {
    let home = fresh_home("job-wmi-fail");
    let _guard = Guard(home.clone());
    let (job, pid) = InJob::start(&home, Some("fail"));
    let log = std::fs::read_to_string(home.join("daemon.log")).unwrap();
    assert!(
        log.contains("cannot start the daemon outside the caller's job (")
            && log.contains("); starting it inside"),
        "{log}"
    );
    assert!(is_alive(pid));
    job.close();
    assert!(
        wait_for(|| !is_alive(pid)),
        "the fallback daemon was not inside the job"
    );
}

/// S4 (fourth audit): a WMI call past its time limit (no time at all with
/// `BEACON_TEST_WMI=late`) is given up and the daemon is started inside the job. When the
/// abandoned WMI call starts a second daemon later, the single-instance lock holds: one daemon
/// runs, the other exits "already running", whichever came first.
#[cfg(windows)]
#[test]
fn a_late_wmi_start_after_the_fallback_leaves_one_daemon() {
    let home = fresh_home("job-wmi-late");
    let _guard = Guard(home.clone());
    let (job, pid) = InJob::start(&home, Some("late"));
    let log = || std::fs::read_to_string(home.join("daemon.log")).unwrap_or_default();
    let deadline = Instant::now() + Duration::from_secs(30);
    while !log().contains("already running") && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    let log = log();
    assert!(log.contains("WMI did not answer within"), "{log}");
    assert!(log.contains("a Beacon daemon is already running"), "{log}");
    assert_eq!(log.matches(" start pid ").count(), 1, "{log}");
    let mut client = Client::connect_existing(&home).unwrap().unwrap();
    assert_eq!(pid_of(&mut client), pid);
    drop(client);
    job.close();
}

/// S4 (fourth audit): a start that fails for another reason than a job refusing breakaway, here
/// a missing executable, fails without trying WMI.
#[test]
fn a_missing_executable_fails_without_trying_wmi() {
    let home = fresh_home("missing-exe");
    let exe = home.join("no-such-beacon.exe");
    assert!(beacon::daemon::spawn::spawn_detached(&home, &exe).is_err());
    let log = std::fs::read_to_string(home.join("daemon.log")).unwrap_or_default();
    assert!(!log.contains("outside the caller's job"), "{log}");
}

/// Starts `beacon daemon` for `home` as a child of the test, with `test.sleep` enabled, and
/// waits until it listens.
fn sleepy_daemon(home: &Path) -> std::process::Child {
    let child = Command::new(exe())
        .arg("daemon")
        .current_dir(home)
        .env("BEACON_HOME", home)
        .env("BEACON_TEST_SLEEP", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    assert!(wait_for(|| Client::connect_existing(home)
        .unwrap()
        .is_some()));
    child
}

/// Sends `test.sleep` for `ms` on a connection of its own and returns once the daemon is
/// holding it; the thread ends when the answer (or the end of the connection) arrives.
fn hold(home: &Path, ms: u64) -> std::thread::JoinHandle<()> {
    let mut conn = BufReader::new(beacon::ipc::connect(home).unwrap());
    let line = json!({"id": 1, "method": "test.sleep", "params": {"ms": ms}}).to_string();
    conn.get_mut()
        .write_all(format!("{line}\n").as_bytes())
        .unwrap();
    let thread = std::thread::spawn(move || {
        let mut out = String::new();
        let _ = conn.read_line(&mut out);
    });
    std::thread::sleep(Duration::from_millis(300));
    thread
}

/// B1: while a stopping daemon finishes a request, a new connection gives up within the
/// client's own limit instead of waiting for the request to end.
#[test]
fn a_connect_to_a_stopping_daemon_gives_up_within_its_limit() {
    let home = fresh_home("stopping");
    let _guard = Guard(home.clone());
    let mut daemon = sleepy_daemon(&home);
    let held = hold(&home, 12_000);
    let mut c = Client::connect_existing(&home).unwrap().unwrap();
    c.call("shutdown", Value::Null).unwrap();
    let start = Instant::now();
    let _ = Client::connect_existing(&home);
    let took = start.elapsed();
    held.join().unwrap();
    daemon.wait().unwrap();
    assert!(took < Duration::from_secs(7), "connect took {took:?}");
}

/// B3: a client replacing an older build's daemon starts the new one only after the old
/// process has exited, not as soon as the name is free (on Linux that is when the old one
/// stops listening, while it may still finish a request).
#[test]
fn a_replaced_daemon_has_exited_before_the_new_one_starts() {
    let home = fresh_home("replace");
    let _guard = Guard(home.clone());
    let old_exe = home.join(format!("old-beacon{}", std::env::consts::EXE_SUFFIX));
    std::fs::copy(exe(), &old_exe).unwrap();
    let day_ago = std::time::SystemTime::now() - Duration::from_secs(86_400);
    std::fs::File::options()
        .write(true)
        .open(&old_exe)
        .unwrap()
        .set_modified(day_ago)
        .unwrap();
    let mut old = common::spawn_copy(
        Command::new(&old_exe)
            .arg("daemon")
            .current_dir(&home)
            .env("BEACON_HOME", &home)
            .env("BEACON_TEST_SLEEP", "1")
            // A copy outside `target/` would check GitHub for a newer release (decision 0057).
            .env("BEACON_UPDATE_URL", "off")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null()),
    );
    assert!(wait_for(|| Client::connect_existing(&home)
        .unwrap()
        .is_some()));
    let held = hold(&home, 2000);
    let new = pid_of(&mut Client::connect_exe(&home, exe()).unwrap());
    assert!(
        !is_alive(old.id()),
        "the old daemon still runs beside {new}"
    );
    assert_ne!(new, old.id());
    held.join().unwrap();
    old.wait().unwrap();
}

/// B5: a page request goes through the same gate as a socket request: refused once the daemon
/// is stopping (it would otherwise run while the process exits under it).
#[test]
fn a_page_request_is_refused_while_the_daemon_stops() {
    let home = fresh_home("page-stopping");
    let _guard = Guard(home.clone());
    let mut daemon = sleepy_daemon(&home);
    let mut c = Client::connect_existing(&home).unwrap().unwrap();
    let url = c.call("ui", Value::Null).unwrap()["url"]
        .as_str()
        .unwrap()
        .to_string();
    let (host, token) = url
        .strip_prefix("http://")
        .unwrap()
        .split_once("/?t=")
        .unwrap();
    let post = |method: &str| -> String {
        use std::io::Read;
        let mut s = std::net::TcpStream::connect(host).unwrap();
        let req = format!(
            "POST /api/{method} HTTP/1.1\r\nHost: {host}\r\nContent-Type: application/json\r\n\
             X-Beacon-Token: {token}\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}"
        );
        s.write_all(req.as_bytes()).unwrap();
        let mut out = String::new();
        s.read_to_string(&mut out).unwrap();
        out
    };
    assert!(post("daemon").contains("\"ok\":true"));
    let held = hold(&home, 3000);
    c.call("shutdown", Value::Null).unwrap();
    let answer = post("daemon");
    assert!(answer.contains("the daemon is stopping"), "{answer}");
    held.join().unwrap();
    daemon.wait().unwrap();
}

/// B11: a request line that is not UTF-8, or longer than the cap (4 MiB), gets an error and
/// the connection stays usable for the next line.
#[test]
fn a_line_not_in_utf8_or_too_long_gets_an_error_and_the_connection_stays_open() {
    let daemon = InProcess::start("bytes");
    let mut conn = BufReader::new(beacon::ipc::connect(&daemon.home).unwrap());
    let mut exchange = |bytes: &[u8]| -> Value {
        conn.get_mut().write_all(bytes).unwrap();
        let mut out = String::new();
        conn.read_line(&mut out).unwrap();
        serde_json::from_str(&out).unwrap()
    };
    let bad = exchange(b"{\"id\": 1, \"method\": \"echo\", \"params\": \"\xff\xfe\"}\n");
    assert_eq!(bad["id"], Value::Null, "{bad}");
    assert!(bad["error"].as_str().unwrap().contains("UTF-8"), "{bad}");
    assert_eq!(
        exchange(b"{\"id\": 2, \"method\": \"echo\", \"params\": 2}\n"),
        json!({"id": 2, "result": 2})
    );
    let mut long = b"{\"id\": 3, \"method\": \"echo\", \"params\": \"".to_vec();
    long.resize(5 << 20, b'a');
    long.extend_from_slice(b"\"}\n");
    let too_long = exchange(&long);
    assert_eq!(too_long["id"], Value::Null, "{too_long}");
    assert!(
        too_long["error"].as_str().unwrap().contains("longer"),
        "{too_long}"
    );
    assert_eq!(
        exchange(b"{\"id\": 4, \"method\": \"echo\", \"params\": 4}\n"),
        json!({"id": 4, "result": 4})
    );
}

/// B13: a daemon that cannot start because of a bad `BEACON_REFRESH_MS` says so in its log.
#[test]
fn a_bad_refresh_setting_is_logged() {
    let home = fresh_home("bad-refresh");
    let out = Command::new(exe())
        .arg("daemon")
        .current_dir(&home)
        .env("BEACON_HOME", &home)
        .env("BEACON_REFRESH_MS", "soon")
        .output()
        .unwrap();
    assert!(!out.status.success());
    let log = std::fs::read_to_string(home.join("daemon.log")).unwrap_or_default();
    assert!(log.contains("BEACON_REFRESH_MS"), "{log}");
}

/// B13: `beacon daemon --stop` says "stopped" only once the process is gone; it waits for
/// requests in progress to end.
#[test]
fn daemon_stop_returns_once_the_process_is_gone() {
    let home = fresh_home("stop-wait");
    let _guard = Guard(home.clone());
    let mut daemon = sleepy_daemon(&home);
    let pid = daemon.id();
    let held = hold(&home, 2000);
    let out = beacon(&home, &["daemon", "--stop"]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert!(
        String::from_utf8_lossy(&out.stdout).contains("stopped"),
        "{out:?}"
    );
    assert!(
        !is_alive(pid),
        "daemon {pid} still runs after --stop said stopped"
    );
    held.join().unwrap();
    daemon.wait().unwrap();
}

/// S3 (fourth audit): the abstract socket on Linux has no access rules, so any local user can
/// connect; the daemon closes another user's connection unanswered and logs it, and keeps
/// serving its own user. Another uid can only be faked as root (as on linuxbox): one thread
/// switches itself to `nobody` with the raw `setresuid` system call, which, unlike libc's
/// wrapper, changes that thread only. Run as another user, only the same-user half runs.
#[cfg(target_os = "linux")]
#[test]
fn another_users_connection_is_refused() {
    use interprocess::local_socket::traits::Stream as _;
    use interprocess::local_socket::{GenericNamespaced, Stream, ToNsName};

    let home = fresh_home("peer");
    let _guard = Guard(home.clone());
    let mut own = Client::connect_exe(&home, exe()).unwrap();
    let pid = pid_of(&mut own);
    // SAFETY: `geteuid` cannot fail and touches no memory.
    if unsafe { libc::geteuid() } != 0 {
        eprintln!("not root: another uid cannot be faked, only the same user was checked");
        return;
    }
    let name = beacon::ipc::socket_name(&home);
    let answer = std::thread::spawn(move || {
        // SAFETY: the raw system call changes this thread's credentials only.
        let set = unsafe { libc::syscall(libc::SYS_setresuid, 65534, 65534, 65534) };
        assert_eq!(set, 0, "setresuid: {}", std::io::Error::last_os_error());
        let mut conn = Stream::connect(name.to_ns_name::<GenericNamespaced>().unwrap()).unwrap();
        // The daemon may have closed the connection before the request is written.
        let _ = conn.write_all(b"{\"id\":1,\"method\":\"ui\"}\n");
        let mut line = String::new();
        let _ = BufReader::new(conn).read_line(&mut line);
        line
    })
    .join()
    .unwrap();
    assert_eq!(answer, "", "another user got an answer");
    let log = std::fs::read_to_string(home.join("daemon.log")).unwrap();
    assert!(
        log.contains("refused a connection from uid 65534; the daemon runs as uid 0"),
        "{log}"
    );
    assert_eq!(pid_of(&mut own), pid);
}

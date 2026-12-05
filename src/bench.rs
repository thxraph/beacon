use crate::cli::Arm;
use crate::report::{n, pct, percentile, stamp, table};
use crate::transcript::{Filter, Tokens, summarize};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fmt::Write as _;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

pub struct Options {
    pub suite: PathBuf,
    /// Empty runs every task in the suite.
    pub tasks: Vec<String>,
    pub arm: Arm,
    pub runs: u32,
    pub keep: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub repo: PathBuf,
    #[serde(default = "default_agent")]
    pub agent: String,
    #[serde(default)]
    pub path_prepend: Vec<PathBuf>,
    #[serde(default)]
    pub setup: Vec<String>,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub on_args: Vec<String>,
    #[serde(default)]
    pub request_suffix: String,
    #[serde(default = "default_check_dir")]
    pub check_dir: String,
    pub check: String,
    #[serde(default = "default_timeout")]
    pub timeout_minutes: u64,
    pub claude_projects: Option<PathBuf>,
}

fn default_agent() -> String {
    "claude".into()
}

fn default_check_dir() -> String {
    ".".into()
}

fn default_timeout() -> u64 {
    30
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Task {
    pub commit: String,
    pub request: String,
    pub test_files: Vec<String>,
}

/// Transcript figures summed over the main run and its subagents.
#[derive(Debug, Default, Serialize)]
pub struct Figures {
    pub turns: u64,
    pub input: u64,
    pub cache_write: u64,
    pub cache_read: u64,
    pub output: u64,
    /// Category -> tool calls and output bytes.
    pub tools: BTreeMap<String, ToolFigures>,
}

#[derive(Debug, Default, Serialize)]
pub struct ToolFigures {
    pub calls: u64,
    pub bytes: u64,
}

impl Figures {
    fn total_input(&self) -> u64 {
        self.input + self.cache_write + self.cache_read
    }

    fn tool_bytes(&self) -> u64 {
        self.tools.values().map(|t| t.bytes).sum()
    }
}

#[derive(Debug, Serialize)]
struct Outcome {
    task: String,
    arm: &'static str,
    n: u32,
    /// ok, agent_error, timeout, setup_failed or error.
    status: &'static str,
    passed: bool,
    no_transcript: bool,
    figures: Figures,
    cost_usd: Option<f64>,
    /// Wall-clock seconds of the agent run.
    wall_seconds: f64,
    session_id: Option<String>,
    exit_code: Option<i32>,
    errors: Vec<String>,
    /// Claude Code's result object, whole.
    result: Value,
    agent_stderr: String,
    #[serde(skip)]
    patch: String,
    #[serde(skip)]
    check_output: String,
}

struct Suite {
    dir: PathBuf,
    cfg: Config,
    repo: PathBuf,
    projects: PathBuf,
    /// PATH with `path_prepend` in front, when set.
    path: Option<OsString>,
}

/// Runs the suite, writes the results folder and returns the report path and a summary line.
pub fn run(opts: &Options) -> anyhow::Result<(PathBuf, String)> {
    let dir = std::path::absolute(&opts.suite)?;
    let cfg: Config = toml::from_str(&read(&dir.join("bench.toml"))?)
        .map_err(|e| anyhow::anyhow!("bench.toml: {e}"))?;
    let all = task_ids(&dir.join("tasks"))?;
    let ids = if opts.tasks.is_empty() {
        all
    } else {
        for id in &opts.tasks {
            if !all.contains(id) {
                anyhow::bail!("unknown task {id:?}; the suite has: {}", all.join(", "));
            }
        }
        opts.tasks.clone()
    };
    let mut tasks = Vec::new();
    for id in ids {
        let path = dir.join("tasks").join(format!("{id}.toml"));
        let task: Task = toml::from_str(&read(&path)?)
            .map_err(|e| anyhow::anyhow!("{}: {e}", path.display()))?;
        tasks.push((id, task));
    }
    let arms: &[&'static str] = match opts.arm {
        Arm::Off => &["off"],
        Arm::On => &["on"],
        Arm::Both => &["off", "on"],
    };
    if arms.contains(&"on") && cfg.on_args.is_empty() {
        anyhow::bail!("--arm on or both needs on_args in bench.toml");
    }

    let path = if cfg.path_prepend.is_empty() {
        None
    } else {
        let old = std::env::var_os("PATH").unwrap_or_default();
        let parts = cfg
            .path_prepend
            .iter()
            .cloned()
            .chain(std::env::split_paths(&old));
        Some(std::env::join_paths(parts)?)
    };
    let projects = match &cfg.claude_projects {
        Some(p) => dir.join(p),
        None => dirs::home_dir()
            .ok_or_else(|| anyhow::anyhow!("cannot find the home folder"))?
            .join(".claude/projects"),
    };
    let suite = Suite {
        repo: dir.join(&cfg.repo),
        dir,
        cfg,
        projects,
        path,
    };

    let stamp = stamp();
    let out = suite.dir.join("results").join(&stamp);
    std::fs::create_dir_all(suite.dir.join("results"))?;
    std::fs::create_dir(&out)
        .map_err(|e| anyhow::anyhow!("cannot create {}: {e}", out.display()))?;
    std::fs::create_dir_all(suite.dir.join("work"))?;

    let mut outcomes = Vec::new();
    for n in 1..=opts.runs {
        for (id, task) in &tasks {
            for arm in arms {
                let o = run_one(&suite, id, task, arm, n, opts.keep);
                save(&out, &o)?;
                eprintln!(
                    "{id}-{arm}-{n}: {}{}",
                    o.status,
                    if o.passed { ", passed" } else { ", not passed" }
                );
                outcomes.push(o);
            }
        }
    }

    let report = out.join("report.md");
    std::fs::write(&report, render(&suite.dir, &stamp, arms, &outcomes))?;
    Ok((report, summary(arms, &outcomes)))
}

fn read(path: &Path) -> anyhow::Result<String> {
    std::fs::read_to_string(path)
        .map_err(|e| anyhow::anyhow!("cannot read {}: {e}", path.display()))
}

fn task_ids(dir: &Path) -> anyhow::Result<Vec<String>> {
    let entries = std::fs::read_dir(dir)
        .map_err(|e| anyhow::anyhow!("cannot read {}: {e}", dir.display()))?;
    let mut ids = Vec::new();
    for entry in entries {
        let path = entry?.path();
        if path.is_file() && path.extension().is_some_and(|e| e == "toml") {
            ids.push(path.file_stem().unwrap().to_string_lossy().into_owned());
        }
    }
    ids.sort();
    Ok(ids)
}

fn run_one(s: &Suite, id: &str, task: &Task, arm: &'static str, n: u32, keep: bool) -> Outcome {
    let mut o = Outcome {
        task: id.into(),
        arm,
        n,
        status: "error",
        passed: false,
        no_transcript: false,
        figures: Figures::default(),
        cost_usd: None,
        wall_seconds: 0.0,
        session_id: None,
        exit_code: None,
        errors: Vec::new(),
        result: Value::Null,
        agent_stderr: String::new(),
        patch: String::new(),
        check_output: String::new(),
    };
    let work = s.dir.join("work").join(format!("{id}-{arm}-{n}"));
    if work.exists() {
        o.errors.push(format!(
            "{} already exists; remove it before running this task again",
            work.display()
        ));
        return o;
    }
    let base = format!("{}^", task.commit);
    let work_str = work.to_string_lossy();
    if let Err(e) = git(&s.repo, &["worktree", "add", "--detach", &work_str, &base]) {
        o.errors.push(format!("worktree add: {e}"));
        return o;
    }
    in_worktree(s, task, &work, &mut o);
    if !keep && let Err(e) = remove_worktree(&s.repo, &work) {
        o.errors.push(format!("worktree remove: {e}"));
    }
    o
}

/// `git worktree remove --force`, then, if the folder is still there (deep
/// `node_modules` paths can defeat git on Windows), deletes it and prunes.
fn remove_worktree(repo: &Path, work: &Path) -> anyhow::Result<()> {
    let removed = git(
        repo,
        &["worktree", "remove", "--force", &work.to_string_lossy()],
    );
    if work.exists() {
        let deleted = std::fs::remove_dir_all(work);
        let _ = git(repo, &["worktree", "prune"]);
        if work.exists() {
            anyhow::bail!(
                "{} is still there; git: {}; remove_dir_all: {}",
                work.display(),
                removed.err().map_or("ok".into(), |e| e.to_string()),
                deleted.err().map_or("ok".into(), |e| e.to_string())
            );
        }
    }
    Ok(())
}

/// Steps 2 to 7: setup, agent, figures, patch, check.
fn in_worktree(s: &Suite, task: &Task, work: &Path, o: &mut Outcome) {
    for line in &s.cfg.setup {
        match s.limited(shell(line), work, None) {
            Ok(out) if out.code == Some(0) => {}
            Ok(out) => {
                o.status = "setup_failed";
                o.errors.push(format!(
                    "setup {line:?} {}:\n{}",
                    ended(&out, s.cfg.timeout_minutes),
                    tail(&combined(&out), 60)
                ));
                return;
            }
            Err(e) => {
                o.status = "setup_failed";
                o.errors.push(format!("setup {line:?}: {e}"));
                return;
            }
        }
    }

    let mut args = s.cfg.args.clone();
    if o.arm == "on" {
        args.extend(s.cfg.on_args.iter().cloned());
    }
    let mut request = task.request.clone();
    if !s.cfg.request_suffix.is_empty() {
        request.push_str("\n\n");
        request.push_str(&s.cfg.request_suffix);
    }
    o.status = match run_agent(s, &args, &request, work) {
        Err(e) => {
            o.errors.push(format!("agent: {e}"));
            "agent_error"
        }
        Ok(a) => {
            o.wall_seconds = a.seconds;
            o.exit_code = a.code;
            o.agent_stderr = tail(&String::from_utf8_lossy(&a.stderr), 60);
            match serde_json::from_slice::<Value>(&a.stdout) {
                Ok(v) => o.result = v,
                Err(e) => o.errors.push(format!("agent stdout is not JSON: {e}")),
            }
            let r = &o.result;
            o.session_id = r["session_id"].as_str().map(str::to_string);
            o.cost_usd = r["total_cost_usd"].as_f64();
            if a.timed_out {
                "timeout"
            } else if a.code != Some(0) || r.is_null() || r["is_error"] == true {
                "agent_error"
            } else {
                "ok"
            }
        }
    };

    match o.session_id.as_deref().map(|sid| figures(&s.projects, sid)) {
        Some(Ok(Some(f))) => o.figures = f,
        Some(Err(e)) => {
            o.no_transcript = true;
            o.errors.push(format!("transcript: {e}"));
        }
        _ => o.no_transcript = true,
    }

    // Intent-to-add so files the agent created show in the patch.
    let patch = git(work, &["add", "--intent-to-add", "--all"]).and_then(|_| git(work, &["diff"]));
    match patch {
        Ok(p) => o.patch = p,
        Err(e) => o.errors.push(format!("patch: {e}")),
    }

    let mut checkout = vec!["checkout", task.commit.as_str(), "--"];
    checkout.extend(task.test_files.iter().map(String::as_str));
    if let Err(e) = git(work, &checkout) {
        o.check_output = format!("checking out the test files failed: {e}");
        return;
    }
    let line = substitute(&s.cfg.check, &s.cfg.check_dir, &task.test_files);
    match s.limited(shell(&line), &work.join(&s.cfg.check_dir), None) {
        Ok(out) => {
            o.passed = out.code == Some(0) && !out.timed_out;
            o.check_output = tail(&combined(&out), 60);
            if out.timed_out {
                o.check_output
                    .push_str(&format!("check {}\n", ended(&out, s.cfg.timeout_minutes)));
            }
        }
        Err(e) => o.check_output = format!("cannot run check {line:?}: {e}"),
    }
}

impl Suite {
    fn prepare(&self, mut c: Command, cwd: &Path) -> Command {
        c.current_dir(cwd);
        if let Some(p) = &self.path {
            c.env("PATH", p);
        }
        c
    }

    /// Runs `c` in `cwd` under the suite's time limit.
    fn limited(&self, c: Command, cwd: &Path, input: Option<String>) -> std::io::Result<Finished> {
        let limit = Duration::from_secs(self.cfg.timeout_minutes * 60);
        run_limited(self.prepare(c, cwd), input, limit)
    }
}

/// How a command that did not succeed ended, for a message.
fn ended(out: &Finished, minutes: u64) -> String {
    match out.code {
        _ if out.timed_out => format!("timed out after {minutes} minutes"),
        Some(code) => format!("exited with status {code}"),
        None => "was ended by a signal".into(),
    }
}

/// Builds a command that runs `line` through the platform shell.
pub fn shell(line: &str) -> Command {
    #[cfg(windows)]
    {
        // `/S` with the line in quotes: cmd strips exactly those quotes, so a
        // line may start and end with its own.
        use std::os::windows::process::CommandExt;
        let mut c = Command::new("cmd");
        c.args(["/S", "/C"]).raw_arg(format!("\"{line}\""));
        c
    }
    #[cfg(not(windows))]
    {
        let mut c = Command::new("sh");
        c.arg("-c").arg(line);
        c
    }
}

fn git(dir: &Path, args: &[&str]) -> anyhow::Result<String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .stdin(Stdio::null())
        .output()?;
    if !out.status.success() {
        anyhow::bail!(
            "git {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// What a command run under a time limit printed and how it ended.
struct Finished {
    stdout: Vec<u8>,
    stderr: Vec<u8>,
    code: Option<i32>,
    timed_out: bool,
    seconds: f64,
}

fn run_agent(s: &Suite, args: &[String], request: &str, cwd: &Path) -> anyhow::Result<Finished> {
    let mut c = Command::new(&s.cfg.agent);
    c.args(["-p", "--output-format", "json"]).args(args);
    s.limited(c, cwd, Some(request.to_string()))
        .map_err(|e| anyhow::anyhow!("cannot start {:?}: {e}", s.cfg.agent))
}

/// Runs `c` with `input` on its stdin (closed when `None`) and kills it and
/// every process it started once it has run for `limit`.
fn run_limited(
    mut c: Command,
    input: Option<String>,
    limit: Duration,
) -> std::io::Result<Finished> {
    let start = Instant::now();
    let (mut child, tree) = spawn_tree(
        c.stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped()),
    )?;
    if let Some(input) = input {
        let mut stdin = child.stdin.take().unwrap();
        // A thread, so a large request cannot block us while the agent is busy.
        thread::spawn(move || {
            let _ = stdin.write_all(input.as_bytes());
        });
    }
    let stdout = drain(child.stdout.take().unwrap());
    let stderr = drain(child.stderr.take().unwrap());
    let status = wait_limited(&mut child, &tree, start, limit)?;
    let seconds = start.elapsed().as_secs_f64();
    Ok(Finished {
        stdout: collect(stdout),
        stderr: collect(stderr),
        code: status.and_then(|s| s.code()),
        timed_out: status.is_none(),
        seconds,
    })
}

/// What `kill_tree` ends at once: on Unix the command's process group, on Windows the job
/// object it runs in (`None` when the system refused one: then its process tree).
pub(crate) struct Tree {
    #[cfg(windows)]
    job: Option<std::os::windows::io::OwnedHandle>,
}

/// Starts `c` so that `kill_tree` can end it and every process it starts together. On Unix it
/// leads a process group of its own. On Windows it starts suspended, is put in a job object of
/// its own and only then runs, so every process it starts is in the job too. `taskkill /T`
/// ended them one by one, children first, so the command could run its next step in between
/// (2026-11-30: a shell line's `& echo done` ran under load), and a program it started then
/// escaped the kill. A process that asks to break away from the job (as Beacon's client does
/// when it starts the daemon) may do so only when it could without the job
/// (`breakaway_allowed`).
pub(crate) fn spawn_tree(c: &mut Command) -> std::io::Result<(Child, Tree)> {
    #[cfg(unix)]
    {
        std::os::unix::process::CommandExt::process_group(c, 0);
        Ok((c.spawn()?, Tree {}))
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(windows_sys::Win32::System::Threading::CREATE_SUSPENDED);
        let mut child = c.spawn()?;
        let job = job_for(&child);
        if let Err(err) = resume(child.id()) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(err);
        }
        Ok((child, Tree { job }))
    }
}

/// A new job object holding `child`, which lets a process break away when `breakaway_allowed`;
/// `None` if the system refuses either step.
#[cfg(windows)]
fn job_for(child: &Child) -> Option<std::os::windows::io::OwnedHandle> {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_BREAKAWAY_OK,
        JOBOBJECT_BASIC_LIMIT_INFORMATION, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JobObjectExtendedLimitInformation, SetInformationJobObject,
    };
    // Breakaway is an extended limit: the basic information class refuses it (audit 24 S1).
    let limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION {
        BasicLimitInformation: JOBOBJECT_BASIC_LIMIT_INFORMATION {
            LimitFlags: if breakaway_allowed() {
                JOB_OBJECT_LIMIT_BREAKAWAY_OK
            } else {
                0
            },
            ..Default::default()
        },
        ..Default::default()
    };
    // SAFETY: the job handle is checked for null and owned (closed once) from then on; the
    // limits are a local that outlives the call; `child`'s handle is live while it is borrowed.
    unsafe {
        let raw = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        if raw.is_null() {
            return None;
        }
        let job = OwnedHandle::from_raw_handle(raw);
        let ok = SetInformationJobObject(
            raw,
            JobObjectExtendedLimitInformation,
            (&raw const limits).cast(),
            size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        ) != 0
            && AssignProcessToJobObject(raw, child.as_raw_handle()) != 0;
        ok.then_some(job)
    }
}

/// Whether the command's job lets a process break away: as it could without that job, so only
/// when Beacon itself is in no job or in one that allows breakaway (a breakaway request answers
/// to the innermost job: ours, else Beacon's own). Were it allowed under a job that refuses,
/// the process would leave our job only, stay in the outer one, and never get the access
/// denied that sends a daemon start through WMI, outside every job (decision 0039). False when
/// it cannot be told.
#[cfg(windows)]
fn breakaway_allowed() -> bool {
    use windows_sys::Win32::System::JobObjects::{
        IsProcessInJob, JOB_OBJECT_LIMIT_BREAKAWAY_OK, JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
        QueryInformationJobObject,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let mut in_job = 0;
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    // SAFETY: the current process's pseudo handle needs no closing; a null job handle names the
    // caller's own (innermost) job; the out values are locals that outlive the calls.
    unsafe {
        if IsProcessInJob(GetCurrentProcess(), std::ptr::null_mut(), &mut in_job) == 0 {
            return false;
        }
        if in_job == 0 {
            return true;
        }
        QueryInformationJobObject(
            std::ptr::null_mut(),
            JobObjectExtendedLimitInformation,
            (&raw mut limits).cast(),
            size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            std::ptr::null_mut(),
        ) != 0
            && limits.BasicLimitInformation.LimitFlags
                & (JOB_OBJECT_LIMIT_BREAKAWAY_OK | JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK)
                != 0
    }
}

/// Resumes the threads of the process `pid` (started suspended: its one thread). Fails with the
/// error of the last thread that could not be resumed when none was, or when no thread of the
/// process was found.
#[cfg(windows)]
fn resume(pid: u32) -> std::io::Result<()> {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
    };
    use windows_sys::Win32::System::Threading::{OpenThread, ResumeThread, THREAD_SUSPEND_RESUME};
    // SAFETY: each handle is checked and closed once; `entry` is a local with its size set, as
    // the snapshot calls require.
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
        if snap == INVALID_HANDLE_VALUE {
            return Err(std::io::Error::last_os_error());
        }
        let mut entry = THREADENTRY32 {
            dwSize: size_of::<THREADENTRY32>() as u32,
            ..Default::default()
        };
        let mut resumed = false;
        let mut failed = None;
        let mut more = Thread32First(snap, &mut entry) != 0;
        while more {
            if entry.th32OwnerProcessID == pid {
                let t = OpenThread(THREAD_SUSPEND_RESUME, 0, entry.th32ThreadID);
                if t.is_null() {
                    failed = Some(std::io::Error::last_os_error());
                } else {
                    if ResumeThread(t) == u32::MAX {
                        failed = Some(std::io::Error::last_os_error());
                    } else {
                        resumed = true;
                    }
                    CloseHandle(t);
                }
            }
            more = Thread32Next(snap, &mut entry) != 0;
        }
        CloseHandle(snap);
        match failed {
            _ if resumed => Ok(()),
            Some(err) => Err(err),
            None => Err(std::io::Error::other(format!(
                "no thread of process {pid} to resume"
            ))),
        }
    }
}

/// Waits for `child`, started at `start` by `spawn_tree`, until it has run for `limit`; then
/// kills it and the processes it started (`kill_tree`) and gives `None`.
pub(crate) fn wait_limited(
    child: &mut Child,
    tree: &Tree,
    start: Instant,
    limit: Duration,
) -> std::io::Result<Option<std::process::ExitStatus>> {
    loop {
        if let Some(st) = child.try_wait()? {
            return Ok(Some(st));
        }
        if start.elapsed() >= limit {
            kill_tree(child, tree);
            return Ok(None);
        }
        thread::sleep(Duration::from_millis(100));
    }
}

/// Kills `child` and the processes it started, all at once: on Unix its process group, on
/// Windows its job object; without a job, its process tree through `taskkill`.
fn kill_tree(child: &mut Child, tree: &Tree) {
    #[cfg(windows)]
    if let Some(job) = &tree.job
        // SAFETY: the job handle is owned by `tree`, which outlives the call.
        && unsafe {
            use std::os::windows::io::AsRawHandle;
            windows_sys::Win32::System::JobObjects::TerminateJobObject(job.as_raw_handle(), 1)
        } != 0
    {
        let _ = child.wait();
        return;
    }
    #[cfg(unix)]
    let _ = tree;
    let pid = child.id().to_string();
    #[cfg(unix)]
    let mut kill = {
        let mut c = Command::new("kill");
        c.args(["-KILL", "--", &format!("-{pid}")]);
        c
    };
    #[cfg(windows)]
    let mut kill = {
        let mut c = Command::new("taskkill");
        c.args(["/T", "/F", "/PID", &pid]);
        c
    };
    let _ = kill.stdout(Stdio::null()).stderr(Stdio::null()).status();
    let _ = child.kill();
    let _ = child.wait();
}

/// A reader thread and the bytes it has read so far.
type Drain = (Arc<Mutex<Vec<u8>>>, JoinHandle<()>);

fn drain(mut r: impl Read + Send + 'static) -> Drain {
    let buf = Arc::new(Mutex::new(Vec::new()));
    let out = buf.clone();
    let h = thread::spawn(move || {
        let mut chunk = [0u8; 8192];
        while let Ok(n) = r.read(&mut chunk)
            && n > 0
        {
            out.lock().unwrap().extend_from_slice(&chunk[..n]);
        }
    });
    (buf, h)
}

/// What a reader has read once its pipe closes, or after a few seconds: a
/// process the command left running can hold the pipe open after the command
/// itself has exited.
fn collect((buf, h): Drain) -> Vec<u8> {
    let start = Instant::now();
    while !h.is_finished() && start.elapsed() < Duration::from_secs(5) {
        thread::sleep(Duration::from_millis(20));
    }
    std::mem::take(&mut *buf.lock().unwrap())
}

/// Sums `<projects>/*/<sid>.jsonl` and its subagent transcripts; None when there is none.
fn figures(projects: &Path, sid: &str) -> anyhow::Result<Option<Figures>> {
    let Ok(entries) = std::fs::read_dir(projects) else {
        return Ok(None);
    };
    let mut files = Vec::new();
    for entry in entries {
        let dir = entry?.path();
        let main = dir.join(format!("{sid}.jsonl"));
        if !main.is_file() {
            continue;
        }
        files.push(main);
        if let Ok(subs) = std::fs::read_dir(dir.join(sid).join("subagents")) {
            for sub in subs {
                let sub = sub?.path();
                if sub.is_file() && sub.extension().is_some_and(|e| e == "jsonl") {
                    files.push(sub);
                }
            }
        }
    }
    if files.is_empty() {
        return Ok(None);
    }
    let mut f = Figures::default();
    let mut tokens = Tokens::default();
    for path in files {
        let st = summarize(&path, &Filter::default())
            .map_err(|e| anyhow::anyhow!("{}: {e}", path.display()))?;
        f.turns += st.turns;
        tokens.add(&st.tokens);
        for (k, c) in &st.categories {
            let t = f.tools.entry(format!("{k:?}")).or_default();
            t.calls += c.calls;
            t.bytes += c.bytes;
        }
    }
    f.input = tokens.input;
    f.cache_write = tokens.cache_write;
    f.cache_read = tokens.cache_read;
    f.output = tokens.output;
    Ok(Some(f))
}

/// Replaces `{files}` with the test files relative to `check_dir`, `/`-separated,
/// each in double quotes (which `sh` and `cmd` both read) so spaces and
/// parentheses survive the shell.
pub fn substitute(check: &str, check_dir: &str, files: &[String]) -> String {
    let parts = |p: &str| -> Vec<String> {
        p.replace('\\', "/")
            .split('/')
            .filter(|c| !c.is_empty() && *c != ".")
            .map(str::to_string)
            .collect()
    };
    let base = parts(check_dir);
    let rel: Vec<String> = files
        .iter()
        .map(|f| {
            let f = parts(f);
            let common = base.iter().zip(&f).take_while(|(a, b)| a == b).count();
            let mut out = vec![".."; base.len() - common];
            out.extend(f[common..].iter().map(String::as_str));
            format!("\"{}\"", out.join("/"))
        })
        .collect();
    check.replace("{files}", &rel.join(" "))
}

fn combined(out: &Finished) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

fn tail(s: &str, lines: usize) -> String {
    let all: Vec<&str> = s.lines().collect();
    let mut t = all[all.len().saturating_sub(lines)..].join("\n");
    if !t.is_empty() {
        t.push('\n');
    }
    t
}

fn save(out: &Path, o: &Outcome) -> anyhow::Result<()> {
    let name = format!("{}-{}-{}", o.task, o.arm, o.n);
    let line = json!({
        "task": o.task,
        "arm": o.arm,
        "n": o.n,
        "status": o.status,
        "passed": o.passed,
        "no_transcript": o.no_transcript,
        "figures": o.figures,
        "cost_usd": o.cost_usd,
        "wall_seconds": o.wall_seconds,
        "session_id": o.session_id,
    });
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(out.join("runs.jsonl"))?;
    writeln!(f, "{line}")?;
    std::fs::write(
        out.join(format!("{name}.result.json")),
        serde_json::to_string_pretty(o)?,
    )?;
    std::fs::write(out.join(format!("{name}.patch")), &o.patch)?;
    std::fs::write(out.join(format!("{name}.check.txt")), &o.check_output)?;
    Ok(())
}

/// Whether a run's figures count towards the medians: the agent ran and left a transcript.
pub fn counts_toward_medians(status: &str, no_transcript: bool) -> bool {
    !no_transcript && matches!(status, "ok" | "agent_error" | "timeout")
}

/// Runs whose figures count towards the medians.
fn measured<'a>(runs: &[&'a Outcome]) -> Vec<&'a Outcome> {
    runs.iter()
        .copied()
        .filter(|o| counts_toward_medians(o.status, o.no_transcript))
        .collect()
}

fn median(runs: &[&Outcome], f: impl Fn(&Outcome) -> u64) -> u64 {
    percentile(measured(runs).into_iter().map(f).collect(), 50)
}

fn turns(o: &Outcome) -> u64 {
    o.figures.turns
}

fn input(o: &Outcome) -> u64 {
    o.figures.total_input()
}

fn output(o: &Outcome) -> u64 {
    o.figures.output
}

fn tool_bytes(o: &Outcome) -> u64 {
    o.figures.tool_bytes()
}

fn passes(runs: &[&Outcome]) -> u64 {
    runs.iter().filter(|o| o.passed).count() as u64
}

fn cost(runs: &[&Outcome]) -> f64 {
    runs.iter().filter_map(|o| o.cost_usd).sum()
}

/// Signed percentage change from `off` to `on`.
fn change(off: u64, on: u64) -> String {
    if off == 0 {
        return "-".into();
    }
    format!("{:+.1}%", (on as f64 - off as f64) * 100.0 / off as f64)
}

fn render(suite: &Path, stamp: &str, arms: &[&str], all: &[Outcome]) -> String {
    let by_arm = |arm: &str| all.iter().filter(|o| o.arm == arm).collect::<Vec<_>>();
    let mut tasks: Vec<&str> = all.iter().map(|o| o.task.as_str()).collect();
    tasks.sort();
    tasks.dedup();
    let mut o = String::new();
    let _ = writeln!(o, "# Beacon bench\n");
    let _ = writeln!(o, "- Suite: {}", suite.display());
    let _ = writeln!(o, "- Started: {stamp}");
    let _ = writeln!(o, "- Tasks: {}", tasks.join(", "));
    let _ = writeln!(o, "- Arms: {}", arms.join(", "));
    let _ = writeln!(o, "- Runs: {}", n(all.len() as u64));
    let _ = writeln!(
        o,
        "- Medians count runs where the agent ran and left a transcript; input tokens = uncached + cache write + cache read.\n"
    );

    let _ = writeln!(o, "## Per arm\n");
    table(
        &mut o,
        &[
            "Arm",
            "Runs",
            "Pass rate",
            "Median turns",
            "Median input tokens",
            "Median output tokens",
            "Median tool output bytes",
            "Total cost",
        ],
        arms.iter()
            .map(|arm| {
                let r = by_arm(arm);
                vec![
                    arm.to_string(),
                    n(r.len() as u64),
                    pct(passes(&r), r.len() as u64),
                    n(median(&r, turns)),
                    n(median(&r, input)),
                    n(median(&r, output)),
                    n(median(&r, tool_bytes)),
                    format!("${:.4}", cost(&r)),
                ]
            })
            .collect(),
    );

    let _ = writeln!(o, "## Per task\n");
    let mut rows = Vec::new();
    for task in &tasks {
        for arm in arms {
            let r: Vec<&Outcome> = by_arm(arm)
                .into_iter()
                .filter(|o| o.task == *task)
                .collect();
            rows.push(vec![
                task.to_string(),
                arm.to_string(),
                n(r.len() as u64),
                n(passes(&r)),
                n(median(&r, turns)),
                n(median(&r, input)),
            ]);
        }
    }
    table(
        &mut o,
        &[
            "Task",
            "Arm",
            "Runs",
            "Passes",
            "Median turns",
            "Median input tokens",
        ],
        rows,
    );

    if arms.len() == 2 {
        let (off, on) = (by_arm("off"), by_arm("on"));
        let _ = writeln!(o, "## On vs off\n");
        let mut rows: Vec<Vec<String>> = [
            ("Median turns", turns as fn(&Outcome) -> u64),
            ("Median input tokens", input),
            ("Median output tokens", output),
            ("Median tool output bytes", tool_bytes),
        ]
        .iter()
        .map(|(label, f)| {
            let (a, b) = (median(&off, f), median(&on, f));
            vec![label.to_string(), n(a), n(b), change(a, b)]
        })
        .collect();
        rows.push(vec![
            "Pass rate".into(),
            pct(passes(&off), off.len() as u64),
            pct(passes(&on), on.len() as u64),
            "-".into(),
        ]);
        table(&mut o, &["Figure", "Off", "On", "Change"], rows);
    }
    o
}

fn summary(arms: &[&str], all: &[Outcome]) -> String {
    let parts: Vec<String> = arms
        .iter()
        .map(|arm| {
            let r: Vec<&Outcome> = all.iter().filter(|o| o.arm == *arm).collect();
            format!(
                "{arm}: {}/{} passed, median {} input tokens",
                passes(&r),
                r.len(),
                n(median(&r, input))
            )
        })
        .collect();
    let all: Vec<&Outcome> = all.iter().collect();
    format!("{}; total cost ${:.4}", parts.join("; "), cost(&all))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_are_made_relative_to_check_dir() {
        let files = vec![
            "apps/web/src/a.test.tsx".to_string(),
            "apps/api/b.test.ts".to_string(),
        ];
        assert_eq!(
            substitute("vitest run {files}", "apps/web", &files),
            "vitest run \"src/a.test.tsx\" \"../api/b.test.ts\""
        );
        assert_eq!(
            substitute("t {files}", ".", &files[..1]),
            "t \"apps/web/src/a.test.tsx\""
        );
        assert_eq!(
            substitute("t {files}", "./apps/web/", &files[..1]),
            "t \"src/a.test.tsx\""
        );
        assert_eq!(substitute("no files", "apps", &files), "no files");
    }

    #[test]
    fn config_defaults() {
        let c: Config = toml::from_str("repo = \"repo.git\"\ncheck = \"true\"\n").unwrap();
        assert_eq!(c.repo, PathBuf::from("repo.git"));
        assert_eq!(c.agent, "claude");
        assert_eq!(c.check_dir, ".");
        assert_eq!(c.timeout_minutes, 30);
        assert!(c.path_prepend.is_empty() && c.setup.is_empty());
        assert!(c.args.is_empty() && c.on_args.is_empty());
        assert_eq!(c.request_suffix, "");
        assert!(c.claude_projects.is_none());
        assert!(toml::from_str::<Config>("repo = \"r\"\ncheck = \"x\"\ntypo = 1\n").is_err());
        let t: Task =
            toml::from_str("commit = \"abc\"\nrequest = \"do it\"\ntest_files = [\"a.rs\"]\n")
                .unwrap();
        assert_eq!((t.commit.as_str(), t.test_files.len()), ("abc", 1));
    }

    #[test]
    fn the_time_limit_ends_the_processes_the_command_started() {
        // The shell starts a second shell that, once its 3-second sleep is over, writes a
        // marker; then a long sleep, then `echo done`. The limit (1 s) ends them all at once,
        // so the marker is never written: not by a second shell left running, nor by one that
        // runs its next step when its sleep is killed first. And the first shell, ended with
        // its children, never echoes `done`.
        let dir = std::env::temp_dir().join(format!("beacon-bench-limit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let marker = dir.join("marker");
        #[cfg(windows)]
        let line = format!(
            "cmd /c \"ping -n 4 127.0.0.1 >nul & type nul > \"{}\"\" & ping -n 121 127.0.0.1 & echo done",
            marker.display()
        );
        #[cfg(not(windows))]
        let line = format!(
            "sh -c 'sleep 3; touch \"{}\"'; sleep 120; echo done",
            marker.display()
        );
        // A round whose kill ended 2.5 s or more after the start (a machine so busy that the
        // 100 ms polls and the kill lagged) may have let the second shell's sleep run out
        // first, so its marker proves nothing: it runs again, up to three rounds, the last
        // taken as it comes. A round that did not time out is never rerun.
        let mut round = 0;
        let (out, written) = loop {
            round += 1;
            let _ = std::fs::remove_file(&marker);
            let start = Instant::now();
            let out = run_limited(shell(&line), None, Duration::from_secs(1)).unwrap();
            if out.timed_out && out.seconds >= 2.5 && round < 3 {
                continue;
            }
            // Past the marker's time, with room for a slow start.
            thread::sleep(Duration::from_secs(8).saturating_sub(start.elapsed()));
            break (out, marker.exists());
        };
        let _ = std::fs::remove_dir_all(&dir);
        assert!(out.timed_out);
        assert!(!written, "a process the command started outlived the limit");
        assert!(!String::from_utf8_lossy(&out.stdout).contains("done"));
    }

    /// Audit 24 S1, S2: on Windows the command runs in a job of its own, which lets a process
    /// break away only when Beacon's own job does.
    #[cfg(windows)]
    #[test]
    fn a_command_runs_in_a_job_of_its_own() {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::System::JobObjects::{
            IsProcessInJob, JOB_OBJECT_LIMIT_BREAKAWAY_OK, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
            JobObjectExtendedLimitInformation, QueryInformationJobObject,
        };
        let mut c = shell("ping -n 31 127.0.0.1");
        let (mut child, tree) = spawn_tree(
            c.stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null()),
        )
        .unwrap();
        let mut in_job = 0;
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        let job = tree.job.as_ref().map(|j| j.as_raw_handle());
        // SAFETY: both handles are owned by `child` and `tree`, which outlive the calls; the
        // out values are locals.
        let (checked, queried) = job.map_or((0, 0), |job| unsafe {
            (
                IsProcessInJob(child.as_raw_handle(), job, &mut in_job),
                QueryInformationJobObject(
                    job,
                    JobObjectExtendedLimitInformation,
                    (&raw mut limits).cast(),
                    size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                    std::ptr::null_mut(),
                ),
            )
        });
        kill_tree(&mut child, &tree);
        assert!(job.is_some(), "no job for the command");
        assert!(checked != 0 && in_job != 0, "the command is not in its job");
        assert_ne!(queried, 0);
        let breakaway = limits.BasicLimitInformation.LimitFlags & JOB_OBJECT_LIMIT_BREAKAWAY_OK;
        assert_eq!(breakaway != 0, breakaway_allowed());
    }

    /// Audit 24 S4: a failed resume says why, not the snapshot walk's last error.
    #[cfg(windows)]
    #[test]
    fn a_resume_that_finds_no_thread_says_so() {
        // Windows process ids are multiples of 4: no process has id 1.
        let err = resume(1).unwrap_err();
        assert!(err.to_string().contains("no thread of process 1"), "{err}");
    }

    #[test]
    fn a_line_that_starts_and_ends_with_quotes_runs() {
        let out = run_limited(
            shell("\"git\" \"--version\""),
            None,
            Duration::from_secs(60),
        )
        .unwrap();
        assert_eq!(out.code, Some(0), "{}", combined(&out));
    }

    #[test]
    fn file_paths_with_spaces_and_parentheses_reach_the_check() {
        let dir = std::env::temp_dir().join(format!("beacon-bench-quote-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("a b")).unwrap();
        std::fs::write(dir.join("a b/c (1).txt"), "x\n").unwrap();
        let files = vec!["a b/c (1).txt".to_string()];
        let line = substitute("git diff --no-index --quiet {files} {files}", ".", &files);
        let mut c = shell(&line);
        c.current_dir(&dir);
        let out = run_limited(c, None, Duration::from_secs(60)).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(out.code, Some(0), "{line}: {}", combined(&out));
    }
}

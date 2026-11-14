//! Starting the daemon as a detached process. One of the few OS-specific spots.

use anyhow::{Context, Result};
use std::path::Path;

/// Starts `<exe> daemon` for `home`, detached, and returns its pid. It outlives the caller,
/// holds none of the caller's handles (so a caller whose output is being captured never
/// hangs), runs in `home` (so it locks no other folder), and opens no console window.
pub fn spawn_detached(home: &Path, exe: &Path) -> Result<u32> {
    start(home, exe).with_context(|| format!("cannot start {}", exe.display()))
}

#[cfg(not(windows))]
fn start(home: &Path, exe: &Path) -> std::io::Result<u32> {
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};
    let mut child = Command::new(exe)
        .arg("daemon")
        .env("BEACON_HOME", home)
        .current_dir(home)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        // Its own process group, so a Ctrl-C or hangup sent to the caller's group misses it.
        .process_group(0)
        .spawn()?;
    let pid = child.id();
    // Reap it when it exits, so a long-lived caller leaves no zombie behind.
    std::thread::spawn(move || child.wait());
    Ok(pid)
}

/// Windows passes every inheritable handle of a parent to a child created through
/// `std::process::Command`, not only its stdio, and a caller's handles are often inheritable
/// copies of its own parent's pipes. A daemon holding one keeps that pipe open, and whoever
/// reads the other end (a test harness, an agent's shell) never sees it close. So the daemon
/// is created directly, inheriting no handles at all.
#[cfg(windows)]
fn start(home: &Path, exe: &Path) -> std::io::Result<u32> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{
        CREATE_BREAKAWAY_FROM_JOB, CREATE_NEW_PROCESS_GROUP, CREATE_UNICODE_ENVIRONMENT,
        CreateProcessW, DETACHED_PROCESS, PROCESS_INFORMATION, STARTF_USESTDHANDLES, STARTUPINFOW,
    };

    let wide = |s: &std::ffi::OsStr| s.encode_wide().collect::<Vec<u16>>();
    let mut cmdline = wide(format!("\"{}\" daemon", exe.display()).as_ref());
    cmdline.push(0);
    let mut env = Vec::new();
    for (k, v) in std::env::vars_os() {
        if !k.eq_ignore_ascii_case("BEACON_HOME") {
            env.extend(wide(&k));
            env.push(u16::from(b'='));
            env.extend(wide(&v));
            env.push(0);
        }
    }
    env.extend(wide("BEACON_HOME=".as_ref()));
    env.extend(wide(home.as_os_str()));
    env.extend([0, 0]);
    let mut cwd = wide(home.as_os_str());
    cwd.push(0);

    let startup = STARTUPINFOW {
        cb: size_of::<STARTUPINFOW>() as u32,
        // No standard handles: they are null in the daemon.
        dwFlags: STARTF_USESTDHANDLES,
        ..Default::default()
    };
    let flags = DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | CREATE_UNICODE_ENVIRONMENT;
    let create = |flags, info: &mut PROCESS_INFORMATION| {
        // SAFETY: every pointer is to a live, NUL-terminated buffer owned by this frame.
        unsafe {
            CreateProcessW(
                std::ptr::null(),
                cmdline.clone().as_mut_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                0,
                flags,
                env.as_ptr().cast(),
                cwd.as_ptr(),
                &startup,
                info,
            ) != 0
        }
    };
    let mut info: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
    // Leave the caller's job object if it allows that, so closing a terminal or an agent
    // session does not take the shared daemon with it.
    if !create(flags | CREATE_BREAKAWAY_FROM_JOB, &mut info) && !create(flags, &mut info) {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: both handles were just returned to us and are closed once.
    unsafe {
        CloseHandle(info.hThread);
        CloseHandle(info.hProcess);
    }
    Ok(info.dwProcessId)
}

/// Whether a process with this pid is running (an exited, unreaped one counts as gone).
pub fn is_alive(pid: u32) -> bool {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::{CloseHandle, STILL_ACTIVE};
        use windows_sys::Win32::System::Threading::{
            GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
        };
        // SAFETY: the handle is checked for null and closed once.
        unsafe {
            let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if h.is_null() {
                return false;
            }
            let mut code = 0u32;
            let ok = GetExitCodeProcess(h, &mut code) != 0;
            CloseHandle(h);
            ok && code == STILL_ACTIVE as u32
        }
    }
    #[cfg(not(windows))]
    {
        match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
            Ok(stat) => stat
                .rsplit_once(") ")
                .is_some_and(|(_, rest)| !rest.starts_with('Z') && !rest.starts_with('X')),
            Err(_) => false,
        }
    }
}

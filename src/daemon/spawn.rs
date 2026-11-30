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
///
/// A caller inside a job object (an agent session, a terminal) would take the daemon with it
/// when the job closes. The daemon leaves the job when the job allows breakaway; when it does
/// not (access denied), WMI creates the daemon, outside every job of the caller; only if WMI
/// fails too, or takes longer than `WMI_WAIT`, is it started inside the caller's job.
///
/// For tests only (docs/development.md): `BEACON_TEST_WMI=fail` makes the WMI call fail with an
/// error COM describes, `BEACON_TEST_WMI=late` gives it no time at all.
#[cfg(windows)]
fn start(home: &Path, exe: &Path) -> std::io::Result<u32> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::{CloseHandle, ERROR_ACCESS_DENIED};
    use windows_sys::Win32::System::Threading::{
        CREATE_BREAKAWAY_FROM_JOB, CREATE_NEW_PROCESS_GROUP, CREATE_UNICODE_ENVIRONMENT,
        CreateProcessW, DETACHED_PROCESS, PROCESS_INFORMATION, STARTF_USESTDHANDLES, STARTUPINFOW,
    };

    let wide = |s: &std::ffi::OsStr| s.encode_wide().collect::<Vec<u16>>();
    let command = format!("\"{}\" daemon", exe.display());
    let mut cmdline = wide(command.as_ref());
    cmdline.push(0);
    // The caller's environment with `BEACON_HOME` set to the home, as `NAME=value` entries.
    let mut vars: Vec<Vec<u16>> = std::env::vars_os()
        .filter(|(k, _)| !k.eq_ignore_ascii_case("BEACON_HOME"))
        .map(|(k, v)| [wide(&k), vec![u16::from(b'=')], wide(&v)].concat())
        .collect();
    vars.push([wide("BEACON_HOME=".as_ref()), wide(home.as_os_str())].concat());
    let mut env: Vec<u16> = vars
        .iter()
        .flat_map(|v| v.iter().copied().chain([0]))
        .collect();
    env.push(0);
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
    if !create(flags | CREATE_BREAKAWAY_FROM_JOB, &mut info) {
        // A job that refuses breakaway answers access denied; any other failure (a missing
        // executable) would fail the same way through WMI, only seconds later (S4).
        let refused = std::io::Error::last_os_error();
        if refused.raw_os_error() != Some(ERROR_ACCESS_DENIED as i32) {
            return Err(refused);
        }
        let test = std::env::var("BEACON_TEST_WMI").unwrap_or_default();
        let wait = if test == "late" {
            std::time::Duration::ZERO
        } else {
            WMI_WAIT
        };
        match wmi::create(&command, &cwd, &vars, wait, test == "fail") {
            Ok(pid) => return Ok(pid),
            Err(e) => crate::daemon::write_log(
                &home.join("daemon.log"),
                &format!(
                    "cannot start the daemon outside the caller's job ({e}); starting it inside"
                ),
            ),
        }
        if !create(flags, &mut info) {
            return Err(std::io::Error::last_os_error());
        }
    }
    // SAFETY: both handles were just returned to us and are closed once.
    unsafe {
        CloseHandle(info.hThread);
        CloseHandle(info.hProcess);
    }
    Ok(info.dwProcessId)
}

/// How long the client waits for WMI to start the daemon before starting it inside its job. A
/// cold WMI call has taken up to 7.5 s; a warm one about 90 ms.
#[cfg(windows)]
const WMI_WAIT: std::time::Duration = std::time::Duration::from_secs(10);

/// The daemon started by WMI's `Win32_Process.Create`: the WMI provider host creates it as the
/// caller's user, in none of the caller's jobs, inheriting none of its handles, with exactly
/// the environment it is given.
#[cfg(windows)]
mod wmi {
    use std::mem::ManuallyDrop;
    use std::sync::mpsc::{self, RecvTimeoutError};
    use std::time::Duration;
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
        CoSetProxyBlanket, CoUninitialize, EOAC_NONE, RPC_C_AUTHN_LEVEL_CALL,
        RPC_C_IMP_LEVEL_IMPERSONATE,
    };
    use windows::Win32::System::Rpc::{RPC_C_AUTHN_WINNT, RPC_C_AUTHZ_NONE};
    use windows::Win32::System::Variant::{
        InitVariantFromStringArray, VARIANT, VT_BSTR, VT_I4, VT_UNKNOWN, VariantClear,
        VariantToUInt32,
    };
    use windows::Win32::System::Wmi::{
        IWbemClassObject, IWbemLocator, IWbemServices, WBEM_FLAG_RETURN_WBEM_COMPLETE, WbemLocator,
    };
    use windows::core::{BSTR, Error, HRESULT, Interface, PCWSTR, Result, w};

    /// `Win32_ProcessStartup.CreateFlags`: `DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP`, so
    /// no console and no Ctrl-C from another console.
    const CREATE_FLAGS: i32 = 0x8 | 0x200;
    /// `Win32_ProcessStartup.ShowWindow`: `SW_HIDE`.
    const SW_HIDE: i32 = 0;
    const E_FAIL: HRESULT = HRESULT(0x8000_4005_u32 as i32);

    /// Why WMI did not start the daemon, as plain data: a `windows::core::Error` can hold the
    /// thread's COM error object (WMI sets one on failure), which must not be used or released
    /// once that thread has uninitialised COM, nor on another thread (S2, fourth audit).
    pub struct Failure {
        code: HRESULT,
        message: String,
    }

    impl From<Error> for Failure {
        fn from(e: Error) -> Failure {
            Failure {
                code: e.code(),
                message: e.message(),
            }
        }
    }

    impl std::fmt::Display for Failure {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            let code = self.code.0 as u32;
            match self.message.trim() {
                "" => write!(f, "{code:#010x}"),
                msg => write!(f, "{msg}, {code:#010x}"),
            }
        }
    }

    /// Runs `command` in `cwd` (NUL-terminated) with the environment `vars` (`NAME=value`)
    /// and returns its pid. COM is used on a thread of its own, so the caller's thread keeps
    /// whatever COM state it has. Past `wait` the call is given up and its thread left to
    /// finish alone (S4, fourth audit): if it does start a daemon after all, that daemon finds
    /// the name taken and exits. `fail` (tests only) names a class that does not exist.
    pub fn create(
        command: &str,
        cwd: &[u16],
        vars: &[Vec<u16>],
        wait: Duration,
        fail: bool,
    ) -> std::result::Result<u32, Failure> {
        let (tx, rx) = mpsc::channel();
        let (command, cwd, vars) = (command.to_owned(), cwd.to_vec(), vars.to_vec());
        std::thread::spawn(move || {
            // SAFETY: COM is initialised on this thread before any call and uninitialised
            // after every COM object and error made here was dropped: `run`'s error is turned
            // into plain data before `CoUninitialize`.
            let pid = unsafe {
                match CoInitializeEx(None, COINIT_MULTITHREADED).ok() {
                    Err(e) => Err(Failure::from(e)),
                    Ok(()) => {
                        let pid = run(&command, &cwd, &vars, fail).map_err(Failure::from);
                        CoUninitialize();
                        pid
                    }
                }
            };
            let _ = tx.send(pid);
        });
        match rx.recv_timeout(wait) {
            Ok(pid) => pid,
            Err(RecvTimeoutError::Timeout) => Err(Failure {
                code: E_FAIL,
                message: format!("WMI did not answer within {wait:?}"),
            }),
            Err(RecvTimeoutError::Disconnected) => Err(Failure {
                code: E_FAIL,
                message: "the WMI thread panicked".into(),
            }),
        }
    }

    unsafe fn run(command: &str, cwd: &[u16], vars: &[Vec<u16>], fail: bool) -> Result<u32> {
        unsafe {
            let locator: IWbemLocator = CoCreateInstance(&WbemLocator, None, CLSCTX_INPROC_SERVER)?;
            let empty = BSTR::new();
            let services = locator.ConnectServer(
                &BSTR::from("ROOT\\CIMV2"),
                &empty,
                &empty,
                &empty,
                0,
                &empty,
                None,
            )?;
            // WMI must act as the caller to create a process for it.
            CoSetProxyBlanket(
                &services,
                RPC_C_AUTHN_WINNT,
                RPC_C_AUTHZ_NONE,
                PCWSTR::null(),
                RPC_C_AUTHN_LEVEL_CALL,
                RPC_C_IMP_LEVEL_IMPERSONATE,
                None,
                EOAC_NONE,
            )?;
            let startup = class(&services, "Win32_ProcessStartup")?.SpawnInstance(0)?;
            put(&startup, w!("CreateFlags"), int(CREATE_FLAGS))?;
            put(&startup, w!("ShowWindow"), int(SW_HIDE))?;
            let owned: Vec<Vec<u16>> = vars.iter().map(|v| [v.as_slice(), &[0]].concat()).collect();
            let entries: Vec<PCWSTR> = owned.iter().map(|v| PCWSTR(v.as_ptr())).collect();
            put(
                &startup,
                w!("EnvironmentVariables"),
                InitVariantFromStringArray(&entries)?,
            )?;

            let mut input = None;
            class(&services, "Win32_Process")?.GetMethod(
                w!("Create"),
                0,
                &mut input,
                std::ptr::null_mut(),
            )?;
            let input = input
                .ok_or_else(|| Error::from_hresult(E_FAIL))?
                .SpawnInstance(0)?;
            put(&input, w!("CommandLine"), string(BSTR::from(command)))?;
            let cwd = BSTR::from_wide(&cwd[..cwd.len() - 1]);
            put(&input, w!("CurrentDirectory"), string(cwd))?;
            put(
                &input,
                w!("ProcessStartupInformation"),
                object(startup.cast()?),
            )?;

            let mut output = None;
            let class = if fail {
                "Beacon_NoSuchClass"
            } else {
                "Win32_Process"
            };
            services.ExecMethod(
                &BSTR::from(class),
                &BSTR::from("Create"),
                WBEM_FLAG_RETURN_WBEM_COMPLETE,
                None,
                &input,
                Some(&mut output),
                None,
            )?;
            let output = output.ok_or_else(|| Error::from_hresult(E_FAIL))?;
            let code = get_u32(&output, w!("ReturnValue"))?;
            if code != 0 {
                let msg = format!("Win32_Process.Create returned {code}");
                return Err(Error::new(E_FAIL, msg));
            }
            get_u32(&output, w!("ProcessId"))
        }
    }

    unsafe fn class(services: &IWbemServices, name: &str) -> Result<IWbemClassObject> {
        let mut class = None;
        unsafe {
            services.GetObject(
                &BSTR::from(name),
                WBEM_FLAG_RETURN_WBEM_COMPLETE,
                None,
                Some(&mut class),
                None,
            )?;
        }
        class.ok_or_else(|| Error::from_hresult(E_FAIL))
    }

    /// Sets the property `name` to `value`, then clears `value`.
    unsafe fn put(obj: &IWbemClassObject, name: PCWSTR, mut value: VARIANT) -> Result<()> {
        unsafe {
            let put = obj.Put(name, 0, &value, 0);
            VariantClear(&mut value)?;
            put
        }
    }

    unsafe fn get_u32(obj: &IWbemClassObject, name: PCWSTR) -> Result<u32> {
        let mut value = VARIANT::default();
        unsafe {
            obj.Get(name, 0, &mut value, None, None)?;
            let n = VariantToUInt32(&value);
            VariantClear(&mut value)?;
            n
        }
    }

    fn int(n: i32) -> VARIANT {
        let mut v = VARIANT::default();
        // SAFETY: a zeroed VARIANT, given a type and the matching field.
        unsafe {
            (*v.Anonymous.Anonymous).vt = VT_I4;
            (*v.Anonymous.Anonymous).Anonymous.lVal = n;
        }
        v
    }

    fn string(s: BSTR) -> VARIANT {
        let mut v = VARIANT::default();
        // SAFETY: as in `int`; `VariantClear` frees the string.
        unsafe {
            (*v.Anonymous.Anonymous).vt = VT_BSTR;
            (*v.Anonymous.Anonymous).Anonymous.bstrVal = ManuallyDrop::new(s);
        }
        v
    }

    fn object(o: windows::core::IUnknown) -> VARIANT {
        let mut v = VARIANT::default();
        // SAFETY: as in `int`; `VariantClear` releases the object.
        unsafe {
            (*v.Anonymous.Anonymous).vt = VT_UNKNOWN;
            (*v.Anonymous.Anonymous).Anonymous.punkVal = ManuallyDrop::new(Some(o));
        }
        v
    }
}

/// Whether a process with this pid is running (an exited, unreaped one counts as gone). On
/// Windows a process counts as gone only once its process object is signaled: its exit code
/// is set earlier, while it may still hold its files, sockets and locks (under load, for
/// hundreds of milliseconds), so a caller that went by the exit code could find the
/// daemon's index or the page's port still taken just after `beacon daemon --stop`.
pub fn is_alive(pid: u32) -> bool {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::{CloseHandle, WAIT_TIMEOUT};
        use windows_sys::Win32::System::Threading::{
            OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject,
        };
        // SAFETY: the handle is checked for null and closed once.
        unsafe {
            let h = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
            if h.is_null() {
                return false;
            }
            let running = WaitForSingleObject(h, 0) == WAIT_TIMEOUT;
            CloseHandle(h);
            running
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

/// Whether the process with this pid has surely ended: no such pid, or one that has exited.
/// Unlike `!is_alive`, a pid that cannot be checked (another account's or an elevated process,
/// a refused read) counts as running, so the test folders' sweep keeps on doubt (decision 0066).
pub fn is_gone(pid: u32) -> bool {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::{
            CloseHandle, ERROR_INVALID_PARAMETER, GetLastError, WAIT_OBJECT_0,
        };
        use windows_sys::Win32::System::Threading::{
            OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject,
        };
        // SAFETY: the handle is checked for null and closed once.
        unsafe {
            let h = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
            if h.is_null() {
                return GetLastError() == ERROR_INVALID_PARAMETER;
            }
            let ended = WaitForSingleObject(h, 0) == WAIT_OBJECT_0;
            CloseHandle(h);
            ended
        }
    }
    #[cfg(not(windows))]
    {
        match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
            Ok(stat) => stat
                .rsplit_once(") ")
                .is_some_and(|(_, rest)| rest.starts_with('Z') || rest.starts_with('X')),
            Err(e) => e.kind() == std::io::ErrorKind::NotFound,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn is_gone_keeps_on_doubt() {
        assert!(!is_gone(std::process::id()));
        #[cfg(windows)]
        {
            // System runs and a process without rights cannot open it, or can and sees it run.
            assert!(!is_gone(4));
            let mut ended = std::process::Command::new("cmd")
                .args(["/C", "exit"])
                .spawn()
                .unwrap();
            ended.wait().unwrap();
            // `ended` still holds the process's handle, so its pid is not taken again.
            assert!(is_gone(ended.id()));
        }
    }
}

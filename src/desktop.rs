//! The OS-specific pieces of `beacon ui`: opening an address in the default browser, the
//! folders the page's folder browser starts from (the home folder and, on Windows, the
//! drives), writing the file that remembers the page's token readable by the user only, the
//! page's listener on every IPv4 address that nothing else can share, the machine's name, and
//! the firewall rule `beacon doctor` looks for; and, for `beacon init`'s CLAUDE.md step, a
//! file's hard-link count.

use anyhow::{Result, bail};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// How many names (hard links) the file of `meta` has. On Linux the system says; Windows
/// behaviour is left as it was, so there it is 1.
pub fn hard_links(meta: &std::fs::Metadata) -> u64 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        meta.nlink()
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        1
    }
}

/// A listener on `0.0.0.0:port` that no other program can share, on any address of that port:
/// on Linux the system refuses a second listener on a port already listened on, on any address;
/// on Windows it allows one on `127.0.0.1` or a LAN address beside a `0.0.0.0` one, and that more
/// specific listener would take the page's traffic and its token, so the socket is bound with
/// `SO_EXCLUSIVEADDRUSE`, which refuses such a listener in either order.
#[cfg(not(windows))]
pub fn listen_exclusive(port: u16) -> std::io::Result<TcpListener> {
    TcpListener::bind(("0.0.0.0", port))
}

/// See the other `listen_exclusive`.
#[cfg(windows)]
pub fn listen_exclusive(port: u16) -> std::io::Result<TcpListener> {
    use std::os::windows::io::FromRawSocket;
    use windows_sys::Win32::Networking::WinSock::{
        AF_INET, IN_ADDR, IN_ADDR_0, INVALID_SOCKET, IPPROTO_TCP, SO_EXCLUSIVEADDRUSE, SOCK_STREAM,
        SOCKADDR, SOCKADDR_IN, SOCKET_ERROR, SOL_SOCKET, WSA_FLAG_NO_HANDLE_INHERIT,
        WSA_FLAG_OVERLAPPED, WSADATA, WSAGetLastError, WSASocketW, WSAStartup, bind, closesocket,
        listen, setsockopt,
    };
    let fail = || std::io::Error::from_raw_os_error(unsafe { WSAGetLastError() });
    // SAFETY: `WSAStartup` is counted per call and harmless to repeat (std makes the same call
    // before its first socket); the socket is checked, closed once on failure, and handed to
    // `TcpListener` only once it listens; every pointer is to a local that outlives its call.
    unsafe {
        let mut data: WSADATA = std::mem::zeroed();
        let e = WSAStartup(0x202, &mut data);
        if e != 0 {
            return Err(std::io::Error::from_raw_os_error(e));
        }
        let s = WSASocketW(
            i32::from(AF_INET),
            SOCK_STREAM,
            IPPROTO_TCP,
            std::ptr::null(),
            0,
            WSA_FLAG_OVERLAPPED | WSA_FLAG_NO_HANDLE_INHERIT,
        );
        if s == INVALID_SOCKET {
            return Err(fail());
        }
        let on: i32 = 1;
        let addr = SOCKADDR_IN {
            sin_family: AF_INET,
            sin_port: port.to_be(),
            sin_addr: IN_ADDR {
                S_un: IN_ADDR_0 { S_addr: 0 },
            },
            sin_zero: [0; 8],
        };
        let failed = setsockopt(
            s,
            SOL_SOCKET,
            SO_EXCLUSIVEADDRUSE,
            (&on as *const i32).cast(),
            size_of::<i32>() as i32,
        ) == SOCKET_ERROR
            || bind(
                s,
                (&addr as *const SOCKADDR_IN).cast::<SOCKADDR>(),
                size_of::<SOCKADDR_IN>() as i32,
            ) == SOCKET_ERROR
            || listen(s, 128) == SOCKET_ERROR;
        if failed {
            let err = fail();
            closesocket(s);
            return Err(err);
        }
        Ok(TcpListener::from_raw_socket(s as u64))
    }
}

/// The machine's name, as other computers on the LAN may call it: `COMPUTERNAME` on Windows,
/// the kernel's host name on Linux.
pub fn host_name() -> Option<String> {
    #[cfg(windows)]
    let name = std::env::var("COMPUTERNAME").ok();
    #[cfg(not(windows))]
    let name = std::fs::read_to_string("/proc/sys/kernel/hostname").ok();
    name.map(|n| n.trim().to_string()).filter(|n| !n.is_empty())
}

/// Windows: the text of the inbound firewall rule named `name` (`netsh advfirewall firewall
/// show rule`, `verbose`), `Ok(None)` when there is none; an error when `netsh` cannot be run.
/// Elsewhere there is no firewall Beacon knows how to ask.
pub fn firewall_rule(name: &str) -> Result<Option<String>> {
    if !cfg!(windows) {
        bail!("no firewall to ask on this system");
    }
    let out = Command::new("netsh")
        .args(["advfirewall", "firewall", "show", "rule"])
        .arg(format!("name={name}"))
        .args(["dir=in", "verbose"])
        .stdin(Stdio::null())
        .output()?;
    // `netsh` exits with 1 when no rule matches; its text is in the system's language.
    Ok(out
        .status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned()))
}

/// Starts the default browser on `url` without waiting for it.
pub fn open(url: &str) -> Result<()> {
    #[cfg(windows)]
    let mut cmd = {
        let mut c = Command::new("cmd");
        // The empty title keeps `start` from taking the address as the window title.
        c.args(["/c", "start", "", url]);
        c
    };
    #[cfg(not(windows))]
    let mut cmd = {
        let mut c = Command::new("xdg-open");
        c.arg(url);
        c
    };
    let status = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?;
    if !status.success() {
        bail!("the browser opener exited with {status}");
    }
    Ok(())
}

/// The home folder, then every drive letter that exists on Windows, the root folder elsewhere.
pub fn roots() -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = dirs::home_dir().into_iter().collect();
    if cfg!(windows) {
        out.extend(
            (b'A'..=b'Z')
                .map(|d| PathBuf::from(format!("{}:\\", d as char)))
                .filter(|p| p.is_dir()),
        );
    } else {
        out.push(PathBuf::from("/"));
    }
    out
}

/// Replaces `path` with `bytes` through a temporary file beside it, readable and writable by
/// the user only: mode 600 on Linux; on Windows an access list of its own that allows the user
/// and the system and inherits nothing from the folder (S5, fourth audit: a home outside the
/// user's profile can allow every user).
pub fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut name = path.as_os_str().to_owned();
    name.push(format!(".{}.tmp", std::process::id()));
    let tmp = PathBuf::from(name);
    let _ = std::fs::remove_file(&tmp);
    let written = create_private(&tmp)
        .and_then(|mut f| f.write_all(bytes))
        .and_then(|()| std::fs::rename(&tmp, path));
    if written.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    written
}

/// Creates the new file `path` for writing, with the user-only access of `write_private`.
#[cfg(unix)]
fn create_private(path: &Path) -> std::io::Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
}

/// Creates the new file `path` for writing, with the user-only access of `write_private`. The
/// access list is given at creation, so no other user can open the file before it applies.
#[cfg(windows)]
fn create_private(path: &Path) -> std::io::Result<std::fs::File> {
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::FromRawHandle;
    use windows_sys::Win32::Foundation::{GENERIC_WRITE, INVALID_HANDLE_VALUE, LocalFree};
    use windows_sys::Win32::Security::Authorization::{
        ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
    };
    use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
    use windows_sys::Win32::Storage::FileSystem::{CREATE_NEW, CreateFileW, FILE_ATTRIBUTE_NORMAL};

    let wide = |s: &std::ffi::OsStr| s.encode_wide().chain([0]).collect::<Vec<u16>>();
    // Protected (`P`): nothing inherited; full access for the user and the system only.
    let sddl = wide(format!("D:P(A;;FA;;;{})(A;;FA;;;SY)", user_sid()?).as_ref());
    let path = wide(path.as_os_str());
    // SAFETY: both strings are NUL-terminated and outlive the calls; the descriptor is freed
    // once, after `CreateFileW` copied it; the handle is checked before it is wrapped.
    unsafe {
        let mut sd = std::ptr::null_mut();
        if ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl.as_ptr(),
            SDDL_REVISION_1,
            &mut sd,
            std::ptr::null_mut(),
        ) == 0
        {
            return Err(std::io::Error::last_os_error());
        }
        let attrs = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: sd,
            bInheritHandle: 0,
        };
        let h = CreateFileW(
            path.as_ptr(),
            GENERIC_WRITE,
            0,
            &attrs,
            CREATE_NEW,
            FILE_ATTRIBUTE_NORMAL,
            std::ptr::null_mut(),
        );
        let err = std::io::Error::last_os_error();
        LocalFree(sd);
        if h == INVALID_HANDLE_VALUE {
            return Err(err);
        }
        Ok(std::fs::File::from_raw_handle(h))
    }
}

/// The current user's SID (`S-1-5-21-…`), for the access lists that allow this user only:
/// `ui.json`'s here and the daemon's pipe's in `ipc.rs`.
#[cfg(windows)]
pub fn user_sid() -> std::io::Result<String> {
    use windows_sys::Win32::Foundation::{CloseHandle, LocalFree};
    use windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW;
    use windows_sys::Win32::Security::{GetTokenInformation, TOKEN_QUERY, TOKEN_USER, TokenUser};
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    // SAFETY: the token handle is checked and closed once; the buffer, sized by the first
    // call and 8-byte aligned, holds the `TOKEN_USER` the second call writes; the string
    // `ConvertSidToStringSidW` returns is NUL-terminated and freed once.
    unsafe {
        let mut token = std::ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return Err(std::io::Error::last_os_error());
        }
        let mut len = 0u32;
        GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &mut len);
        let mut buf = vec![0u64; (len as usize).div_ceil(8)];
        let ok = GetTokenInformation(token, TokenUser, buf.as_mut_ptr().cast(), len, &mut len);
        let err = std::io::Error::last_os_error();
        CloseHandle(token);
        if ok == 0 {
            return Err(err);
        }
        let user = &*buf.as_ptr().cast::<TOKEN_USER>();
        let mut text = std::ptr::null_mut();
        if ConvertSidToStringSidW(user.User.Sid, &mut text) == 0 {
            return Err(std::io::Error::last_os_error());
        }
        let n = (0..).take_while(|&i| *text.add(i) != 0).count();
        let sid = String::from_utf16_lossy(std::slice::from_raw_parts(text, n));
        LocalFree(text.cast());
        Ok(sid)
    }
}

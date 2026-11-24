//! The OS-specific pieces of `beacon ui`: opening an address in the default browser, the
//! folders the page's folder browser starts from (the home folder and, on Windows, the
//! drives), writing the file that remembers the page's token readable by the user only, the
//! page's listener on every address (IPv6 and IPv4) that nothing else can share, the machine's
//! name, its interfaces' addresses and on-link prefixes, and the firewall rules `beacon doctor`
//! reads; and, for `beacon init`'s CLAUDE.md step,
//! a file's hard-link count; and, for `beacon upgrade`, whether the old program is kept aside
//! and under which names.

use anyhow::{Result, bail};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, TcpListener};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Whether `beacon upgrade` must move the installed program aside before copying the new one
/// (decision 0053). Windows can neither replace nor delete a program file a process runs (open
/// sessions run `beacon serve --mcp` from it), but it can rename it. Linux replaces it in
/// place: the new file is renamed over the old one, which running processes keep.
pub const KEEPS_OLD_PROGRAM: bool = cfg!(windows);

/// The name the program at `target` gets when it is moved aside: the first of
/// `<stem>.old.<ext>`, `<stem>.old2.<ext>`, ... (`beacon.old.exe`) that does not exist.
pub fn aside_name(target: &Path) -> PathBuf {
    (1..)
        .map(|n| target.with_file_name(old_name(target, n)))
        .find(|p| std::fs::symlink_metadata(p).is_err())
        .expect("a free name")
}

/// The programs earlier upgrades moved aside beside `target` (`beacon.old*.exe`), by name.
pub fn old_programs(target: &Path) -> Vec<PathBuf> {
    let Some(dir) = target.parent() else {
        return Vec::new();
    };
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let (head, tail) = old_parts(target);
    let mut out: Vec<PathBuf> = entries
        .filter_map(|e| e.ok())
        .filter(|e| {
            let name = e.file_name().to_string_lossy().to_lowercase();
            name.strip_prefix(&head)
                .and_then(|rest| rest.strip_suffix(&tail))
                .is_some_and(|n| n.chars().all(|c| c.is_ascii_digit()))
        })
        .map(|e| e.path())
        .collect();
    out.sort();
    out
}

/// `<stem>.old<n>.<ext>`, without the `1`.
pub fn old_name(target: &Path, n: u32) -> String {
    let (head, tail) = old_parts(target);
    match n {
        1 => format!("{head}{tail}"),
        n => format!("{head}{n}{tail}"),
    }
}

/// `<stem>.old` and `.<ext>` (empty without one) of a program moved aside, in lower case.
fn old_parts(target: &Path) -> (String, String) {
    let stem = target.file_stem().unwrap_or_default().to_string_lossy();
    let tail = target
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_default();
    (format!("{stem}.old").to_lowercase(), tail.to_lowercase())
}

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

/// A listener on `port` of every address, IPv6 and IPv4, that no other program can share
/// (sixth audit N2): one dual-stack socket on `[::]` (`IPV6_V6ONLY` off), so IPv4 peers arrive
/// as `::ffff:a.b.c.d`. A program listening on any address of the port, IPv4
/// or IPv6, makes the bind fail, and none can bind one after Beacon: on Linux the system refuses
/// a second listener on a port a socket listens on (std's `SO_REUSEADDR` does not lift that); on
/// Windows the socket has `SO_EXCLUSIVEADDRUSE`, without which a listener on `127.0.0.1`, a LAN
/// address or `[::1]` beside the wildcard one would take that address's traffic and the token.
/// Only where the system has no IPv6 at all (the socket cannot be created) is the listener on
/// `0.0.0.0` alone.
#[cfg(not(windows))]
pub fn listen_exclusive(port: u16) -> std::io::Result<TcpListener> {
    use std::os::fd::FromRawFd;
    let fail = std::io::Error::last_os_error;
    // SAFETY: the socket is checked, closed once on failure, and handed to `TcpListener` only
    // once it listens; every pointer is to a local that outlives its call.
    unsafe {
        let s = libc::socket(libc::AF_INET6, libc::SOCK_STREAM | libc::SOCK_CLOEXEC, 0);
        if s < 0 {
            let err = fail();
            if err.raw_os_error() == Some(libc::EAFNOSUPPORT) {
                return TcpListener::bind(("0.0.0.0", port));
            }
            return Err(err);
        }
        let set = |level, name, value: libc::c_int| {
            libc::setsockopt(
                s,
                level,
                name,
                (&value as *const libc::c_int).cast(),
                size_of::<libc::c_int>() as libc::socklen_t,
            ) == 0
        };
        let mut addr: libc::sockaddr_in6 = std::mem::zeroed();
        addr.sin6_family = libc::AF_INET6 as libc::sa_family_t;
        addr.sin6_port = port.to_be();
        // `SO_REUSEADDR` as std sets it: a restart binds again beside connections in TIME_WAIT.
        let ok = set(libc::IPPROTO_IPV6, libc::IPV6_V6ONLY, 0)
            && set(libc::SOL_SOCKET, libc::SO_REUSEADDR, 1)
            && libc::bind(
                s,
                (&addr as *const libc::sockaddr_in6).cast(),
                size_of::<libc::sockaddr_in6>() as libc::socklen_t,
            ) == 0
            && libc::listen(s, 128) == 0;
        if !ok {
            let err = fail();
            libc::close(s);
            return Err(err);
        }
        Ok(TcpListener::from_raw_fd(s))
    }
}

/// See the other `listen_exclusive`.
#[cfg(windows)]
pub fn listen_exclusive(port: u16) -> std::io::Result<TcpListener> {
    use windows_sys::Win32::Networking::WinSock::{WSAEAFNOSUPPORT, WSAEPROTONOSUPPORT};
    match listen_exclusive_on(port, true) {
        Err(e) if matches!(e.raw_os_error(), Some(WSAEAFNOSUPPORT | WSAEPROTONOSUPPORT)) => {
            listen_exclusive_on(port, false)
        }
        r => r,
    }
}

/// An exclusive listener on `[::]:port` (dual-stack) when `v6`, else on `0.0.0.0:port`.
#[cfg(windows)]
fn listen_exclusive_on(port: u16, v6: bool) -> std::io::Result<TcpListener> {
    use std::os::windows::io::FromRawSocket;
    use windows_sys::Win32::Networking::WinSock::{
        AF_INET, AF_INET6, INVALID_SOCKET, IPPROTO_IPV6, IPPROTO_TCP, IPV6_V6ONLY,
        SO_EXCLUSIVEADDRUSE, SOCK_STREAM, SOCKADDR, SOCKADDR_IN, SOCKADDR_IN6, SOCKET_ERROR,
        SOL_SOCKET, WSA_FLAG_NO_HANDLE_INHERIT, WSA_FLAG_OVERLAPPED, WSADATA, WSAGetLastError,
        WSASocketW, WSAStartup, bind, closesocket, listen, setsockopt,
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
        let family = if v6 { AF_INET6 } else { AF_INET };
        let s = WSASocketW(
            i32::from(family),
            SOCK_STREAM,
            IPPROTO_TCP,
            std::ptr::null(),
            0,
            WSA_FLAG_OVERLAPPED | WSA_FLAG_NO_HANDLE_INHERIT,
        );
        if s == INVALID_SOCKET {
            return Err(fail());
        }
        let set = |level, name, value: i32| {
            setsockopt(
                s,
                level,
                name,
                (&value as *const i32).cast(),
                size_of::<i32>() as i32,
            ) != SOCKET_ERROR
        };
        // Both addresses all zeros: the wildcard.
        let mut v4: SOCKADDR_IN = std::mem::zeroed();
        v4.sin_family = AF_INET;
        v4.sin_port = port.to_be();
        let mut v6addr: SOCKADDR_IN6 = std::mem::zeroed();
        v6addr.sin6_family = AF_INET6;
        v6addr.sin6_port = port.to_be();
        let (addr, len) = if v6 {
            (
                (&v6addr as *const SOCKADDR_IN6).cast::<SOCKADDR>(),
                size_of::<SOCKADDR_IN6>(),
            )
        } else {
            (
                (&v4 as *const SOCKADDR_IN).cast::<SOCKADDR>(),
                size_of::<SOCKADDR_IN>(),
            )
        };
        let ok = (!v6 || set(IPPROTO_IPV6, IPV6_V6ONLY, 0))
            && set(SOL_SOCKET, SO_EXCLUSIVEADDRUSE, 1)
            && bind(s, addr, len as i32) != SOCKET_ERROR
            && listen(s, 128) != SOCKET_ERROR;
        if !ok {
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

/// This machine's own addresses with their on-link prefix lengths, of every interface that is
/// up and is neither loopback nor a tunnel (Linux: nor point-to-point), for `ui::on_link`
/// (second look W4). Empty when the system cannot say.
#[cfg(not(windows))]
pub fn interface_prefixes() -> Vec<(IpAddr, u8)> {
    let mut out = Vec::new();
    let mask_len = |bytes: &[u8]| bytes.iter().map(|b| b.count_ones()).sum::<u32>() as u8;
    // SAFETY: the list `getifaddrs` gives is walked while it lives and freed once; each address
    // and mask is read as the structure its family names.
    unsafe {
        let mut list: *mut libc::ifaddrs = std::ptr::null_mut();
        if libc::getifaddrs(&mut list) != 0 {
            return out;
        }
        let mut p = list;
        while !p.is_null() {
            let ifa = &*p;
            p = ifa.ifa_next;
            let flags = ifa.ifa_flags as libc::c_int;
            if flags & libc::IFF_UP == 0
                || flags & (libc::IFF_LOOPBACK | libc::IFF_POINTOPOINT) != 0
                || ifa.ifa_addr.is_null()
                || ifa.ifa_netmask.is_null()
            {
                continue;
            }
            match i32::from((*ifa.ifa_addr).sa_family) {
                libc::AF_INET => {
                    let a = &*ifa.ifa_addr.cast::<libc::sockaddr_in>();
                    let m = &*ifa.ifa_netmask.cast::<libc::sockaddr_in>();
                    let ip = Ipv4Addr::from(u32::from_be(a.sin_addr.s_addr));
                    let len = mask_len(&m.sin_addr.s_addr.to_ne_bytes());
                    out.push((IpAddr::V4(ip), len));
                }
                libc::AF_INET6 => {
                    let a = &*ifa.ifa_addr.cast::<libc::sockaddr_in6>();
                    let m = &*ifa.ifa_netmask.cast::<libc::sockaddr_in6>();
                    let ip = Ipv6Addr::from(a.sin6_addr.s6_addr);
                    out.push((IpAddr::V6(ip), mask_len(&m.sin6_addr.s6_addr)));
                }
                _ => {}
            }
        }
        libc::freeifaddrs(list);
    }
    out
}

/// See the other `interface_prefixes`.
#[cfg(windows)]
pub fn interface_prefixes() -> Vec<(IpAddr, u8)> {
    use windows_sys::Win32::Foundation::{ERROR_BUFFER_OVERFLOW, NO_ERROR};
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER, GAA_FLAG_SKIP_FRIENDLY_NAME,
        GAA_FLAG_SKIP_MULTICAST, GetAdaptersAddresses, IF_TYPE_SOFTWARE_LOOPBACK, IF_TYPE_TUNNEL,
        IP_ADAPTER_ADDRESSES_LH,
    };
    use windows_sys::Win32::NetworkManagement::Ndis::IfOperStatusUp;
    use windows_sys::Win32::Networking::WinSock::{
        AF_INET, AF_INET6, AF_UNSPEC, SOCKADDR_IN, SOCKADDR_IN6,
    };
    let flags = GAA_FLAG_SKIP_ANYCAST
        | GAA_FLAG_SKIP_MULTICAST
        | GAA_FLAG_SKIP_DNS_SERVER
        | GAA_FLAG_SKIP_FRIENDLY_NAME;
    let mut out = Vec::new();
    // 8-byte aligned, as the adapter records it holds need; grown when the system asks.
    let mut buf = vec![0u64; 2048];
    // SAFETY: the buffer is as long as the size passed; the list is read only after the call
    // succeeded and while the buffer lives; each address is read as the structure its family
    // names.
    unsafe {
        let mut size = (buf.len() * 8) as u32;
        let mut tries = 0;
        loop {
            let ret = GetAdaptersAddresses(
                u32::from(AF_UNSPEC),
                flags,
                std::ptr::null(),
                buf.as_mut_ptr().cast(),
                &mut size,
            );
            match ret {
                NO_ERROR => break,
                ERROR_BUFFER_OVERFLOW if tries < 3 => {
                    buf = vec![0u64; (size as usize).div_ceil(8)];
                    tries += 1;
                }
                _ => return out,
            }
        }
        let mut adapter = buf.as_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>();
        while !adapter.is_null() {
            let a = &*adapter;
            adapter = a.Next;
            if a.OperStatus != IfOperStatusUp
                || a.IfType == IF_TYPE_SOFTWARE_LOOPBACK
                || a.IfType == IF_TYPE_TUNNEL
            {
                continue;
            }
            let mut u = a.FirstUnicastAddress;
            while !u.is_null() {
                let unicast = &*u;
                u = unicast.Next;
                let sa = unicast.Address.lpSockaddr;
                if sa.is_null() {
                    continue;
                }
                let ip = match (*sa).sa_family {
                    AF_INET => {
                        let v4 = &*sa.cast::<SOCKADDR_IN>();
                        IpAddr::V4(Ipv4Addr::from(u32::from_be(v4.sin_addr.S_un.S_addr)))
                    }
                    AF_INET6 => {
                        let v6 = &*sa.cast::<SOCKADDR_IN6>();
                        IpAddr::V6(Ipv6Addr::from(v6.sin6_addr.u.Byte))
                    }
                    _ => continue,
                };
                out.push((ip, unicast.OnLinkPrefixLength));
            }
        }
    }
    out
}

/// Windows: the text of every inbound firewall rule (`netsh advfirewall firewall show rule
/// name=all dir=in verbose`) and of the profiles in use (`netsh advfirewall show
/// currentprofile`), for `doctor::firewall_note`; an error when `netsh` cannot be run or fails.
/// The arguments are constant: nothing from outside goes into the commands. Elsewhere there is
/// no firewall Beacon knows how to ask.
pub fn firewall_rules() -> Result<(String, String)> {
    if !cfg!(windows) {
        bail!("no firewall to ask on this system");
    }
    let run = |args: &[&str]| -> Result<String> {
        let out = Command::new("netsh")
            .args(args)
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()?;
        if !out.status.success() {
            bail!("netsh exited with {}", out.status);
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    };
    Ok((
        run(&[
            "advfirewall",
            "firewall",
            "show",
            "rule",
            "name=all",
            "dir=in",
            "verbose",
        ])?,
        run(&["advfirewall", "show", "currentprofile"])?,
    ))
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

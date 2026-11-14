//! The daemon's local socket: a named pipe on Windows, an abstract Unix socket on Linux.
//! Both are namespaced names, so there is no socket file to go stale.

use interprocess::ConnectWaitMode;
use interprocess::local_socket::{
    GenericNamespaced, Listener, ListenerOptions, Name, Stream, ToNsName,
};
use std::io;
use std::path::Path;
use std::time::{Duration, Instant};

/// `beacon-<16 hex>`, from a stable hash (FNV-1a) of the home folder's identity string, so
/// different homes never share a daemon and every build of Beacon computes the same name.
pub fn socket_name(home: &Path) -> String {
    let id =
        crate::git::identity(home).unwrap_or_else(|_| home.to_string_lossy().replace('\\', "/"));
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for b in id.bytes() {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    format!("beacon-{hash:016x}")
}

fn name(home: &Path) -> io::Result<Name<'static>> {
    socket_name(home).to_ns_name::<GenericNamespaced>()
}

/// Binds the home's name. Fails with `AddrInUse` when it is already bound: that is the
/// single-instance lock.
pub fn listen(home: &Path) -> io::Result<Listener> {
    ListenerOptions::new()
        .name(name(home)?)
        .create_sync()
        .map_err(|e| {
            // Windows refuses a second first-instance pipe of the same name with access denied.
            if cfg!(windows) && e.kind() == io::ErrorKind::PermissionDenied {
                io::Error::new(io::ErrorKind::AddrInUse, e)
            } else {
                e
            }
        })
}

/// Connects to the home's daemon. Fails at once when nothing is listening; retries for up to
/// five seconds while the name exists but no instance is free (the daemon is busy accepting,
/// or on Windows is stopping and finishing a request), then gives up.
pub fn connect(home: &Path) -> io::Result<Stream> {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match try_connect(home) {
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
                ) && Instant::now() < deadline =>
            {
                std::thread::sleep(Duration::from_millis(10));
            }
            r => return r,
        }
    }
}

/// One connection attempt that waits for nothing; `TimedOut` when every pipe instance is busy.
/// The local-socket connect ignores the wait mode on Windows and waits for a free instance
/// without a bound, which lasts until a stopping daemon exits, so the pipe is opened directly.
#[cfg(windows)]
fn try_connect(home: &Path) -> io::Result<Stream> {
    use interprocess::os::windows::named_pipe::{DuplexPipeStream, local_socket, pipe_mode};
    use std::os::windows::io::OwnedHandle;
    let pipe = DuplexPipeStream::<pipe_mode::Bytes>::connect_by_path_with_wait_mode(
        format!(r"\\.\pipe\{}", socket_name(home)),
        ConnectWaitMode::Timeout(Duration::ZERO),
    )?;
    let handle =
        OwnedHandle::try_from(pipe).map_err(|_| io::Error::other("the pipe handle is shared"))?;
    let stream = local_socket::Stream::try_from(handle)
        .map_err(|_| io::Error::other("not a pipe handle"))?;
    Ok(Stream::from(stream))
}

#[cfg(not(windows))]
fn try_connect(home: &Path) -> io::Result<Stream> {
    interprocess::local_socket::ConnectOptions::new()
        .name(name(home)?)
        .wait_mode(ConnectWaitMode::Timeout(Duration::ZERO))
        .connect_sync()
}

# 0006: The daemon talks newline-delimited JSON over an interprocess socket, on blocking threads

- **Date:** 2026-11-14
- **Status:** accepted

## Context

The spec has one long-running daemon per machine that owns the index and serves every agent session through a thin client over a "local socket". Wave 1.3 builds only the transport and the lifecycle: start on demand, one instance, request and response, clean stop, and restart when the binary was rebuilt. It must work the same on Windows and Linux (decision 0002), and a crashed daemon must not leave anything behind that blocks the next start.

## Decision

- **Blocking I/O, one thread per connection.** No async runtime. There are a handful of sessions per machine, each holding one connection, so threads are cheap and the code stays plain.
- **The `interprocess` crate with a namespaced name**: a named pipe on Windows, an abstract Unix socket on Linux. The name is `beacon-<16 hex>`, an FNV-1a hash of the Beacon home's identity string, so two homes never share a daemon and every build computes the same name. There is no socket file, so nothing goes stale after a crash. Binding a name that is already bound fails, and that is the single-instance lock.
- **Newline-delimited JSON.** `{"id", "method", "params"}` in, `{"id", "result"}` or `{"id", "error"}` out, many requests per connection, answered in order. Easy to read in a log and to drive by hand.
- **Restart on a changed executable.** `ping` reports the size and modification time of the daemon's executable, taken at start. A client whose own executable differs sends `shutdown`, waits for the name to be free, and starts a new daemon.
  - 2026-11-14: it now waits for the old daemon's process (pid from `ping`) to exit, up to 15 seconds, instead of for the name. On Linux the abstract name is free as soon as the listener is dropped, while requests in progress still run, so a second daemon could start beside one still writing `index.db`. The MCP process does the same before reconnecting after a lost connection.

## Consequences

- On Windows, a child made through `std::process::Command` inherits every inheritable handle of its parent, not only the stdio it is given, and a process's handles are often inheritable copies of its own parent's pipes. A detached daemon holding one keeps that pipe open, so whoever reads the other end never sees it close: the detachment test hung, and so did a `cargo test | grep` run. Clearing the inherit flag on the caller's own stdio was not enough, because the copies passed down from further up have unknown handle values. `spawn.rs` therefore calls `CreateProcessW` directly with handle inheritance off, which needs `windows-sys` (already in the tree through `interprocess`) as a Windows-only dependency.
- Clients racing to start the daemon each spawn one; all but one exit with "already running". A late loser could bind after the winner stopped and leave a daemon nobody knew about (seen once in the race test). A client whose spawned process is not the daemon it reached now waits for that process to exit before returning.
- The daemon runs in its home folder, so it does not lock the caller's working folder on Windows.
- In integration tests the current executable is the test binary, so the client also has `Client::connect_exe(home, exe)` and `spawn_detached` takes the executable; `Client::connect(home)` passes the current executable.
- `shutdown` wakes the blocking accept loop by connecting to its own socket. Connections that are idle when the daemon stops are not waited for; only requests already being handled are.
- 2026-11-14: a request that arrives on an open connection while the daemon stops is no longer answered "the daemon is stopping": the connection is closed instead. The MCP process reconnects after a lost connection but returned that answer to the agent as a failed tool call, so every session's call failed while a rebuilt binary replaced a daemon that was finishing another session's request.
- A handler panic is caught and answered as an error. The default panic hook still prints it to stderr, which for a detached daemon goes nowhere.
- On Windows the daemon is started with `CREATE_BREAKAWAY_FROM_JOB` when the caller's job allows it, so closing one terminal or agent session does not take the shared daemon with it. On Linux it gets its own process group.
- 2026-11-17 ([decision 0039](0039-daemon-outlives-sessions-and-stable-page.md)): when the caller's job refuses breakaway, the daemon is created through WMI's `Win32_Process.Create`, outside every job of the caller, instead of inside the caller's job, which killed it when the session ended; only if WMI fails is it started inside the job as before.
- 2026-11-17 (fourth audit, S3): the transport now serves its own user only. On Linux an abstract socket has no file and no permissions, so any local user could connect and call every method, `ui` included (which returns the page's address with its token); the daemon now reads each accepted connection's peer credentials (`SO_PEERCRED`, through `interprocess`'s `peer_creds`) and closes a connection whose effective uid is not its own, with a line in `daemon.log`. On Windows the pipe's default access list already kept other users from sending requests (they could open it for reading only: `D:(A;;FA;;;SY)(A;;FA;;;BA)(A;;FA;;;<user>)(A;;FR;;;WD)(A;;FR;;;AN)`, read on this machine); it is now created with `D:P(A;;GA;;;<user>)(A;;GA;;;SY)`, so other users cannot open it at all. Both checks live in `src/ipc.rs`. Not covered: another user who binds the name first (while no daemon runs) makes this user's daemon fail to start, and its clients would talk to that process; the client does not check the server's identity.

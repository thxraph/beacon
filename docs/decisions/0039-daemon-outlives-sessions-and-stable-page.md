# 0039: A daemon refused breakaway from the caller's job is started through WMI, and the page keeps one address across daemon starts

- **Date:** 2026-11-17
- **Status:** accepted

## Context

On the user's Windows machine (2026-11-17) every running Beacon process, the daemon included, was inside a job object. The daemon's parent was a `beacon serve --mcp` whose parent was `claude.exe -p …`, a Claude Code session launched by another app. `spawn.rs` asks for `CREATE_BREAKAWAY_FROM_JOB` and, when the job refuses it, started the daemon again without it, inside the session's job. When that session ended (or an agent's shell that had run `beacon ui` was recycled), the job took the daemon with it: `daemon.log` had a `start` line and no `stop` line, at least twice in 12 hours.

The next tool call started a new daemon, but without the page: only `beacon ui` started the HTTP listener, each time on a new port with a new token (decision 0028). So the user's page link died with every session that ended, until someone ran `beacon ui` again.

Checked on that machine before deciding: a process created by WMI's `Win32_Process.Create` has `WmiPrvSE.exe` as parent and is in no job (`IsProcessInJob` false) even when the caller is in one; when `Win32_ProcessStartup.EnvironmentVariables` is given, the new process gets exactly that environment, not the caller's and not the user's default one (`BEACON_TRACE` from the client reached the daemon).

## Decision

- **Breakaway first, WMI second, the caller's job last.** `spawn.rs` still creates the daemon with `CREATE_BREAKAWAY_FROM_JOB` first, so a caller in no job, or in a job that allows breakaway, sees no change. When that fails, WMI's `Win32_Process.Create` creates `"<exe>" daemon` with `CurrentDirectory` the home and a `Win32_ProcessStartup` of `CreateFlags = DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP` (no console, no Ctrl-C from another console), `ShowWindow = SW_HIDE`, and `EnvironmentVariables` = the caller's environment with `BEACON_HOME` set to the home, the same block today's `CreateProcessW` passes. Its `ProcessId` is returned as the pid, so the client's wait (`SPAWN_WAIT`, 15 s) and its race check are unchanged. If WMI fails in any way, one line goes to `daemon.log` and the daemon is created inside the caller's job as before, so Beacon is never worse off than before this change.
- **WMI through the `windows` crate (0.62, Windows only).** `windows-sys` has the COM functions but not the COM interfaces, so calling `IWbemLocator`, `IWbemServices` and `IWbemClassObject` through it would mean hand-written vtables. The `windows` crate is Microsoft's binding for exactly these interfaces; only the features `Win32_System_Com`, `Win32_System_Ole`, `Win32_System_Rpc`, `Win32_System_Variant` and `Win32_System_Wmi` are turned on. COM runs on a thread of its own (multithreaded apartment, initialised and uninitialised there), so the caller's thread keeps whatever COM state it had. `CoSetProxyBlanket` sets impersonation, which WMI needs to create a process as the caller.
  - Rejected: the `wmi` crate (a serde layer over the same `windows` crate; its method calls do not obviously cover an embedded `Win32_ProcessStartup` object); `powershell Invoke-CimMethod` (a second process taking a second or more to start, subject to execution and language-mode policies, and the environment would have to cross a command line); `wmic` (removed from current Windows 11); the Task Scheduler (no pid back, a task to clean up, and the task's environment is not the caller's).
- **The home reaches a brokered daemon through its environment**, as it does today: `BEACON_HOME` is one of the `EnvironmentVariables` entries. No hidden argument was needed, and `BEACON_HOME` keeps its meaning for every command.
- **The page's port and token are remembered in `<home>/ui.json`** (`{"port": …, "token": "…"}`) the first time `beacon ui` starts the listener. From then on `daemon::run` calls `ui::resume` once the socket is bound, and every daemon start serves the page again on that port with that token, whoever started the daemon. `beacon ui` prints the same address. When the port is taken at start, the listener binds a port the system picks, keeps the token, writes the new port and logs it. A file that does not parse, or holds no 64-hex token and nonzero port, counts as absent.
- **The token's protections.** The file is written through a temporary file and renamed; on Linux the temporary file is created with mode 600. On Windows it takes the home folder's access rules. The token is never written to `daemon.log`. The access rules of decision 0028 (127.0.0.1 only, token in the query and in `X-Beacon-Token`, compared in constant time, Host and Origin checks, the four headers, no CORS) are unchanged.
- **Stopping the page for good** is deleting `ui.json` and stopping the daemon; no new command.

## Consequences

- A daemon started from a session that is later closed keeps running and keeps serving every other session, and the user's bookmark keeps working across daemon restarts, a rebuilt binary included.
- A brokered daemon's parent is `WmiPrvSE.exe`, not the client, and it is in no job at all: closing the terminal or session that started it never stops it; `beacon daemon --stop` does. Daemons that tests start on this machine are brokered too, so a test that does not stop its daemon leaves it running after the test run instead of dying with the shell's job.
- On Windows, starting a brokered daemon costs one WMI call (tens to a few hundred milliseconds, inside the client's start-up wait).
- The token now outlives the daemon, on disk. Anyone who can read `ui.json` (the same user, and on Windows the administrators) can use the page's API whenever a daemon runs; decision 0028 already accepted that the same user can read the printed address. Deleting the file retires the token.
- A port another program takes while the daemon is stopped moves the page; the bookmark then needs `beacon ui` once.
- `src/desktop.rs`, already OS-specific for the page, also holds the user-only file write (`write_private`), so `ui.rs` stays free of OS-specific code.
- The `windows` crate adds to the Windows build's compile time; the release binary grew by 41 KB (33,274,880 to 33,316,864 bytes, against the installed build of `dev`). Linux builds are unchanged.

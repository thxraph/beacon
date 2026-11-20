# 0049: The hook keeps starting through `beacon` and clap: its start costs about 6 ms over an empty program, the rest of what Claude Code times is not Beacon's

- **Date:** 2026-11-20
- **Status:** accepted

## Context

Every tool call the `PreToolUse` matcher takes (`Bash|PowerShell|Grep|Read|Agent|Task` and Beacon's own tools, decision [0044](0044-answer-for-the-callers-worktree.md)) starts `beacon.exe hook pre-tool`. A look at three days of logs put that at 72 to 86 ms per call on the development machine (Windows), and the question was whether the 35 MB binary, its DLLs or clap make most of it, and whether a fast path before clap or a small `beacon-hook` binary would win it back. The rule chosen beforehand: build a fast path in `main` if it gets within about 10 ms of an empty program, else a separate binary if it saves 30 ms or more over that, else change nothing and record why.

How it was measured: release builds; a parent process spawns the hook the way Claude Code does (exec form, decision [0021](0021-init-and-doctor.md): no shell; stdin piped and written, stdout read to the end, wait), 60 timed runs after 3 untimed ones, each set run twice (the second set within 0.3 ms of the first on Windows, 0.05 ms on Linux); the input is a `Bash` call the hook does not act on (`cargo build`), so it prints nothing and connects to nothing; a scratch `BEACON_HOME`. The variants: (a) `fn main(){}`; (b) `beacon hook pre-tool` as it is; (c0) the same binary returning on the first line of `main`; (c) the same binary calling the hook before clap and before the panic hook (a fast path); (d) a `[[bin]] beacon-hook` whose `main` only reads stdin and calls `hook::pre_tool`. (c0), (c) and (d) were experiments and are not in the code. Windows: this machine, Rust 1.99.1, a parent written in Rust and one in Node 24 (Claude Code is a Node program). Linux: linuxbox, Rust 1.100.0, inside a run folder, while another load ran there (load average 4 to 7 on 10 cores).

| Variant | Windows, Rust parent: median / p90 ms | Windows, Node parent | Linux, Rust parent |
| --- | --- | --- | --- |
| (a) empty program | 7.3 / 7.7 | 18.2 / 19.5 | 0.56 / 0.62 |
| (b) `beacon hook pre-tool` today | 13.1 / 13.5 | 24.2 / 26.3 | 1.42 / 1.62 |
| (c0) `beacon`, return on `main`'s first line | 12.2 / 12.8 | | 1.05 / 1.14 |
| (c) fast path before clap | 12.5 / 13.2 | | 1.17 / 1.28 |
| (d) `beacon-hook` binary | 10.8 / 11.2 | 21.9 / 22.7 | 0.63 / 0.67 |

Sizes: `beacon.exe` 35.5 MB (`.text` 11.6 MB, `.rdata` 23.3 MB), `beacon-hook.exe` 22.5 MB, the empty program 0.12 MB; on Linux 39.4 MB, 2.0 MB and 0.44 MB. What runs before `main` on Windows: no delay-loaded DLLs and no initialisers of Beacon's own (the TLS directory is Rust's standard one, present in the empty program too), but `beacon.exe` imports 25 DLLs where the empty program imports 10: among them `ole32`, `oleaut32`, `combase` and `propsys` (the `windows` crate's WMI start of the daemon, decision [0039](0039-daemon-outlives-sessions-and-stable-page.md)), `shell32` (the home folder), `ws2_32`, `iphlpapi`, `advapi32` and `userenv`. Loading those and mapping the image is the 5 ms between (a) and (c0); clap, the panic hook and the hook's own work on an ignored call are under 1 ms more. tree-sitter's grammars and SQLite are static tables and code that an ignored call never touches.

What Claude Code itself records: each hook result in a session log carries `durationMs`. Over the session logs of the last three days (numbers only), `beacon hook pre-tool` took a median 39 ms for `Bash` (286 calls, p90 86, p99 451), 40 for `Read` (156, p90 115), 44 for `Grep` (48, p90 137) and 48 for `Agent` (444, p90 126, a brief included). An isolated Node parent sees 24 ms, an empty program 18 ms from the same parent; the rest is Claude Code's own work around the spawn and whatever else the machine runs at that moment, the same for any program it starts.

One more cost, paid once per binary rather than per call: the first start of a freshly written executable on Windows waits for the antivirus to scan it. Five fresh copies each (a random tail so each is a new file): the empty program 0.4 to 5.1 s, `beacon.exe` 2.4 to 6.3 s, `beacon-hook.exe` 1.0 to 4.9 s; the next starts of the same file take the times above. The session logs hold two `pre-tool` calls that hit the hook's 5-second timeout (2026-11-16 and 2026-11-20); a first start after an install is a likely cause, not a proven one.

## Decision

- **No change in behaviour.** The hook is still `beacon hook pre-tool` through clap. Today's path is already within 6 ms of the empty program on Windows (13.1 against 7.3) and within 1 ms on Linux, so the rule's first branch holds without a fast path; the fast path would save 0.6 ms on Windows (5% of the process, about 1.5% of what Claude Code times) for a second dispatch to keep identical to clap's.
- **No `beacon-hook` binary.** It saves 2.3 ms over the fast path on Windows (0.5 ms on Linux), far from the 30 ms the rule asked for, and would cost a second binary to build, install, copy at each upgrade, write into the hook entries and recognise in `doctor` and `init --uninstall`.

## Consequences

- The 72 to 86 ms are not in Beacon's start: about 13 ms is the process (7 of them any program's), about 11 ms more is a Node parent's spawn, and the rest is Claude Code and the machine's load. Making `beacon` start faster cannot win more than about 6 ms per call on Windows; fewer hook calls (a narrower matcher) or less work in each is where any further gain would be.
- The DLLs `beacon.exe` imports for the daemon's start, the page and `doctor` are loaded by every hook too. If a later change adds a heavier import (a DLL with costly initialisation), measure (a) against (b) again the way described above.
- After each install the first hook calls can wait seconds for the antivirus's scan of the new 35 MB binary, up to the hook's 5-second timeout; a timed-out `PreToolUse` hook is a non-blocking error, so the tool call goes ahead without a note. A smaller hook binary would shorten that scan but not remove it; the first `beacon` command after an install pays it, and the update steps in [install.md](../install.md) already end with one (`beacon ui --no-open`), so a session's hook pays it only when that step was skipped or a session called a tool in between.

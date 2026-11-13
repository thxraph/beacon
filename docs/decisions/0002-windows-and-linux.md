# 0002: Beacon runs on Windows and Linux

- **Date:** 2026-11-13
- **Status:** accepted

## Context

The spec describes a personal tool on one machine and says "local socket" without naming a platform. Development happens on Windows 11. The requirement added on 2026-11-13: Beacon stays a local binary, and it must also work on Linux.

## Decision

- Every change must pass the format check, the lint and the tests on both Windows and Linux before it is merged into `dev`.
- OS-specific code lives only in named places: `src/bench.rs` (the shell helper: `cmd /C` on Windows, `sh -c` elsewhere), and, from M1, `src/ipc.rs` (socket name) and `src/daemon/spawn.rs` (detached start).
- The daemon's local socket will use the `interprocess` crate: a named pipe on Windows, a Unix socket on Linux. tokio has no Unix sockets on Windows.
- Paths are stored repo-relative with `/`. Folder identities are canonical absolute paths with `/` and no Windows `\\?\` prefix.
- The Linux check runs on `linuxbox` (see [development.md](../development.md)). The development machine has no WSL and no Docker.

## Consequences

- Tests must not depend on where cargo puts build products: Rust 1.100 on Linux and 1.99 on Windows lay out `target/` differently, which broke a test that guessed a path.
- Tests that need a shell command use ones that exist on both systems (`git`, `mkdir`).
- The two machines run different Rust versions (1.99.1 and 1.100.0), so a lint new in one can fail there alone. This has happened once (unused dependency).

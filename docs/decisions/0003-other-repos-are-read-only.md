# 0003: Beacon never writes into another repo

- **Date:** 2026-11-13
- **Status:** accepted

## Context

Beacon's first target, monorepo, is a live shared repo with about 94 worktrees and many running agent sessions. The spec already says Beacon writes nothing into shared repos. The benchmark needs working copies it can check out, install packages in and run tests in, which would have meant adding worktrees to monorepo. The instruction on 2026-11-13: monorepo and every other repo are read-only.

## Decision

- Beacon, its tests, the people and the agents working on it only read from other repos: `git log`, `git show`, file reads. No worktrees, checkouts, installs, test runs or files created inside them, git metadata included.
- The index layer opens repos read-only in effect: it never writes a refreshed git index back and takes no locks. A test compares the `.git` folder before and after a sync.
- The benchmark works on a private copy. For monorepo that is a bare repo at `~/.beacon/bench/monorepo/repo.git`, fetched from monorepo's `origin/main`, with throwaway worktrees under `~/.beacon/bench/monorepo/work/`.
- Tests in this repo create their own repos in temp folders. No code or log content from other repos is committed here.

## Consequences

- The private copy goes stale; fetch into it again when newer commits are needed for tasks.
- A fresh worktree needs its packages installed on every run (about a minute for monorepo), which adds wall-clock time but no tokens.
- Benchmark runs must not reach shared systems either: the suite blocks `ssh`, `git push` and `git fetch`, loads no MCP servers and ignores the repo's own Claude Code settings (see [benchmark.md](../benchmark.md)).

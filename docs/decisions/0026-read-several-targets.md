# 0026: `read` takes several targets in one call

- **Date:** 2026-11-14
- **Status:** accepted

## Context

Two real Claude Code sessions with Beacon attached called `locate` and then opened the code with `sed -n` over several ranges, or with the built-in Read tool (8 calls for 4 ranges). They never used Beacon's `read`. `read` took one target per call, so it was the slower way to open four pointers.

We also had no figure for what `read` served compared with reading the same files whole.

## Decision

- `read` takes `target` (with `symbol`) and `targets`, a list. On the command line further targets are `--and <target>`. A target is a pointer line, `path:start-end`, or `path#symbol` (the task pack form). Both go through the existing resolution in `src/read.rs`.
- The answer is each target's single-target answer, in order, separated by one empty line. A target that fails gives its error as one line in its place and does not fail the others. A single-target call answers exactly as before.
- Budget: an explicit `budget` is for the whole answer. Without one it is the answer budget times the number of targets, at most four times the answer budget. Targets are served in order, each from what is left. When what is left cannot hold a target's header and its first three lines, that target and the rest are named on one last line: `… N more left out (budget B): a.ts:3-9, b.ts#f`.
- Why this budget: one target keeps today's budget, so nothing changes for it. Growing with the count means four pointers are not squeezed into the budget of one. The cap keeps one call from flooding the context. Serving in order means the first target is never cut to make room for a later one, which matches how the agent asked.
- Session dedup stays per target. `again` applies to all of them. The ledger still has one row per call.
- State step 5 adds `ledger.full_bytes`: for a `read` call, the total bytes of the whole files its targets resolved to, each distinct file once, also when the answer was the dedup marker. Failed targets count nothing; other tools leave it NULL.
- `beacon ledger` shows one line when some row has the figure: the tokens `read` served against the tokens of the whole files (bytes / 4), and the share.

## Consequences

- An agent can open all the pointers from one `locate` in one call. The routing rule and the tool description say so.
- `full_bytes` is a comparison, not a measured saving. It says what reading the same files whole would have cost. It does not say the agent would have done that: it might have read a range, or nothing. It is worded that way in the report.
- The `…` lines are not counted against the budget, as with every other cut, so an answer can pass the budget by those lines.
- Rows written before step 5 have no figure, so the line covers only calls made since.

## Changes

- **2026-11-17:** A target can be a plain path of a file in the view, in `target`, in `targets` and on the command line. The tool definition already said "Pointer, path or path#symbol", but a path was refused with `not a pointer: ... (expected path:start-end)`, and real agents gave up on Beacon for the shell after it. A plain path is turned into the pointer `path:1-<last line>` and goes through the same resolution, so the header, budget cut, session dedup and `full_bytes` are those of that pointer. Order of parsing: a pointer if `pointer::parse` accepts it (so `x:1-2` is always lines 1-2 of `x`); a path if the whole target names a file in the view (so a file named with `#` or `:` is read whole); `path#symbol` if it holds `#`; else a path, with `<path> is a folder, not a file` for a folder and `<path> is not a file in this worktree` for anything else not in the view. Paths are normalised as everywhere else (`\` to `/`, a leading `./` dropped); a trailing `/` is dropped too.
- **2026-11-17, fourth audit (M7 to M10):** `path:N` (a line number, as `grep -n` writes it) is read as `path:N-N`, and another target ending in `:` and digits or `-` gets an error naming the forms `read` takes, instead of `is not a file in this worktree`. A target starting with an absolute path inside the worktree (either slash, any case of the drive letter) is read as its repo-relative path; one outside answers `<path> is outside this worktree (<root>)`. By plain path, an empty file answers its header alone (`path:1-0  [hash]  (empty file)`), and a file with NUL bytes in its first 8 KB or that is not UTF-8 is refused with a one-line reason.
- **2026-11-17, fourth audit, second look (F5):** M7 and M8 missed some forms. A target's absolute path is now also read in the forms Windows and Git Bash write: `\\?\C:\…` and `\\.\C:\…` without the prefix, `\\?\UNC\host\share\…` as `\\host\share\…`, this machine's administrative share (`\\localhost\c$\…`, `\\127.0.0.1\c$\…`) as `c:\…`, and `/c/…` as `c:/…` when the worktree root has a drive letter (`rules::absolute`, the translation the hooks use). A path outside the root by its text that exists on a drive is compared once more as the system resolves it (`git::identity`), which covers 8.3 short names (`C:\Users\NAME~1\…`) and junctions; only on that failure path, and never for a share, whose lookup can wait on the network. Other UNC paths compare by text, so they work when the worktree itself is on that share. `.` and `..` parts are resolved inside the worktree, in absolute and relative paths; a `..` above the root answers `is outside this worktree`. `path:L:C` (line and column, as compilers print them) reads line L. A plain path to text that is not UTF-8 is now served with its odd bytes replaced, as a pointer to it always was, instead of refused with "it is not UTF-8": the two forms agreed on nothing, and the replaced characters are visible to the agent; NUL bytes in the first 8 KB are still refused by path.

# 0008: Locate answers with one-line pointers ranked in four stages, and the daemon refreshes at most every 2 seconds

- **Date:** 2026-11-14
- **Status:** accepted

## Context

Wave 1.4 builds the first two tools that answer from the index, `locate` and `read`, and makes the daemon serve them. The point of the product is that an agent asking "where is X" gets a few lines it can act on instead of file dumps, under a hard token budget (800 by default, from the spec), so answers must be terse, a known identifier must come back first, and a pointer must name a symbol precisely enough to open just that symbol. Line numbers go stale as soon as a file is edited, and several worktrees of one repo share one index, so a pointer must say which content it was built from.

## Decision

- **One pointer is one line:** `<path>:<start>-<end>  <signature>  # <doc>  [<hash7>]`, parts separated by two spaces. The signature is the stored one without `export` or `export default`; a method gets its class before its name (`Cart.total(): number`). The symbol's kind is not printed in its own column: it is already in the signature (`class Cart`, `function f()`, `interface Shape`), so a separate field would only cost tokens. The doc part is left out when there is none. A text hit outside any symbol shows the matching line (at most 160 characters), a file hit shows `file`.
- **The hash is the first 7 hex characters of the blob** the pointer was built from. `read` serves the range only when it still matches the file in the caller's worktree; otherwise it looks the old blob up by that prefix, finds the symbol that started at the pointer's line, and returns the same-named symbol of the current file marked `(moved)`, or a `stale pointer` error. Old line numbers are never served against new content.
- **Four stages, scored:** symbol name equal to the whole query (100, or 90 ignoring case); name equal to, starting with or containing a term (80, 60, 45, +10 per further term found in name, signature or doc); full-text hits pointed at the smallest enclosing symbol (35 plus up to 15 for more matching lines, 25 for a line outside any symbol, at most 3 per file, from the 30 best blobs); file paths containing a term (20). A path containing a term adds 8. Stage-1 hits always rank first. Ties: exported, code before test, shorter path, path, line. One pointer per path and start line.
- **The budget cut** adds lines in rank order while the estimated tokens (bytes / 4) stay within the budget, always at least one, then says how many were left out. `read` cuts the same way and names the range to read next.
- **The daemon refreshes the calling worktree before `locate` and `read`** (sync plus indexing of new blobs), unless it did so less than `BEACON_REFRESH_MS` ago (default 2000 ms, `0` for always). `index` always refreshes. One `Store` behind one mutex serves every request.

## Consequences

- An agent can go from `locate` to `read` without the line numbers drifting under it: either the content is the same, or `read` follows the symbol, or it says plainly that the pointer is stale.
- The refresh window trades freshness for speed: inside it, an edit made a moment ago is not seen by `locate`, and `read` of an overlay file edited since the last refresh fails with "try again" instead of answering. Agents usually locate, then read, then edit, so a 2-second window covers the burst of calls in one turn; an editor that saves and immediately queries may see the previous state.
- On a generated repo of 3,000 small TypeScript files (debug build, Windows, the machine also running a benchmark), the median `locate` over 50 calls was 78 ms with refresh disabled and 148 ms with `BEACON_REFRESH_MS=0`; the refresh adds about 70 ms. A release build gave 26 ms and 44 ms. The time without refresh is dominated by broad queries: `Service` matches 3,000 symbol names and `label helper` matches the text of every file, against 36 ms for a specific identifier. Queries that match everything are where to look first if this gets slow.
- The trigram full-text query is ranked over every blob in the store, including other worktrees' blobs, before the caller's view is applied. That is cheap with one repo and grows with the number of repos indexed.
- One pointer per path and start line means a file hit (line 1) loses to a symbol that also starts on line 1. A file that already has symbol pointers still gets its own `file` line when its path matches; that costs one line per such file.
- The blob's kind is the one `filekind` gave the first path that introduced it, so identical content under a test path and a code path counts as whichever came first.
- Two CLI processes starting the daemon at once each spawn one, and the one that loses the socket race exits. It used to open the store first: on a fresh `index.db` it saw no schema version and dropped the tables the winner had just created ("no such table: repo", seen in the two-worktree test). The handler now opens the store on its first request, which only the daemon that bound the socket receives.
- The daemon answers one request at a time. That keeps the store simple and is fine for a handful of sessions; a slow refresh of one worktree delays the others.

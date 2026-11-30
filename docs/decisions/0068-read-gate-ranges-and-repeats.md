# 0068: The whole read's deny leads to a ranged read of the symbols the agent was after, and a file with no outline yet is still checked for repeats

- **Date:** 2026-11-30
- **Status:** accepted

## Context

The read gate (decision [0048](0048-read-gate.md)) works on its first job: whole reads of indexed code over 16 KB fell to 105 in 7 days (318 in the 3 days before it). Two figures from the user's logs looked like leaks:

- After 234 whole-read denies, 93 times the agent then read a range and 117 times it read the whole file again (the deny holds a read back once, so the second whole read passes). The deny's text was the file's outline (up to 40 symbols) and a paragraph saying how to read a range or, if needed, the whole file again.
- `beacon misses` counted 163 repeat whole reads (2.2 MB) of a file the same session or subagent run had already read whole with no edit in between, against only 14 `gate-repeat` denies.

And a gap seen in the tests since decision [0060](0060-refresh-off-the-lock.md) (refresh off the lock): while a refresh has synced an edited file but not yet indexed its new content, the index has no outline of the file, and `hint.rs` treated "no outline" as "not gated": the read was neither checked nor recorded, so its repeat went through.

**Measured on a consistent copy of the user's home and the session logs** (read-only, a scratch script beside `beacon misses`, aggregates only). The repeats as `misses` counts them (the built-in `Read` without `offset` and `limit` of a file an earlier such `Read` of the same run named, no `Edit`, `Write`, `MultiEdit` or `NotebookEdit` of it between), classified by what the earlier read returned and by the file:

| Cause | 7 days to 2026-11-30 20:15 UTC | The gate's life (2026-11-20 12:00 UTC on) |
| --- | --- | --- |
| The whole read again right after the gate held back the first: the first returned only the deny, so this is the first time the file came back (the deny-once rule, by design) | 74 (1.89 MB) | 89 (2.27 MB) |
| An image read again (a screenshot: no text), or an empty file | 50 (0 KB of text) | 71 |
| Not gated by design: a file that is not code or test (8 in the first window: 6 other files, 2 Markdown), or of 16 KB or less (2) | 10 (48 KB) | 14 |
| Read again after a failed read (over `Read`'s size limit) | 0 | 1 |
| A gated file read again after a read that returned it | **0** | **0** |
| Total | 134 (1.93 MB) | 175 |

`misses`' own count for its window was the same 134 (the brief's 163 came from an earlier window; at 14:40 UTC the same day it was 145, 81 of them after a deny). No repeat of a range went through either (the same `offset` and `limit` after a read that returned them: 0 in both windows), and no agent retried a read after a `gate-repeat` deny. So the 14 `gate-repeat` denies are low because real repeats are rare, not because they leak. None of the candidate causes (another agent id, the read recorded as what the tool returned, range against whole, a refresh treated as a new version, the hook's 150 ms, the daemon not running) produced a repeat that went through in these logs; the deny-once rule is the whole of it, and that is the gate's own retry. `misses` counts that retry as a repeat because it cannot tell a deny from a read in the log's shape of the call; this decision does not change `misses` (another wave works there).

The whole-read denies, followed in the transcripts (124 of the period's `Read` denies are in logs that hold the following calls): next, 57 read the whole file again, 42 read a range, 20 used Beacon's `read`. 22 of the 124 came after a `locate` in the same run that had pointed into the file, and 40 more after a `locate` query with a word that one of the file's named symbols holds. Of the 42 ranged reads, 18 overlapped a symbol named like a word of the run's recent queries (of the 24 where such a word or a pointer was known), 7 a pointer.

A side finding, not a repeat: over the gate's life, 31 first whole reads of a gated file (0.96 MB) went ahead without a deny, about 9 of them in a worktree made just before (few or no hook rows there yet); the logs do not tell the rest apart (a view not up to date, an outline not taken as the file on disk, the hook's wait). Left as it is.

## Decision

- **The whole read's deny leads with the ranged reads of the one or two symbols the agent most likely wants** (`hint::wanted`, at most 2), each as `- <name> <start>-<end>[ (why)]: Read with offset <start> and limit <lines>, or Beacon's read with <path>#<name>`: the smallest symbol holding the lines a pointer of the agent's last `locate` answers named in the file (`(your last locate pointed here)`); else one whose name holds a word of its last `locate` queries, the name itself first (`(named like your last locate query)`); filled up with the largest. A symbol spanning more than half the file is not offered (reading it would be reading the file) unless every symbol does. The head stays `Beacon: <path> has <N> lines[, most of them in ...].`, followed by `This whole read was held back to save context: read only the part you need, for example:`; after the picks, `Other symbols: ...` (the rest, largest first, up to 40), `Any lines: Beacon's read with <path>:<start>-<end>.`, then the line on what the same read tried again does, unchanged. Within the 1,500 bytes (`DENY_MAX`): other symbols are dropped from the end and counted, then the second pick; a reason that cannot fit is no deny (as before, a file with no symbol is not held back). An example, with synthetic names:

  ```
  Beacon: src/cart.ts has 420 lines, most of them in Cart 1-400. This whole read was held back to save context: read only the part you need, for example:
  - Cart.applyDiscount 61-90 (your last locate pointed here): Read with offset 61 and limit 30, or Beacon's read with src/cart.ts#Cart.applyDiscount
  - Cart.render 91-300 (named like your last locate query): Read with offset 91 and limit 210, or Beacon's read with src/cart.ts#Cart.render
  Other symbols: Cart.total 10-60, helper 401-420. Any lines: Beacon's read with src/cart.ts:<start>-<end>.
  If you really need all of it, read the whole file again: the same read goes ahead the second time.
  ```

- **The daemon keeps what each agent's `locate` calls asked and pointed to** (`Gates::located` and `Gates::recent`, in `src/gate.rs`, beside the gate's state): per session and `agent_id`, the newest 32 pointers per worktree root (an answer's best one newest, each with its hash, the file's blob prefix; one without a hash is not kept) and the newest 12 query words across worktrees (3 or more characters, lower case, without `locate`'s stop words such as `where` and `the`), forgotten with the session (clear, compact, 24 hours idle, a restart). Only a `locate` call the MCP process forwarded and the daemon paired with the pre-tool hook's `caller` record by its tool-use id names its agent (decision 0044); an unpaired call is not kept. The session is the record's, the hook's id: the MCP process keeps the id it was started with across a `/clear`, the hook's changes (audit 30 G1). The deny uses a pointer only when its hash is a prefix of the outline's blob: a pointer made before an edit moved the file's lines would name another symbol (audit 30 G3). Nothing is written to disk.
- **A file with no outline is still checked for repeats.** The gate now applies to every read the hook asks about (a `code` or `test` file over 16 KB on disk) that the repo does not keep out of the index (`never_index`), whatever the index holds of it: no outline because a refresh synced the new content and has not indexed it yet, because no walk has found the file yet, because the repo's own `.gitignore` ignores it, or because its indexed blob is not over 16 KB. A file of another git repo nested in the worktree is that repo's, not checked (and given no note) by the outer one's gate (audit 30 G2). Such a whole read goes ahead and is recorded (there is no outline to give, so no whole-read deny); the same read again, or lines it holds, is held back as a repeat. A `gate` request (a read that is not whole) looks no outline up at all: the repeat check never needed one. Waiting within the hook's deadline for the indexing was the other option; it would still miss the slow case and costs every whole read of a just-edited file.
- **Not changed:** the deny-once rule (a held-back read goes ahead when tried again; since the measured "repeats" are that retry, the lever is the deny's text, not a second deny); what a read is recorded as (`gate::returned`); `misses`' count.

## Consequences

- The agent is handed the exact ranged call for the part it was looking for in about half of the whole-read denies (those after a `locate` into the file or with a matching query word); elsewhere the largest symbols stand in, as the outline did. Whether this turns more of the insisting whole reads into ranged ones is for the next re-measure: compare `gate-then-whole` with `gate-then-ranged` per `gate-whole` before and after.
- `misses`' repeat count stays inflated by the deny's own retry (and by images); a fix there should count a repeat only when an earlier whole read of the file returned the file.
- A large code file the index does not hold (new, untracked and not walked yet, a blob too large to index) is now checked for repeats too; its first whole read is never held back.
- `ops.rs`'s `locate` takes the gate's lock once per paired call to keep the pointers: a few microseconds.

# 0075: No Beacon tool listing every occurrence of a text, measured on 14 days of searches

- **Date:** 2026-12-04
- **Status:** accepted

## Context

`beacon misses` (decision 0034) counted, over 2 days of the user's sessions, 1,002 "other text searches" (the built-in Grep and shell `grep`, `rg`, `git grep`, `Select-String`) returning 1.87 MB, about 467k tokens: the largest share of what agents still do around Beacon. The user approved measuring a Beacon tool that would answer them from the index before building one.

A throwaway prototype (never merged) took every text search of 14 days of logs in tracked repos from a scratch build of `misses`: 15,298 searches, 29.4 MB, about 525k tokens a day. It answered each it could from a scratch copy of the real index: lines grouped by file with the repo-relative path once, indentation trimmed, each line cut to 160 characters, the enclosing symbol's name once per file, files the profile hides left out, a budget of 2,000 or 4,000 tokens with a "N more in M files" tail, repeats in a session collapsed. Like for like (the 5,080 searches, 8.1 MB, whose grep run today on the index's files gives back what the agent got within 10%):

| | Share of what grep returned |
| --- | --- |
| Prototype at 4,000 tokens | 85% |
| Prototype at 2,000 tokens | 83% |
| The same changes applied to what agents actually received | 75% |

Of the saving: the path once per file 9 to 13%, the line cut and the indentation 7 to 11%, files the index hides 3%, the budget 1 to 2%, repeats about 0%; the symbol names add 3 to 4% back. The budget cut 1.6% of the searches at 2,000 tokens. 57% of the searches already limit their output (`| head`, `head_limit`), the median search returns 1.1 KB and the largest 20 hold 1.7% of the bytes. The prototype answered in a median 9 ms per search against 72 ms for `rg` started from the agent's shell.

Where such a tool would be worse: 27% of the searches (a third of the bytes) are mixed with `sed`, `ls`, `cat`, loops or `git grep <rev>`, which it cannot take; 7.5% of those it could serve had matches in files the index does not hold (`.txt`, `.json`, large `.sql`, `.toml`), which it would miss silently; in 672 searches the match starts past a line's 160th character, so a line must be cut around its match; about 20 used lookaround or backreferences.

## Decision

- No occurrences tool is built. At full use it would save 11 to 25% of text-search tokens, about 30k to 90k a day, almost all of it from the layout of the answer; that does not pay for a new tool, its routing rule and the hooks' wording, nor for the correctness trap of files the index does not hold.
- The MCP routing rule keeps "Grep only to list every occurrence of a string".
- If it is ever built, the smallest useful shape the measurement found: `occurrences` with `text`, `regex`, `path`, `glob`, `case`, `mode` (lines, files, count), `context` (0 to 3) and `budget` (2,000 by default, and `all` for a rename); each file's path once with its count, then `N: text` lines, each a 160-character window around the first match, no symbol names, a "… N more in M files" tail, and a line naming matches in files the index does not hold; it must read the text files the index skips.

## Consequences

- Text searches stay with grep and `rg`. Most of the layout saving is available without Beacon: `rg -n --heading` prints each path once. The user chose on 2026-12-04 not to ask agents for it for now: the routing rule has 4 tokens of room under its 700-token cap, the gain depends on agents following the tip, and `rg` may not be on the agents' shell `PATH`; if it is ever tried, the hook's note beside a grep call is the place, measured with `beacon misses`.
- A later look should start from `beacon misses`' table 6 and this record's figures; the probe's code was not kept.

## 2026-12-05: the volume counted again with every logs folder

The figures above came from `~/.claude/projects` only: the user's sessions also run from two other config folders, which `misses` reads since decision 0077. Counted with the installed 0.2.7 build (`beacon misses`, table 6's four search rows: names Beacon knows, names defined in more places, plain words, other text searches):

| Window | Searches | Bytes | Est. tokens a day |
| --- | --- | --- | --- |
| This record, 14 days, one folder | 15,298 | 29.4 MB | 525k |
| 14 days to 2026-12-05, every folder | 28,260 | 54.9 MB | 980k |
| 2 days to 2026-12-05, every folder | 8,757 | 17.9 MB | 2.24M |

At the measured 11 to 25%, a tool would save about 110k to 245k tokens a day on the 14 days, and 250k to 560k on the last 2, not 30k to 90k. This assumes the other folders' searches are like the first folder's (the same repos and the same agents), which was not measured again; the prototype was not rebuilt. The traps above (searches mixed with other commands, matches in files the index does not hold) are unchanged.


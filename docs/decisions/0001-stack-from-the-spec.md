# 0001: The stack and scope come from the spec

- **Date:** 2026-11-13
- **Status:** accepted

## Context

Beacon started from a written spec ("Beacon spec v1") with six choices already settled. They are recorded here so the repo carries them without the doc.

## Decision

- **Name:** Beacon; the command is `beacon`.
- **Language:** Rust. One static binary is the command line tool, the daemon and the MCP server.
- **Symbols:** tree-sitter, with TypeScript, TSX and SQL first. This makes `impact` approximate (import edges plus name matching).
- **Search:** SQLite full-text search with the trigram tokenizer. No embeddings in v1.
- **Target agent:** Claude Code. Other MCP clients can use the server later; hooks and the routing rule are written per agent.
- **State:** `~/.beacon/` (or the folder in `BEACON_HOME`). Nothing is written into the repos Beacon indexes.
- **Crate layout:** one Cargo package (the `beacon` binary plus library modules), not a workspace.
- **Token budgets:** tokens are estimated as bytes ÷ 4, to be calibrated against the ledger in M1.

## Consequences

- Indexing is fast and uniform across languages, but exact TypeScript references would need the TypeScript language service as a separate process.
- Search finds identifiers and substrings, not concepts. Revisit only if the M1 comparison shows `locate` missing concept queries.
- A dependency is added in the change that first uses it, so the binary only carries what is built.

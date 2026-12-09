//! The integration tests: one test binary, each test file a module of it (decision 0071).

#[path = "../common/mod.rs"]
mod common;

mod agents;
mod baseline;
mod bench;
mod board;
mod caller;
mod cli;
mod daemon;
mod docs;
mod docs_layout;
mod extractor_safety;
mod failures;
mod graph;
mod hook;
mod impact;
mod index;
mod index_size;
mod init;
mod json;
mod lenient;
mod locate;
mod mcp;
mod misses;
mod note;
mod occurrences;
mod ops;
mod pack;
mod php_imports;
mod profile;
mod prune;
mod python_imports;
mod repo;
mod run;
mod rust_imports;
mod schema;
mod served;
mod speed;
mod stats;
mod stop;
mod store;
mod ui;
mod update;
mod upgrade;
mod walk;

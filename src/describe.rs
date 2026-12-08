//! The card map's descriptions from the source (decision 0080, wave 1b): a file's leading comment
//! and a README's first paragraph, from the first 4 KB of the content the view holds (the object
//! database, or the working tree while it still has that content), whitespace collapsed and cut
//! at 160 characters, kept in memory per content hash. A file the profile's `never_index` matches
//! is never opened (the board leaves it out). The board puts them in `doc` fields, which
//! `ui::strip_source` empties for the LAN.

use crate::git::{Hash, Reader, WorktreeFiles};
use crate::store::File;
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

/// Bytes read from the start of a file.
const HEAD: usize = 4096;
/// Descriptions kept; when full, the kept ones are dropped.
const KEEP: usize = 20_000;

/// What the leading comment is read as.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Style {
    /// TypeScript and JavaScript: a first `/* … */` (`/** … */`) or `//` run.
    C,
    /// `//!` lines (or a `/*! … */` block).
    Rust,
    /// The module docstring.
    Python,
    /// A first `/** … */` after `<?php`.
    Php,
    /// `#` lines after the shebang.
    Shell,
    /// A README's first paragraph.
    Readme,
}

/// What overlay files are read through, opened on first need (`locate::view_bytes`).
pub(crate) type Worktree<'r> = Option<WorktreeFiles<'r>>;

/// Descriptions by content hash and style; `None` when the content has none.
type Kept = HashMap<(Hash, Style), Option<String>>;
static KEPT: LazyLock<Mutex<Kept>> = LazyLock::new(Default::default);

/// The leading comment of the file `f`, read through `reader`, if its language has one. The
/// caller leaves out the files the profile's `never_index` matches: they are never opened.
pub(crate) fn file_doc<'r>(
    reader: &'r Reader,
    worktree: &mut Worktree<'r>,
    f: &File,
) -> Option<String> {
    let ext = f.path.rsplit_once('.').map_or("", |(_, e)| e);
    let style = match ext {
        "ts" | "tsx" | "mts" | "cts" | "js" | "jsx" | "mjs" | "cjs" => Style::C,
        "rs" => Style::Rust,
        "py" | "pyi" => Style::Python,
        "php" => Style::Php,
        "sh" | "bash" | "zsh" => Style::Shell,
        _ => return None,
    };
    kept(reader, worktree, f, style)
}

/// The first paragraph of the README `f`, read through `reader`; as `file_doc`, never for a file
/// `never_index` matches.
pub(crate) fn readme_doc<'r>(
    reader: &'r Reader,
    worktree: &mut Worktree<'r>,
    f: &File,
) -> Option<String> {
    kept(reader, worktree, f, Style::Readme)
}

/// The README right in the folder `dir` (empty, or ending with `/`) of `view` (in path order).
pub(crate) fn readme_in<'v>(view: &'v [File], dir: &str) -> Option<&'v File> {
    ["README.md", "Readme.md", "readme.md"]
        .iter()
        .find_map(|name| {
            let path = format!("{dir}{name}");
            view.binary_search_by(|f| f.path.as_str().cmp(&path))
                .ok()
                .map(|i| &view[i])
        })
}

fn kept<'r>(
    reader: &'r Reader,
    worktree: &mut Worktree<'r>,
    f: &File,
    style: Style,
) -> Option<String> {
    let key = (f.hash, style);
    if let Some(doc) = KEPT.lock().unwrap_or_else(|e| e.into_inner()).get(&key) {
        return doc.clone();
    }
    // A file that cannot be read now, or whose content is no longer the view's, is not kept: the
    // next request tries again.
    let head = read_head(reader, worktree, f)?;
    let doc = match style {
        Style::Readme => readme(&head),
        style => leading(style, &head),
    }
    .and_then(|t| crate::board::one_line(&t));
    let mut kept = KEPT.lock().unwrap_or_else(|e| e.into_inner());
    if kept.len() >= KEEP {
        kept.clear();
    }
    kept.insert(key, doc.clone());
    doc
}

/// The first `HEAD` bytes of the content `f.hash` names, as text: a committed file's from the
/// object database, an overlay file's from the working tree only while it still has that hash
/// (as `locate::file_text` reads, without counting a miss: a description is no part of the
/// graphs `ops::graphs` keeps). `worktree` holds what overlay files are read through (the git
/// index and the filters), opened on first need and kept by the caller for the next file.
fn read_head<'r>(reader: &'r Reader, worktree: &mut Worktree<'r>, f: &File) -> Option<String> {
    let bytes = crate::locate::view_bytes(reader, worktree, f).ok()??;
    Some(String::from_utf8_lossy(&bytes[..bytes.len().min(HEAD)]).into_owned())
}

/// Whether a comment block is a licence or a tool's, which is passed over.
fn tooling(block: &str) -> bool {
    let lower = block.to_lowercase();
    [
        "copyright",
        "license",
        "licence",
        "spdx",
        "eslint",
        "@ts-",
        "prettier",
        "generated",
    ]
    .iter()
    .any(|w| lower.contains(w))
}

/// The text from its first line that is not blank up to the next blank line, or (in a doc
/// comment) its first `@tag` line.
fn first_paragraph(text: &str) -> String {
    text.lines()
        .map(str::trim)
        .skip_while(|l| l.is_empty())
        .take_while(|l| !l.is_empty() && !l.starts_with('@'))
        .collect::<Vec<_>>()
        .join(" ")
}

/// The first paragraph of the first comment block that is the language's file comment and no
/// licence's or tool's, looking only at the comments before the first line of code.
fn leading(style: Style, text: &str) -> Option<String> {
    let text = text.trim_start_matches('\u{feff}');
    if style == Style::Python {
        return docstring(text);
    }
    let mut lines = text.lines().map(str::trim).peekable();
    match (style, lines.peek()) {
        (Style::C | Style::Shell, Some(l)) if l.starts_with("#!") => {
            lines.next();
        }
        (Style::Php, Some(l)) if l.starts_with("<?php") => {
            lines.next();
        }
        _ => {}
    }
    let slashes = matches!(style, Style::C | Style::Rust | Style::Php);
    let hashes = matches!(style, Style::Shell | Style::Php);
    while let Some(line) = lines.next() {
        if line.is_empty() {
            continue;
        }
        let (doc, body) = if slashes && line.starts_with("/*") {
            let is_doc = match style {
                Style::Rust => line.starts_with("/*!"),
                Style::Php => line.starts_with("/**"),
                _ => true,
            };
            let mut body = Vec::new();
            // The end is looked for before the stars are trimmed, so `/**/` ends on its line.
            let clean = |s: &str| s.trim().trim_start_matches(['*', '!']).trim().to_string();
            let mut cur = &line[2..];
            loop {
                if let Some(end) = cur.find("*/") {
                    body.push(clean(&cur[..end]));
                    break;
                }
                body.push(clean(cur));
                match lines.next() {
                    Some(next) => cur = next,
                    None => break,
                }
            }
            (is_doc, body.join("\n"))
        } else if (slashes && line.starts_with("//")) || (hashes && line.starts_with('#')) {
            // A run of lines with the same marker: `//!` and `//` are two runs in Rust.
            let marker = match line {
                l if l.starts_with("//!") => "//!",
                l if l.starts_with("///") => "///",
                l if l.starts_with("//") => "//",
                _ => "#",
            };
            let is_doc = match style {
                Style::Rust => marker == "//!",
                Style::C => marker != "#",
                Style::Shell => true,
                _ => false,
            };
            let same = |l: &str| {
                l.starts_with(marker)
                    && (marker != "//" || !(l.starts_with("//!") || l.starts_with("///")))
            };
            let mut body = vec![line[marker.len()..].trim()];
            while let Some(next) = lines.peek().filter(|l| same(l)) {
                body.push(next[marker.len()..].trim());
                lines.next();
            }
            (is_doc, body.join("\n"))
        } else {
            return None;
        };
        if doc && !tooling(&body) {
            let para = first_paragraph(&body);
            if !para.is_empty() {
                return Some(para);
            }
        }
    }
    None
}

/// A Python module's docstring: the first statement, after the shebang, comments and blank
/// lines, when it is a string literal; none when it is a licence's or tool's.
fn docstring(text: &str) -> Option<String> {
    let mut rest = text;
    loop {
        let trimmed = rest.trim_start();
        if trimmed.starts_with('#') {
            rest = trimmed.split_once('\n').map_or("", |(_, r)| r);
        } else {
            rest = trimmed;
            break;
        }
    }
    let body = rest.trim_start_matches(['r', 'R', 'u', 'U']);
    let quote = ["\"\"\"", "'''", "\"", "'"]
        .into_iter()
        .find(|q| body.starts_with(q))?;
    let inner = &body[quote.len()..];
    let end = inner.find(quote).unwrap_or(inner.len());
    let doc = &inner[..end];
    if tooling(doc) {
        return None;
    }
    let para = first_paragraph(doc);
    (!para.is_empty()).then_some(para)
}

/// A README's first paragraph of text: headings, images and badges, HTML lines and fences
/// passed over.
fn readme(text: &str) -> Option<String> {
    let mut para: Vec<&str> = Vec::new();
    for line in text.trim_start_matches('\u{feff}').lines().map(str::trim) {
        if line.is_empty() {
            if para.is_empty() {
                continue;
            }
            break;
        }
        // A setext heading's underline: the lines above were the heading.
        if !para.is_empty() && line.chars().all(|c| c == '=' || c == '-') {
            para.clear();
            continue;
        }
        let skipped = ["#", "![", "[![", "<", "```", "~~~", "---", "==="]
            .iter()
            .any(|p| line.starts_with(p));
        if skipped && para.is_empty() {
            continue;
        }
        para.push(line);
    }
    (!para.is_empty()).then(|| para.join(" "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn leading_comments_per_language() {
        let c = |t| leading(Style::C, t);
        assert_eq!(
            c("/** Prices and\n * totals.\n *\n * More. */\nexport {}"),
            Some("Prices and totals.".into())
        );
        assert_eq!(
            c("#!/usr/bin/env node\n// Runs it.\n// Twice.\n\nmain();"),
            Some("Runs it. Twice.".into())
        );
        assert_eq!(c("/** Cart.\n * @param x it\n */"), Some("Cart.".into()));
        // An empty block ends on its line (audit 47 F4).
        assert_eq!(c("/**/\nexport const e = 1;"), None);
        assert_eq!(c("/***/\n// After.\nexport {}"), Some("After.".into()));
        // The licence and the tools' blocks are passed over, up to the first code line.
        assert_eq!(
            c("/* Copyright 2020 Shop */\n/* @ts-nocheck */\n// The cart.\nexport {}"),
            Some("The cart.".into())
        );
        assert_eq!(
            c("// SPDX-License-Identifier: MIT\nexport {}\n// Too late."),
            None
        );
        assert_eq!(c("import x from './x';\n/** After code. */"), None);
        let rust = |t| leading(Style::Rust, t);
        assert_eq!(
            rust("// Copyright.\n//! The store.\n//! Kept.\n\nuse x;"),
            Some("The store. Kept.".into())
        );
        assert_eq!(rust("/// An item.\npub fn f() {}"), None);
        assert_eq!(rust("//! First.\n//!\n//! Second."), Some("First.".into()));
        assert_eq!(
            leading(
                Style::Php,
                "<?php\n// tool\n/**\n * Orders.\n */\nnamespace App;"
            ),
            Some("Orders.".into())
        );
        assert_eq!(
            leading(Style::Php, "<?php\n/* Plain. */\nnamespace App;"),
            None
        );
        assert_eq!(
            leading(Style::Shell, "#!/bin/sh\n# Builds it.\n# Fast.\nset -e"),
            Some("Builds it. Fast.".into())
        );
        assert_eq!(
            docstring("#!/usr/bin/env python\n# coding\n\"\"\"The app.\n\nMore.\"\"\"\nimport os"),
            Some("The app.".into())
        );
        assert_eq!(docstring("'''Licensed under X.'''\n"), None);
        assert_eq!(docstring("import os\n\"\"\"Late.\"\"\""), None);
        assert_eq!(docstring("r'One line.'\n"), Some("One line.".into()));
    }

    #[test]
    fn a_readmes_first_paragraph() {
        assert_eq!(
            readme("# Shop\n\n[![build](x)](y)\n\nThe shop's\nfront.\n\nMore."),
            Some("The shop's front.".into())
        );
        assert_eq!(
            readme("Shop\n====\n\nSells things.\n"),
            Some("Sells things.".into())
        );
        assert_eq!(readme("# Only a heading\n"), None);
    }

    #[test]
    fn descriptions_are_kept_by_content_hash() {
        let dir = crate::test_folder::fresh(
            std::env::temp_dir().join(format!("beacon-describe-{}-kept", std::process::id())),
        );
        let git = |args: &[&str]| {
            let out = std::process::Command::new("git")
                .args(args)
                .current_dir(&dir)
                .output()
                .unwrap();
            assert!(out.status.success(), "{out:?}");
            let hex = String::from_utf8(out.stdout).unwrap();
            let hex = hex.trim();
            let mut hash = [0u8; 20];
            for (k, b) in hash.iter_mut().enumerate() {
                *b = u8::from_str_radix(hex.get(2 * k..2 * k + 2).unwrap_or("00"), 16).unwrap_or(0);
            }
            hash
        };
        git(&["init", "-q"]);
        git(&["config", "core.autocrlf", "false"]);
        std::fs::write(
            dir.join("a.ts"),
            "// One.
export {}
",
        )
        .unwrap();
        git(&["add", "a.ts"]);
        let one = git(&["hash-object", "a.ts"]);
        // The file changed on disk since the view was read (audit 47 F3).
        std::fs::write(
            dir.join("a.ts"),
            "// Two.
export {}
",
        )
        .unwrap();
        let two = git(&["hash-object", "a.ts"]);
        let c = crate::git::discover(&dir).unwrap();
        let reader = crate::git::SharedReader::open(&c).unwrap().reader();
        let f = File {
            path: "a.ts".into(),
            hash: one,
            overlay: false,
            blob_id: 1,
            kind: "code".into(),
            indexed: true,
            lines: 2,
        };
        // The content the hash names, not what the file holds now.
        assert_eq!(file_doc(&reader, &mut None, &f), Some("One.".into()));
        // An overlay file is read from disk only while it has the view's hash.
        let three = [3; 20];
        let stale = File {
            hash: three,
            overlay: true,
            ..f.clone()
        };
        assert_eq!(file_doc(&reader, &mut None, &stale), None);
        assert!(!KEPT.lock().unwrap().contains_key(&(three, Style::C)));
        let now = File {
            hash: two,
            overlay: true,
            ..f.clone()
        };
        assert_eq!(file_doc(&reader, &mut None, &now), Some("Two.".into()));
        // A file that cannot be read is not kept.
        let gone = File {
            path: "gone.ts".into(),
            hash: [9; 20],
            overlay: true,
            ..f
        };
        assert_eq!(file_doc(&reader, &mut None, &gone), None);
        assert!(!KEPT.lock().unwrap().contains_key(&([9; 20], Style::C)));
    }
}

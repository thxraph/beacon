//! The invariants of what an extractor returns (`Extracted`), for every language, present and
//! future. `Extractor::extract` checks them after every extraction in debug builds (a broken one
//! panics there, outside `contained`, so a test fails), and `tests/it/extractor_safety.rs` checks
//! them over every fixture and over deep inputs of every grammar.

use super::Extracted;
use super::uses::{Uses, WHOLE_FILE};
use std::collections::HashSet;

/// The first invariant `got`, extracted from `src`, breaks, described:
///
/// - each symbol has a name and lines `1 <= start <= end <=` the content's line count (its
///   pointer names lines that exist);
/// - each import specifier is listed once (the contract of decision 0041);
/// - each binding's and each export's specifier is byte for byte one of the imports: the graph
///   resolves only specifiers stored as import edges, so another one would resolve to nothing,
///   silently;
/// - each owner of a binding or a use, and each test-code position, names a symbol of the blob
///   (`WHOLE_FILE` aside): the symbol graph drops what names none, silently;
/// - the uses are sorted and each is listed once, the test-code positions too;
/// - no binding, export or use has an empty name, specifier or member;
/// - the `uses` row decodes back to what was encoded (`uses::Uses::encode`).
pub fn check(got: &Extracted, src: &[u8]) -> Result<(), String> {
    let lines = super::count_lines(src);
    for s in &got.symbols {
        if s.name.is_empty() {
            return Err(format!("a {} at line {} has no name", s.kind, s.start_line));
        }
        if s.start_line == 0 || s.start_line > s.end_line || s.end_line > lines {
            return Err(format!(
                "the {} {} has lines {}-{}, not within the content's {lines}",
                s.kind, s.name, s.start_line, s.end_line
            ));
        }
    }
    let mut imports: HashSet<&str> = HashSet::with_capacity(got.imports.len());
    for i in &got.imports {
        if !imports.insert(i) {
            return Err(format!("the import {i:?} is listed twice"));
        }
    }
    let count = got.symbols.len();
    let names_a_symbol = |owner: Option<u32>| owner.is_none_or(|k| (k as usize) < count);
    let u = &got.uses;
    for b in &u.bindings {
        if b.local.is_empty() || b.imported.is_empty() || b.spec.is_empty() {
            return Err(format!("the binding {b:?} has an empty name or specifier"));
        }
        if !imports.contains(b.spec.as_str()) {
            return Err(format!(
                "the binding {b:?} has a specifier that is not among the imports"
            ));
        }
        if !names_a_symbol(b.owner) {
            return Err(format!(
                "the binding {b:?} is owned by no symbol of the {count}"
            ));
        }
    }
    for e in &u.exports {
        if e.name.is_empty() || e.target.is_empty() || e.spec.as_deref() == Some("") {
            return Err(format!("the export {e:?} has an empty name or specifier"));
        }
        if e.spec.as_deref().is_some_and(|s| !imports.contains(s)) {
            return Err(format!(
                "the export {e:?} has a specifier that is not among the imports"
            ));
        }
    }
    for w in u.uses.windows(2) {
        if w[0] >= w[1] {
            return Err(format!(
                "the uses are not sorted and unique: {:?} before {:?}",
                w[0], w[1]
            ));
        }
    }
    for us in &u.uses {
        if us.name.is_empty() || us.member.as_deref() == Some("") {
            return Err(format!("the use {us:?} has an empty name or member"));
        }
        if !names_a_symbol(us.owner) {
            return Err(format!(
                "the use {us:?} is owned by no symbol of the {count}"
            ));
        }
    }
    for w in u.tests.windows(2) {
        if w[0] >= w[1] {
            return Err(format!(
                "the test-code positions are not sorted and unique: {} before {}",
                w[0], w[1]
            ));
        }
    }
    if let Some(t) = u
        .tests
        .iter()
        .find(|&&t| t != WHOLE_FILE && t as usize >= count)
    {
        return Err(format!(
            "the test-code position {t} names no symbol of the {count}"
        ));
    }
    if Uses::decode(&u.encode()).ok().as_ref() != Some(u) {
        return Err("the uses row does not decode to what was encoded".to_string());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::index::Symbol;
    use crate::index::uses::{Binding, Export, Use};

    fn symbol(name: &str, lines: (usize, usize)) -> Symbol {
        Symbol {
            name: name.into(),
            kind: "function",
            parent: None,
            signature: String::new(),
            start_line: lines.0,
            end_line: lines.1,
            exported: false,
            doc: None,
        }
    }

    fn sound() -> Extracted {
        Extracted {
            symbols: vec![symbol("f", (1, 2)), symbol("g", (3, 3))],
            imports: vec!["./a".into(), "./b".into()],
            uses: Uses {
                bindings: vec![Binding {
                    local: "a".into(),
                    imported: "a".into(),
                    spec: "./a".into(),
                    owner: Some(1),
                }],
                exports: vec![Export {
                    name: "*".into(),
                    target: "*".into(),
                    spec: Some("./b".into()),
                }],
                uses: vec![
                    Use {
                        owner: None,
                        name: "a".into(),
                        member: None,
                    },
                    Use {
                        owner: Some(0),
                        name: "a".into(),
                        member: Some("x".into()),
                    },
                ],
                tests: vec![1, WHOLE_FILE],
            },
        }
    }

    /// What a broken answer is reported with, and how to break the sound one.
    type Broken = (&'static str, fn(&mut Extracted));

    /// Each invariant, broken alone, is reported; the sound answer passes.
    #[test]
    fn each_broken_invariant_is_reported() {
        let src = b"a\nb\nc\n";
        assert_eq!(check(&sound(), src), Ok(()));
        let cases: Vec<Broken> = vec![
            ("has no name", |e| e.symbols[0].name.clear()),
            ("not within", |e| e.symbols[1].end_line = 4),
            ("not within", |e| e.symbols[1].start_line = 0),
            ("not within", |e| e.symbols[0].start_line = 3),
            ("listed twice", |e| e.imports.push("./a".into())),
            ("not among the imports", |e| {
                e.uses.bindings[0].spec = "./c".into()
            }),
            ("not among the imports", |e| {
                e.uses.exports[0].spec = Some("a".into())
            }),
            ("owned by no symbol", |e| e.uses.bindings[0].owner = Some(2)),
            ("owned by no symbol", |e| e.uses.uses[1].owner = Some(2)),
            ("empty name", |e| e.uses.bindings[0].local.clear()),
            ("empty name", |e| e.uses.exports[0].name.clear()),
            ("empty name", |e| e.uses.uses[0].name.clear()),
            ("empty name or member", |e| {
                e.uses.uses[1].member = Some(String::new())
            }),
            ("not sorted and unique", |e| e.uses.uses.reverse()),
            ("not sorted and unique", |e| {
                let first = e.uses.uses[0].clone();
                e.uses.uses.insert(0, first)
            }),
            ("not sorted and unique", |e| e.uses.tests.reverse()),
            ("names no symbol", |e| e.uses.tests[0] = 2),
        ];
        for (want, broken) in cases {
            let mut e = sound();
            broken(&mut e);
            let got = check(&e, src).unwrap_err();
            assert!(got.contains(want), "{got} (wanted {want:?})");
        }
    }
}

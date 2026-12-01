//! What a file's symbols use, as written: its import bindings, its exports that are not a
//! declaration, per symbol the names it refers to, and which symbols are test code. Stored as
//! one compact row per blob (`uses`), read whole to build the symbol graph. The forms are the
//! same for every language with imports (decisions 0031 and 0041).

use anyhow::{Result, bail};

/// `import d from 's'` is (`d`, `default`, `s`); `import { b as c }` is (`c`, `b`, `s`);
/// `import * as ns` is (`ns`, `*`, `s`). A local name `*` is a glob import (Rust's
/// `use a::*`): a name nothing else gives is looked up in the file it names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Binding {
    pub local: String,
    pub imported: String,
    pub spec: String,
    /// The symbol (by its position in the blob's symbols) whose uses alone the binding applies
    /// to: a dynamic import declared inside it. `None`: the whole file.
    pub owner: Option<u32>,
}

/// An export that is not a declaration: the exported name, the name it stands for, and the
/// specifier it comes from, if any (`export * from 's'` is (`*`, `*`, `s`)).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Export {
    pub name: String,
    pub target: String,
    pub spec: Option<String>,
}

/// A name a symbol (by its position in the blob's symbols) or the file itself (`None`) refers
/// to, with the member read from it when it is a namespace binding.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Use {
    pub owner: Option<u32>,
    pub name: String,
    pub member: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Uses {
    pub bindings: Vec<Binding>,
    pub exports: Vec<Export>,
    pub uses: Vec<Use>,
    /// The symbols (by position) whose lines are test code in a file that is not a test file:
    /// Rust's `#[cfg(test)]` items; `WHOLE_FILE` for all of the file.
    pub tests: Vec<u32>,
}

/// In `Uses::tests`: all of the file is test code (Rust's `#![cfg(test)]`), as the file a
/// `#[cfg(test)] mod tests;` names is.
pub const WHOLE_FILE: u32 = u32::MAX;

/// The name of a use whose member is read from the receiver of the method holding it (Rust's
/// `self.m()` and `Self::m()`, Python's `self.m` and `cls.m`, PHP's `$this->m()`, `self::m()`
/// and `static::m()`): the symbol graph reaches the items of that member of the owner's class
/// or type, never through a binding (decision 0069). As the local name of a binding owned by a
/// Rust `impl` item, the type that `impl` is for, written as a path (`impl api::User`).
pub const RECEIVER: &str = "Self";

/// The name of a use whose member is read from the bases of the owner's class, past the class
/// itself (Python's `super().m`): the symbol graph looks it up along the class's bases in their
/// order (decision 0070).
pub const SUPER: &str = "super";

/// How the member of a use starts when its name is a base of the owner class-like rather than a
/// use with a member, followed by the base's position (`^0` for the first): Python's
/// `class C(B, D)`, PHP's `extends B` and `use T;`, Rust's `impl Trait for Type` (owned by an
/// item of the block, else by the type) and `trait Sub: Super`. Members are identifiers, so
/// none starts so (decision 0070).
pub const BASE: &str = "^";

/// The member of a use whose name is a name a trait use of the owner class-like gives a trait's
/// method (PHP's `use T { x as y; }` stores `y`): a member of that name is not looked up past
/// that class-like along the bases, since it stands for the trait's `x` (decision 0070, audit 34
/// WO3).
pub const ALIAS: &str = "=";

/// The first byte of an encoded row.
const VERSION: u8 = 3;

impl Uses {
    pub fn is_empty(&self) -> bool {
        self.bindings.is_empty()
            && self.exports.is_empty()
            && self.uses.is_empty()
            && self.tests.is_empty()
    }

    /// The compact form: a version byte, a string table, then each list as indexes into it,
    /// all numbers as LEB128. An optional string or owner is stored plus one, 0 for none.
    pub fn encode(&self) -> Vec<u8> {
        let mut strings: Vec<&str> = Vec::new();
        let mut index: std::collections::HashMap<&str, u64> = Default::default();
        for s in self.strings() {
            if !index.contains_key(s) {
                index.insert(s, strings.len() as u64);
                strings.push(s);
            }
        }
        let mut out = vec![VERSION];
        varint(&mut out, strings.len() as u64);
        for s in &strings {
            varint(&mut out, s.len() as u64);
            out.extend_from_slice(s.as_bytes());
        }
        let at = |s: &str| index[s];
        varint(&mut out, self.bindings.len() as u64);
        for b in &self.bindings {
            for s in [&b.local, &b.imported, &b.spec] {
                varint(&mut out, at(s));
            }
            varint(&mut out, b.owner.map_or(0, |o| u64::from(o) + 1));
        }
        varint(&mut out, self.exports.len() as u64);
        for e in &self.exports {
            varint(&mut out, at(&e.name));
            varint(&mut out, at(&e.target));
            varint(&mut out, e.spec.as_deref().map_or(0, |s| at(s) + 1));
        }
        varint(&mut out, self.uses.len() as u64);
        for u in &self.uses {
            varint(&mut out, u.owner.map_or(0, |o| u64::from(o) + 1));
            varint(&mut out, at(&u.name));
            varint(&mut out, u.member.as_deref().map_or(0, |s| at(s) + 1));
        }
        varint(&mut out, self.tests.len() as u64);
        for &t in &self.tests {
            varint(&mut out, u64::from(t));
        }
        out
    }

    /// Every string the lists hold, in order.
    fn strings(&self) -> impl Iterator<Item = &str> {
        let b = self
            .bindings
            .iter()
            .flat_map(|b| [b.local.as_str(), b.imported.as_str(), b.spec.as_str()]);
        let e = self.exports.iter().flat_map(|e| {
            [
                Some(e.name.as_str()),
                Some(e.target.as_str()),
                e.spec.as_deref(),
            ]
            .into_iter()
            .flatten()
        });
        let u = self.uses.iter().flat_map(|u| {
            [Some(u.name.as_str()), u.member.as_deref()]
                .into_iter()
                .flatten()
        });
        b.chain(e).chain(u)
    }

    pub fn decode(bytes: &[u8]) -> Result<Uses> {
        let row = Row::decode(bytes)?;
        let s = |i: u32| row.str(i).to_string();
        Ok(Uses {
            bindings: row
                .bindings
                .iter()
                .map(|b| Binding {
                    local: s(b.local),
                    imported: s(b.imported),
                    spec: s(b.spec),
                    owner: b.owner,
                })
                .collect(),
            exports: row
                .exports
                .iter()
                .map(|e| Export {
                    name: s(e.name),
                    target: s(e.target),
                    spec: e.spec.map(s),
                })
                .collect(),
            uses: row
                .uses
                .iter()
                .map(|u| Use {
                    owner: u.owner,
                    name: s(u.name),
                    member: u.member.map(s),
                })
                .collect(),
            tests: row.tests,
        })
    }
}

/// A decoded row whose lists name their strings by index into one string table, read without
/// a string per reference. Equal strings of a row have one index (`encode` keeps each once).
#[derive(Debug, Default)]
pub struct Row {
    text: String,
    /// Where each string of the table ends in `text`; it starts where the one before ends.
    ends: Vec<u32>,
    pub bindings: Vec<RowBinding>,
    pub exports: Vec<RowExport>,
    pub uses: Vec<RowUse>,
    pub tests: Vec<u32>,
}

/// A `Binding` by string indexes.
#[derive(Debug, Clone, Copy)]
pub struct RowBinding {
    pub local: u32,
    pub imported: u32,
    pub spec: u32,
    pub owner: Option<u32>,
}

/// An `Export` by string indexes.
#[derive(Debug, Clone, Copy)]
pub struct RowExport {
    pub name: u32,
    pub target: u32,
    pub spec: Option<u32>,
}

/// A `Use` by string indexes.
#[derive(Debug, Clone, Copy)]
pub struct RowUse {
    pub owner: Option<u32>,
    pub name: u32,
    pub member: Option<u32>,
}

impl Row {
    /// The string at `i` of the table; `decode` checked every index.
    pub fn str(&self, i: u32) -> &str {
        let i = i as usize;
        let start = if i == 0 { 0 } else { self.ends[i - 1] as usize };
        &self.text[start..self.ends[i] as usize]
    }

    pub fn decode(bytes: &[u8]) -> Result<Row> {
        let mut r = Reader { bytes, at: 0 };
        if r.byte()? != VERSION {
            bail!("a stored uses row has an unknown version");
        }
        let n = r.count()?;
        let mut row = Row {
            ends: Vec::with_capacity(n),
            ..Row::default()
        };
        for _ in 0..n {
            let len = r.count()?;
            let end = r.at.checked_add(len).filter(|&e| e <= bytes.len());
            let Some(end) = end else {
                bail!("a stored uses row is cut short");
            };
            row.text
                .push_str(&String::from_utf8_lossy(&bytes[r.at..end]));
            row.ends.push(row.text.len() as u32);
            r.at = end;
        }
        let s = |i: u64| -> Result<u32> {
            if i < n as u64 {
                Ok(i as u32)
            } else {
                bail!("a stored uses row names a string it does not hold")
            }
        };
        let opt =
            |i: u64| -> Result<Option<u32>> { if i == 0 { Ok(None) } else { s(i - 1).map(Some) } };
        let owner = |o: u64| (o > 0).then(|| (o - 1) as u32);
        for _ in 0..r.count()? {
            row.bindings.push(RowBinding {
                local: s(r.num()?)?,
                imported: s(r.num()?)?,
                spec: s(r.num()?)?,
                owner: owner(r.num()?),
            });
        }
        for _ in 0..r.count()? {
            row.exports.push(RowExport {
                name: s(r.num()?)?,
                target: s(r.num()?)?,
                spec: opt(r.num()?)?,
            });
        }
        for _ in 0..r.count()? {
            row.uses.push(RowUse {
                owner: owner(r.num()?),
                name: s(r.num()?)?,
                member: opt(r.num()?)?,
            });
        }
        for _ in 0..r.count()? {
            let t = r.num()?;
            let Ok(t) = u32::try_from(t) else {
                bail!("a stored uses row holds a number that is too large");
            };
            row.tests.push(t);
        }
        Ok(row)
    }
}

fn varint(out: &mut Vec<u8>, mut n: u64) {
    loop {
        let b = (n & 0x7f) as u8;
        n >>= 7;
        if n == 0 {
            out.push(b);
            return;
        }
        out.push(b | 0x80);
    }
}

struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl Reader<'_> {
    fn byte(&mut self) -> Result<u8> {
        let Some(&b) = self.bytes.get(self.at) else {
            bail!("a stored uses row is cut short");
        };
        self.at += 1;
        Ok(b)
    }

    fn num(&mut self) -> Result<u64> {
        let mut n = 0u64;
        for shift in (0..64).step_by(7) {
            let b = self.byte()?;
            n |= u64::from(b & 0x7f) << shift;
            if b & 0x80 == 0 {
                return Ok(n);
            }
        }
        bail!("a stored uses row holds a number that is too long")
    }

    /// A length or count, which cannot exceed the bytes left.
    fn count(&mut self) -> Result<usize> {
        let n = self.num()?;
        if n > self.bytes.len() as u64 {
            bail!("a stored uses row holds an impossible count");
        }
        Ok(n as usize)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_row_round_trips() {
        let u = Uses {
            bindings: vec![Binding {
                local: "c".into(),
                imported: "b".into(),
                spec: "./s".into(),
                owner: Some(2),
            }],
            exports: vec![
                Export {
                    name: "*".into(),
                    target: "*".into(),
                    spec: Some("./s".into()),
                },
                Export {
                    name: "default".into(),
                    target: "foo".into(),
                    spec: None,
                },
            ],
            uses: vec![
                Use {
                    owner: None,
                    name: "c".into(),
                    member: None,
                },
                Use {
                    owner: Some(300),
                    name: "ns".into(),
                    member: Some("b".into()),
                },
            ],
            tests: vec![4, 300],
        };
        let bytes = u.encode();
        assert_eq!(Uses::decode(&bytes).unwrap(), u);
        assert!(Uses::decode(&bytes[..bytes.len() - 1]).is_err());
        assert!(Uses::decode(&[]).is_err());
    }
}

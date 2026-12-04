//! The pointer line: `<path>:<start>-<end>  <body>  [<hash7>]`.

use crate::git::Hash;
use anyhow::{Result, bail};

/// A parsed pointer. `hash` is the hex prefix it carried, lower case, if any.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pointer {
    pub path: String,
    pub start: usize,
    pub end: usize,
    pub hash: Option<String>,
}

pub fn hex(hash: &Hash) -> String {
    hash.iter().map(|b| format!("{b:02x}")).collect()
}

/// One pointer line; an empty `body` is left out.
pub fn format(path: &str, start: usize, end: usize, body: &str, hash: &Hash) -> String {
    let h = &hex(hash)[..7];
    if body.is_empty() {
        format!("{path}:{start}-{end}  [{h}]")
    } else {
        format!("{path}:{start}-{end}  {body}  [{h}]")
    }
}

/// The body for a symbol: its signature without a leading `export`, a method's name prefixed
/// with its class, and `  # <doc>` when it has a doc line.
pub fn symbol_body(signature: &str, name: &str, parent: Option<&str>, doc: Option<&str>) -> String {
    let sig = signature
        .strip_prefix("export default ")
        .or_else(|| signature.strip_prefix("export "))
        .unwrap_or(signature);
    let mut body = match parent {
        Some(p) => match word_at(sig, name) {
            Some(i) => format!("{}{p}.{}", &sig[..i], &sig[i..]),
            None => format!("{p}.{sig}"),
        },
        None => sig.to_string(),
    };
    if let Some(d) = doc.filter(|d| !d.is_empty()) {
        body.push_str("  # ");
        body.push_str(d);
    }
    body
}

/// `body` cut to `max` characters, with `…` after the cut when it was longer.
pub fn clip(body: &str, max: usize) -> std::borrow::Cow<'_, str> {
    match body.char_indices().nth(max) {
        Some((i, _)) => format!("{}…", &body[..i]).into(),
        None => body.into(),
    }
}

/// The byte offset of the first `name` in `sig` that no identifier character touches.
fn word_at(sig: &str, name: &str) -> Option<usize> {
    let ident = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || c == '_' || c == '$');
    sig.match_indices(name).map(|(i, _)| i).find(|&i| {
        !ident(sig[..i].chars().next_back()) && !ident(sig[i + name.len()..].chars().next())
    })
}

/// Parses a whole pointer line or just `path:start-end`, with or without `[hash]`.
pub fn parse(text: &str) -> Result<Pointer> {
    let mut rest = text.trim();
    let mut hash = None;
    if let Some(inner) = rest.strip_suffix(']')
        && let Some(open) = inner.rfind('[')
    {
        let h = &inner[open + 1..];
        if (4..=40).contains(&h.len()) && h.chars().all(|c| c.is_ascii_hexdigit()) {
            hash = Some(h.to_ascii_lowercase());
            rest = inner[..open].trim_end();
        }
    }
    let location = rest.split("  ").next().unwrap_or("").trim();
    let parsed = location.rsplit_once(':').and_then(|(path, range)| {
        let (a, b) = range.split_once('-')?;
        Some((path, a.parse::<usize>().ok()?, b.parse::<usize>().ok()?))
    });
    match parsed {
        Some((path, start, end)) if !path.is_empty() && start >= 1 && end >= start => Ok(Pointer {
            path: normalize(path),
            start,
            end,
            hash,
        }),
        _ => bail!("not a pointer: {text:?} (expected path:start-end)"),
    }
}

/// A path as the agent typed it, made repo-relative with `/`.
pub fn normalize(path: &str) -> String {
    let p = path.trim().replace('\\', "/");
    p.strip_prefix("./").unwrap_or(&p).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_and_parse_round_trip() {
        let h = [0xab; 20];
        let line = format(
            "src/a.ts",
            3,
            9,
            &symbol_body("export function f(): void", "f", None, Some("Does f.")),
            &h,
        );
        assert_eq!(
            line,
            "src/a.ts:3-9  function f(): void  # Does f.  [abababa]"
        );
        let p = parse(&line).unwrap();
        assert_eq!(
            p,
            Pointer {
                path: "src/a.ts".into(),
                start: 3,
                end: 9,
                hash: Some("abababa".into())
            }
        );
        assert_eq!(parse("src/a.ts:3-9").unwrap().hash, None);
        assert_eq!(
            parse("src/a.ts:3-9 [ABCDEF1]").unwrap().hash.unwrap(),
            "abcdef1"
        );
        assert!(parse("src/a.ts").is_err());
        assert!(parse("src/a.ts:9-3").is_err());
    }

    #[test]
    fn clip_cuts_at_characters_and_marks_the_cut() {
        assert_eq!(clip("short", 10), "short");
        assert_eq!(clip("exactly10!", 10), "exactly10!");
        assert_eq!(clip("élan vital", 4), "élan…");
        // A line built from a cut body still parses to its path, range and hash.
        let body = symbol_body("function f(a: string)", "f", None, Some("Does f.  [x]"));
        let line = format("src/a.ts", 3, 9, &clip(&body, 12), &[0xab; 20]);
        let p = parse(&line).unwrap();
        assert_eq!(
            (p.path.as_str(), p.start, p.end, p.hash.as_deref()),
            ("src/a.ts", 3, 9, Some("abababa"))
        );
    }

    #[test]
    fn methods_get_their_class() {
        assert_eq!(
            symbol_body("total(): number", "total", Some("Cart"), None),
            "Cart.total(): number"
        );
        assert_eq!(
            symbol_body("static create()", "create", Some("Cart"), None),
            "static Cart.create()"
        );
        assert_eq!(
            symbol_body("export default class App", "App", None, None),
            "class App"
        );
    }

    #[test]
    fn a_method_name_inside_a_modifier_is_not_matched() {
        assert_eq!(
            symbol_body("async sync(): Promise<void>", "sync", Some("Cart"), None),
            "async Cart.sync(): Promise<void>"
        );
        assert_eq!(
            symbol_body("get getter()", "getter", Some("A"), None),
            "get A.getter()"
        );
    }
}

//! Markdown sections: split by ATX headings, line by line, skipping fenced code blocks.

/// The format of the rows the indexer writes for Markdown contents, recorded per language in
/// `index.db` (decision 0067): raise it by one with any change to them, and pin the new digest
/// in `tests/it/extractor_safety.rs` (docs/adding-a-language.md).
pub(super) const FORMAT: i64 = 1;

/// One section of a Markdown file. Lines are 1-based and inclusive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Section {
    /// 1 to 6; 0 for the text before the first heading.
    pub level: u8,
    /// The headings from the top down to this one, joined with ` > `; `(top)` for level 0.
    pub trail: String,
    pub start_line: usize,
    /// The last line before the next heading of the same or a higher level.
    pub end_line: usize,
    /// The last line before the next heading of any level.
    pub own_end: usize,
}

/// Whether the path names a Markdown file (`.md`, `.mdx`, `.markdown`: its row of `LANGUAGES`).
pub fn is_markdown(path: &str) -> bool {
    super::grammar(path) == Some(super::Grammar::Markdown)
}

/// Whether a content of `kind` at `path` gets Markdown sections: a `docs` file
/// `is_markdown` takes (a Markdown file under a test folder is a `test` file, indexed as one).
/// The read gate outlines the same files (decision 0048, 2026-12-04).
pub fn keeps_sections(kind: &str, path: &str) -> bool {
    kind == "docs" && is_markdown(path)
}

/// The file's sections in line order.
pub fn sections(text: &str) -> Vec<Section> {
    let lines: Vec<&str> = text.lines().collect();
    let total = lines.len();
    let mut headings: Vec<(usize, u8, String)> = Vec::new();
    let mut fence: Option<(char, usize)> = None;
    for (i, line) in lines.iter().enumerate() {
        if let Some((c, n)) = fence {
            if closes_fence(line, c, n) {
                fence = None;
            }
            continue;
        }
        if let Some(open) = opens_fence(line) {
            fence = Some(open);
        } else if let Some((level, title)) = heading(line) {
            headings.push((i + 1, level, title));
        }
    }

    let mut out = Vec::new();
    let first = headings.first().map_or(total + 1, |h| h.0);
    if lines[..first - 1].iter().any(|l| !l.trim().is_empty()) {
        out.push(Section {
            level: 0,
            trail: "(top)".to_string(),
            start_line: 1,
            end_line: first - 1,
            own_end: first - 1,
        });
    }
    let mut stack: Vec<(u8, &str)> = Vec::new();
    for (k, (line, level, title)) in headings.iter().enumerate() {
        while stack.last().is_some_and(|(l, _)| l >= level) {
            stack.pop();
        }
        stack.push((*level, title));
        let next = |pred: &dyn Fn(u8) -> bool| {
            headings[k + 1..]
                .iter()
                .find(|h| pred(h.1))
                .map_or(total, |h| h.0 - 1)
        };
        out.push(Section {
            level: *level,
            trail: stack
                .iter()
                .map(|(_, t)| *t)
                .collect::<Vec<_>>()
                .join(" > "),
            start_line: *line,
            end_line: next(&|l| l <= *level),
            own_end: next(&|_| true),
        });
    }
    out
}

/// The line without up to three leading spaces; `None` if it is indented further.
fn unindent(line: &str) -> Option<&str> {
    let spaces = line.len() - line.trim_start_matches(' ').len();
    (spaces <= 3).then(|| &line[spaces..])
}

/// The level and title of an ATX heading line.
fn heading(line: &str) -> Option<(u8, String)> {
    let rest = unindent(line)?;
    let hashes = rest.len() - rest.trim_start_matches('#').len();
    if !(1..=6).contains(&hashes) {
        return None;
    }
    let after = &rest[hashes..];
    if !(after.is_empty() || after.starts_with([' ', '\t'])) {
        return None;
    }
    let mut title = after.trim();
    // A closing run of `#` counts only when it is the whole title or follows a space.
    let stripped = title.trim_end_matches('#');
    if stripped.is_empty() || stripped.ends_with([' ', '\t']) {
        title = stripped.trim_end();
    }
    Some((hashes as u8, title.to_string()))
}

/// The fence character and length if the line opens a fenced code block.
fn opens_fence(line: &str) -> Option<(char, usize)> {
    let rest = unindent(line)?;
    let c = rest.chars().next().filter(|c| *c == '`' || *c == '~')?;
    let n = rest.len() - rest.trim_start_matches(c).len();
    // A backtick fence's info string may not contain a backtick.
    (n >= 3 && !(c == '`' && rest[n..].contains('`'))).then_some((c, n))
}

fn closes_fence(line: &str, c: char, n: usize) -> bool {
    let Some(rest) = unindent(line) else {
        return false;
    };
    let run = rest.len() - rest.trim_start_matches(c).len();
    run >= n && rest[run..].trim().is_empty()
}

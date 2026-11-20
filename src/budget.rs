//! The token budget every answer is cut to.

/// The budget when a call gives none.
pub const DEFAULT_BUDGET: usize = 800;

/// Estimated tokens of `text`: its bytes divided by four, rounded up.
pub fn tokens(text: &str) -> usize {
    text.len().div_ceil(4)
}

/// `budget` held to `cap` when a call has one: the MCP process sends the largest budget that
/// fits Claude Code's limit, applied after each tool's default (decision 0045).
pub fn capped(budget: usize, cap: Option<usize>) -> usize {
    cap.map_or(budget, |c| budget.min(c))
}

/// `head` (left out when empty) and then `lines`, one per line, added in order while the
/// estimated tokens stay within `budget`, always at least one of `lines`. If any were cut, a
/// last line says how many: `… N more left out (budget B)`.
pub fn cut<I>(head: &str, lines: I, budget: usize) -> String
where
    I: IntoIterator<Item = String>,
    I::IntoIter: ExactSizeIterator,
{
    let lines = lines.into_iter();
    let total = lines.len();
    let mut out = head.to_string();
    let mut shown = 0;
    for line in lines {
        let len = if out.is_empty() {
            line.len()
        } else {
            out.len() + 1 + line.len()
        };
        if shown > 0 && len.div_ceil(4) > budget {
            break;
        }
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(&line);
        shown += 1;
    }
    if shown < total {
        out.push_str(&format!(
            "\n… {} more left out (budget {budget})",
            total - shown
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn four_bytes_a_token_rounded_up() {
        assert_eq!(super::tokens(""), 0);
        assert_eq!(super::tokens("abcd"), 1);
        assert_eq!(super::tokens("abcde"), 2);
    }
}

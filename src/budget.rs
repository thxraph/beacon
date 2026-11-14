//! The token budget every answer is cut to.

/// The budget when a call gives none.
pub const DEFAULT_BUDGET: usize = 800;

/// Estimated tokens of `text`: its bytes divided by four, rounded up.
pub fn tokens(text: &str) -> usize {
    text.len().div_ceil(4)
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

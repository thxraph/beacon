//! A pantry of jars, for the extractor's golden test.

use std::fmt;

mod shelf;

/// How many jars fit on one shelf.
pub const SHELF_SIZE: usize = 12;

pub(crate) static LABEL_PREFIX: &str = "jar-";

/// A jar with a lid.
///
/// The lid may be missing.
#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct Jar<T>
where
    T: Clone,
{
    contents: Vec<T>,
    lid: bool,
}

pub struct Weight(pub u32);

/** The state of a jar's seal. */
pub enum Seal {
    Open,
    Closed { since: u64 },
}

union Bits {
    whole: u32,
    halves: [u16; 2],
}

/// Something that can be stored.
pub trait Storable {
    /// The kind of label it takes.
    type Label;

    const SHELF: usize;

    /// Stores it.
    fn store(&self) -> bool;

    fn describe(&self) -> String {
        String::from("a thing")
    }
}

pub(crate) type Pantry = Vec<Jar<String>>;

impl<T> crate::pantry::Jar<T>
where
    T: Clone,
{
    /// Makes an empty jar.
    pub fn new() -> Self {
        fn helper() -> u8 {
            1
        }
        let _ = helper();
        Jar {
            contents: Vec::new(),
            lid: true,
        }
    }

    pub(crate) const EMPTY: usize = 0;

    async fn fill(&mut self, item: T) {
        let closure = |x: u8| x + 1;
        let _ = closure(1);
        self.contents.push(item);
    }
}

impl fmt::Display for Weight {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} g", self.0)
    }
}

#[macro_export]
macro_rules! jar {
    () => {
        Jar::new()
    };
}

pub unsafe extern "C" fn raw_count(
    ptr: *const u8,
    len: usize,
) -> usize {
    len
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_jar_has_a_lid() {
        assert!(Jar::<u8>::new().lid);
    }

    mod deeper {
        pub fn probe() {}
    }
}

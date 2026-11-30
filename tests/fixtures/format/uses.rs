//! A synthetic module of a crate, for the Rust imports and uses golden test.

use crate::store::{self, Store, sync::Run as Go};
use super::budget::tokens;
use self::inner::Helper;
pub use crate::kinds::{Kind, Other as Renamed};
use std::collections::HashMap;
use other_crate::Thing;
extern crate alloc_crate as ac;
use ac::Pool;
use crate::traits::Shape as _;

mod child;
pub mod nested;

/// Uses imported names, its own items and paths.
pub fn run(input: &str, count: usize) -> Store {
    let total = tokens(input) + count;
    let s = Store::open(total);
    store::files(&s);
    Go::start();
    helper();
    crate::budget::cut(input);
    beacon_core::api::call();
    let _ = MAX;
    assert_eq!(local_macro!(total), Kind::A);
    s.run();
    let map: HashMap<u8, u8> = HashMap::new();
    let Some(found) = map.get(&1) else {
        return s;
    };
    match found {
        Kind::B(n) => n,
        _ => 0,
    };
    s
}

const MAX: usize = 3;

fn helper() {
    use crate::deep::Tool;
    Tool::make();
    let pick = |x: Renamed| x;
}

macro_rules! local_macro {
    ($x:expr) => {
        Holder::new($x)
    };
}

pub struct Holder<T> {
    item: Thing,
    pool: Pool,
    extra: T,
}

pub trait Measure {
    fn size(&self) -> usize;
}

impl<T: Measure> Measure for Holder<T> {
    fn size(&self) -> usize {
        Holder::<T>::count() + MAX + self.extra.size()
    }
}

mod inner {
    use super::helper;

    pub struct Helper;

    pub fn call() {
        helper();
        super::run("", 1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runs() {
        run("a", 1);
        let x = MAX;
    }
}

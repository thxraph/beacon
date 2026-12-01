//! Traits as bases of types and traits (decision 0070): synthetic.
use crate::pricing::Priced;
use crate::ship;
use std::fmt::Display;

pub struct Cart;
pub struct Order;

pub trait Counted: Priced + Clone + 'static {
    fn count(&self) -> usize {
        self.price()
    }
}

pub trait Named: inner::Labelled + crate::tags::Tagged {}

impl Priced for Cart {
    fn price(&self) -> usize {
        self.twice()
    }
}

impl Counted for Cart {}

impl ship::Shipped for Order {
    const DAYS: usize = 2;
}

impl crate::tags::Tagged for Order {}

impl From<Cart> for Order {
    fn from(_c: Cart) -> Self {
        Order
    }
}

impl Display for Cart {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "cart")
    }
}

impl Clone for Order {
    fn clone(&self) -> Self {
        Order
    }
}

mod inner {
    pub trait Labelled {}

    impl Labelled for super::Cart {}
}

fn local() -> usize {
    struct Hidden;
    impl Priced for Hidden {
        fn price(&self) -> usize {
            0
        }
    }
    Cart::count(&Cart)
}

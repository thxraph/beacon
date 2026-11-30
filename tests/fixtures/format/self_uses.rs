//! Uses through `self` and `Self` (decision 0069): synthetic, for the golden tests.
use crate::api;
use crate::model::User;

pub struct Cart;
pub struct Order;

impl Cart {
    pub fn new() -> Cart {
        Cart
    }

    pub fn total(&self) -> usize {
        self.count() + Self::fee() + self.items.len() + (self.f)()
    }

    fn count(&self) -> usize {
        let add = |x: usize| self.fee_of(x);
        add(1) + self.count()
    }

    fn fee() -> usize {
        Self::LIMIT
    }

    fn fee_of(&self, x: usize) -> usize {
        assert!(self.check(x));
        format!("{}", self.label).len() + x
    }

    pub const LIMIT: usize = <Self as Priced>::BASE;

    fn nested(&self) -> usize {
        fn inner() -> usize {
            Self::fee()
        }
        struct Local;
        impl Local {
            fn go(&self) -> usize {
                self.total()
            }
        }
        inner() + self.generic::<u8>()
    }
}

impl Order {
    pub fn new() -> Order {
        Order
    }

    pub fn total(&self) -> usize {
        self.count() + <Cart as Priced>::price(&Cart::new())
    }
}

pub trait Priced {
    const BASE: usize;
    fn price(&self) -> usize;
    fn twice(&self) -> usize {
        self.price() * 2
    }
}

impl From<User> for api::User {
    fn from(u: User) -> Self {
        Self::build(u)
    }
}

impl crate::shop::Basket {
    fn put(&self) {
        crate::shop::Basket::empty();
    }
}

pub fn outside() -> usize {
    crate::order::Order::new().total() + super::pay::Fee::of(1)
}

mod inline {
    pub struct Crate;

    impl Crate {
        fn open(&self) {
            self.close()
        }
    }
}

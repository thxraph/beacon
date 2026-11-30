"""Uses through self, cls, super() and the class's name (decision 0069): synthetic."""
from shop.base import Base
from shop import models


class Cart(Base):
    LIMIT = 3

    def __init__(self, items):
        self.items = items
        self.total()

    def total(self):
        return self.count() + Cart.fee() + self.items + self.missing() + Cart.LIMIT

    def count(self):
        add = lambda x: self.fee_of(x)
        return add(1) + self.count()

    @staticmethod
    def fee():
        return Cart.LIMIT

    @classmethod
    def make(cls):
        return cls.fee() + cls(1).count()

    def fee_of(self, x):
        def inner(self):
            return self.count()

        def outer():
            return self.total()

        class Local:
            def go(self):
                return self.make()

        return inner(x) + outer() + super().fee_of(x) + super().absent(x)

    @property
    def size(self):
        return self.size

    def other(this):
        return this.total()

    class Line:
        def price(self):
            return self.amount()

        def amount(self):
            return 1


class Order(models.Model):
    def total(self):
        return self.count() + super().total()

    def count(self):
        return Cart.make() + Cart.absent()


class Child(Cart):
    def total(self):
        return super().total() + super().fee()


class Shadow(Base):
    def run(self):
        from shop.other import Base
        return super().run()


def helper(cart):
    return cart.total()

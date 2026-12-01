"""Members reached through the bases (decision 0070): synthetic."""
import shop.extra
from shop import models
from shop.base import Base, Mixin, Repo
from shop.kinds import Item


class Plain:
    def run(self):
        return self.go() + self.missing()

    def go(self):
        return 1


class Error(Exception):
    def show(self):
        return self.with_traceback(None)


class Cart(Mixin, Base, object, metaclass=type):
    LIMIT = 3

    def total(self):
        return self.base_only() + self.size + self.helper.run() + self.total()

    @classmethod
    def make(cls):
        return cls.create() + super().make()


class Order(models.Model, shop.extra.Extra, Repo[Item], make_base()):
    def count(self):
        return self.count_all() + Cart.create() + Cart.LIMIT + Plain.missing()

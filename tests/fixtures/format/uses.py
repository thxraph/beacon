"""A synthetic module: every import and use form Beacon reads."""
from __future__ import annotations

import os
import pkg.store.files
import pkg.budget as budget
from . import sibling
from .. import parent_name as renamed
from .models import Item, Order as Purchase
from ..core.engine import *
from typing import TYPE_CHECKING

if TYPE_CHECKING:
    from pkg.types import Kind


@budget.track
class Cart(Item, metaclass=Meta):
    """A cart."""

    limit = budget.LIMIT

    def total(self, kind: Kind) -> int:
        return pkg.store.files.count(self) + helper(kind)

    def add(self, order: Purchase):
        self.items.append(order)
        Purchase.check(order)


def helper(x):
    from .lazy import load
    y = load(x)
    return sibling.run(y) + renamed + os.getcwd()


def shadow(sibling, items):
    total = helper(1)
    helper = 3
    for Item in items:
        print(Item)
    return sibling.run() + helper + engine_name(total)


def deep():
    return pkg.store.files.Reader.open() + pkg.budget.cut() + [Item for Item in []]


if __name__ == "__main__":
    helper(Cart())

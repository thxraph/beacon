"""A synthetic module for the golden test."""

from typing import TYPE_CHECKING
import functools


def load_settings(path: str) -> dict:
    """Loads the settings file."""
    return {"path": path}


async def fetch_all(urls: list[str],
                    retries: int = 3) -> list[bytes]:
    """
    Fetches every url.

    The second paragraph is ignored.
    """

    def helper(u):
        return u

    return [helper(u) for u in urls]


def _private_helper():
    return None


class Repository(Base, metaclass=Meta):
    '''Keeps items in memory.'''

    def __init__(self, name):
        self.name = name

    def add(self, item):  # a trailing comment
        """Appends one item."""
        self.items.append(item)

    def _check(self):
        pass

    def __len__(self):
        return 0

    class Entry:
        def key(self):
            return 1

    @property
    def size(self) -> int:
        return 0


@functools.lru_cache(maxsize=None)
def cached(n):
    return n


@dataclass
class Point:
    x: int


class _Hidden:
    def visible(self):
        pass


if TYPE_CHECKING:
    def typed_only() -> None: ...
else:
    try:
        import fast
    except ImportError:
        def fast():
            r"""Falls back to pure Python."""

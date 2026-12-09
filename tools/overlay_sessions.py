"""Small bounded registry for single-writer development inboxes."""
from contextlib import contextmanager
from functools import wraps
import threading


class Sessions:
    def __init__(self, maximum):
        self.items = {}
        self.maximum = maximum
        self._opening = 0
        self._guard = threading.Lock()

    @contextmanager
    def creating(self, name, state):
        with self._guard:
            if len(self.items) + self._opening >= self.maximum:
                raise ValueError("Development session capacity reached")
            self._opening += 1
        state["lock"] = threading.RLock()
        installed = False
        try:
            yield
            installed = True
        finally:
            with self._guard:
                if installed:
                    self.items[name] = state
                self._opening -= 1

    def remove(self, name, state):
        with self._guard:
            if self.items.get(name) is state:
                del self.items[name]

    def get(self, name):
        with self._guard:
            return self.items.get(name)


def locked_session(method):
    @wraps(method)
    def locked(bridge, name, *args):
        # The registry lock is released before waiting for this session.
        # A preview can call admission/activity recursively under the same lock.
        with bridge.session(name)["lock"]:
            return method(bridge, name, *args)
    return locked

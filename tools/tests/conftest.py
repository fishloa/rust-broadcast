import getpass
import os
import pathlib
import tempfile

_ROOT = os.environ.get("RUST_BROADCAST_SCRATCH")
if _ROOT:
    os.makedirs(_ROOT, exist_ok=True)
    os.environ["PYTEST_DEBUG_TEMPROOT"] = _ROOT


def pytest_unconfigure(config):
    root = os.environ.get("PYTEST_DEBUG_TEMPROOT") or tempfile.gettempdir()
    try:
        (pathlib.Path(root).resolve() / f"pytest-of-{getpass.getuser()}").rmdir()
    except OSError:
        pass

"""Import standalone scripts consistently from discovered tests."""
from contextlib import contextmanager
import importlib.util
import subprocess
import tempfile
from pathlib import Path
import sys

SCRIPTS = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(SCRIPTS))


def load_script(name):
    """Return a fresh module so test patches cannot leak between suites."""
    spec = importlib.util.spec_from_file_location(name.replace("-", "_"), SCRIPTS / f"{name}.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


@contextmanager
def git_repository(files):
    """Create a committed repository without depending on the caller's refs."""
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        for name, contents in files.items():
            path = root / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(contents)
        subprocess.run(["git", "init", "-q", str(root)], check=True)
        subprocess.run(["git", "add", "."], cwd=root, check=True)
        subprocess.run(["git", "-c", "user.name=Test fixture", "-c",
                        "user.email=fixture@example.invalid", "commit", "-qm", "Fixture"], cwd=root, check=True)
        revision = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=root, text=True).strip()
        yield root, revision

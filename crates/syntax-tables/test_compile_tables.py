"""Run with python3 -m unittest test_compile_tables in this directory."""
import hashlib
import json
import os
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

from compile_tables import snapshot_sources, verified_source


class GrammarInputs(unittest.TestCase):
    def test_inputs_survive_registry_cleanup(self):
        with tempfile.TemporaryDirectory() as directory:
            home = Path(directory)
            source = home / "registry/src/selected/arborium-css-2.18.2"
            parser = Path("grammar/src/parser.c")
            headers = source / parser.parent / "tree_sitter"
            headers.mkdir(parents=True)
            (headers / "parser.h").write_bytes(b"header")
            (source / parser).write_bytes(b"parser")
            duplicate = home / "registry/src/other" / source.name / parser
            duplicate.parent.mkdir(parents=True)
            duplicate.write_bytes(b"parser")
            row = {"package": "arborium-css", "version": "2.18.2",
                   "parser": str(parser), "compressed": True}
            metadata = {"packages": [dict(name=row["package"], version=row["version"],
                                          source="registry+https://example.com",
                                          manifest_path=str(source / "Cargo.toml"))]}
            staged = home / "staged"
            with patch.dict(os.environ, CARGO="cargo", HOST="host", CARGO_HOME=str(home)), \
                    patch("subprocess.check_output", return_value=json.dumps(metadata)):
                snapshot_sources([row], staged, False)
            source.rename(home / "removed")
            saved = staged / row["package"] / parser
            digest = hashlib.sha256(b"parser").hexdigest()
            self.assertEqual(verified_source(saved, digest), "parser")
            self.assertEqual((saved.parent / "tree_sitter/parser.h").read_bytes(), b"header")
            saved.write_bytes(b"changed")
            with self.assertRaisesRegex(RuntimeError, "SHA-256"):
                verified_source(saved, digest)

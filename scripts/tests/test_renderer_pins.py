"""Shared UI crates must resolve to one renderer source in every host."""

import pathlib
import tomllib
import unittest


ROOT = pathlib.Path(__file__).resolve().parents[2]


def renderer_pins(value, source, path=()):
    if not isinstance(value, dict):
        return
    if value.get("git") == source:
        yield ".".join(path), value.get("rev")
    for key, child in value.items():
        yield from renderer_pins(child, source, (*path, key))


class RendererPins(unittest.TestCase):
    def test_shared_hosts_use_the_workspace_renderer_revision(self):
        root = tomllib.loads((ROOT / "Cargo.toml").read_text())
        renderer = root["workspace"]["dependencies"]["gpui"]
        for manifest in ["Cargo.toml", "apps/ios/Cargo.toml", "apps/web/Cargo.toml"]:
            data = tomllib.loads((ROOT / manifest).read_text())
            pins = list(renderer_pins(data, renderer["git"]))
            self.assertTrue(pins, manifest)
            for dependency, revision in pins:
                with self.subTest(manifest=manifest, dependency=dependency):
                    self.assertEqual(revision, renderer["rev"])


if __name__ == "__main__":
    unittest.main()

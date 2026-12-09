#!/usr/bin/env python3
"""Validate typed translations, prose controls and registered icons."""
import json
from pathlib import Path
import re

shell = Path("crates/shell/src/shell")
catalog = json.loads(Path("crates/ui-core/src/i18n/en.json").read_text())
paths = (
    'mod.rs',
    'accessibility/mod.rs',
    'accessibility/approvals.rs',
    'session/approvals.rs',
    'conversation/approvals.rs',
    'browser/mod.rs',
    'browser/protocol.rs',
    'composer/mod.rs',
    'composer/support.rs',
    'confirmation/mod.rs',
    'controller.rs',
    'conversation/mod.rs',
    'conversation/markdown.rs',
    'conversation/model.rs',
    'conversation/presentation.rs',
    'conversation/conflicts.rs',
    'conversation/gfm.rs',
    'conversation/find.rs',
    'conversation/tool_cards.rs',
    'conversation/annotations.rs',
    'render/diff_rows.rs',
    'conversation/types.rs',
    'conversation/view_state.rs',
    'file/mod.rs',
    'file/cbase_render.rs',
    'file/csv_render.rs',
    'file/editor_protocol.rs',
    'file/excalidraw.rs',
    'file/formats.rs',
    'file/frontmatter_render.rs',
    'file/media.rs',
    'file/render.rs',
    'file/render_support.rs',
    'file/state.rs',
    'helpers.rs',
    'palette/preview.rs',
    'render/mod.rs',
    'render/cli_status.rs',
    'render/search.rs',
    'render/shell.rs',
    'render/widgets.rs',
    'right_dock/mod.rs',
    'right_dock/scope.rs',
    'directory_map.rs',
    'session/mod.rs',
    'session/interactions.rs',
    'session/queue.rs',
    'session/state.rs',
    'session/task_rows.rs',
    'settings/domain_state.rs',
    'settings/mod.rs',
    'settings/skills.rs',
    'settings/state.rs',
    'text_util.rs',
    'workspace/mod.rs',
)
sources = [(shell / path).read_text() for path in paths]
allowed = {
    catalog[key]: count
    for key, count in (
        ("deleteButton", 1),
        # CDP Home is a protocol token; flag suffixes and Edit are tool tokens.
        ("homeTitle", 1),
        ("developerFlagsOn", 3),
        ("developerFlagsOff", 3),
        ("queueEditLabel", 2),
        # The base viewer's "New" note button predates the change list's
        # "New" file badge and is not that badge.
        ("edgePanelNewFile", 1),
    )
}
for value in sorted(set(catalog.values())):
    actual = sum(source.count('"' + value + '"') for source in sources)
    expected = allowed.get(value, 0)
    if actual != expected:
        raise SystemExit(
            f"raw pinned catalog text must use a typed TranslationKey: "
            f"{value!r}: expected {expected}, found {actual}"
        )

# These IDs identify existing editor controls. Prose must not acquire the HTML
# annotation surface; annotation controls remain available in the HTML preview.
header = (shell / "file/frontmatter_render.rs").read_text()
expected = {
    "file-frontmatter-collapse-toggle",
    "file-frontmatter-source-toggle",
    "cancel-frontmatter-property",
    "start-add-frontmatter-property",
}
actual = re.findall(r'\.id\("([^"\n]+)"', header)
if len(actual) != len(expected) or set(actual) != expected:
    raise SystemExit(f"prose header control IDs changed: {actual!r}")
for path in ("file/frontmatter_render.rs", "file/native_editor.rs"):
    if "annotation" in (shell / path).read_text():
        raise SystemExit(f"prose must not mount HTML annotation controls: {path}")
annotations = (shell / "file/annotations.rs").read_text()
for control in ("html-preview-annotate", "annotation-notes", "annotation-send"):
    if control not in annotations:
        raise SystemExit(f"HTML annotation control ID missing: {control}")

# Literal icon names must be registered. Asset loading is covered separately by
# icons::tests::every_typed_icon_has_a_bundled_asset, through AssetSource::load.
registry = Path("crates/ui-core/src/lib.rs").read_text().split("icon_names! {", 1)[1].split("}", 1)[0]
names = set(re.findall(r'=> "([a-z0-9-]+)"', registry))
files = list(Path("crates").rglob("*.rs")) + list(Path("apps/desktop").rglob("*.rs"))
checked = 0
if len(files) <= 50 or not names:
    raise SystemExit("icon registry/source inventory is unexpectedly empty")
for path in files:
    for name in re.findall(r'icon\("([a-z0-9-]+)"', path.read_text()):
        if name not in names:
            raise SystemExit(f"icon {name!r} used in {path} is not registered")
        checked += 1
if checked <= 50:
    raise SystemExit(f"only {checked} icon literals were checked")

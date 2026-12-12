// Run with: node --test crates/browser-view/web/code-font.test.mjs
import assert from "node:assert/strict";
import test from "node:test";

import {
  DEFAULT_CODE_FONT_FAMILY,
  resolveCodeFontFamily,
} from "./code-font.mjs";

test("unset or blank configured font uses the default monospace stack", () => {
  assert.equal(resolveCodeFontFamily(undefined), DEFAULT_CODE_FONT_FAMILY);
  assert.equal(resolveCodeFontFamily(null), DEFAULT_CODE_FONT_FAMILY);
  assert.equal(resolveCodeFontFamily(""), DEFAULT_CODE_FONT_FAMILY);
  assert.equal(resolveCodeFontFamily("   "), DEFAULT_CODE_FONT_FAMILY);
});

test("unknown or single family names keep the monospace fallback chain", () => {
  assert.equal(
    resolveCodeFontFamily("aJ"),
    `"aJ", ${DEFAULT_CODE_FONT_FAMILY}`,
  );
  assert.equal(
    resolveCodeFontFamily("SF Mono"),
    `"SF Mono", ${DEFAULT_CODE_FONT_FAMILY}`,
  );
  assert.equal(
    resolveCodeFontFamily("JetBrains Mono"),
    `"JetBrains Mono", ${DEFAULT_CODE_FONT_FAMILY}`,
  );
});

test("comma-separated lists and generic keywords produce valid CSS font-family syntax", () => {
  assert.equal(
    resolveCodeFontFamily('"Fira Code", Menlo, monospace'),
    `"Fira Code", "Menlo", monospace, ${DEFAULT_CODE_FONT_FAMILY}`,
  );
  assert.equal(
    resolveCodeFontFamily("123Custom, Foo\"Bar"),
    `"123Custom", "Foo\\"Bar", ${DEFAULT_CODE_FONT_FAMILY}`,
  );
  assert.equal(resolveCodeFontFamily("inherit"), DEFAULT_CODE_FONT_FAMILY);
  assert.equal(
    resolveCodeFontFamily("bad; color: red"),
    DEFAULT_CODE_FONT_FAMILY,
  );
});

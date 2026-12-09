// The bundle assembler's output, against a stand-in wasm-bindgen directory:
//
//   node --test apps/web/bundle/assemble.test.mjs
import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { after, test } from "node:test";
import zlib from "node:zlib";

import { assemble } from "./assemble.mjs";

const scratch = fs.mkdtempSync(path.join(os.tmpdir(), "web-bundle-assemble-"));
after(() => fs.rmSync(scratch, { recursive: true, force: true }));

/// A directory shaped like wasm-bindgen's `--target web` output.
function bindgenOutput(name) {
  const directory = path.join(scratch, name);
  fs.mkdirSync(path.join(directory, "snippets", "gpui-web"), { recursive: true });
  fs.writeFileSync(path.join(directory, "host_web.js"), "export default async function init() {}\n".repeat(64));
  const wasm = Buffer.alloc(256 * 1024);
  Buffer.from("\0asm\x01\0\0\0").copy(wasm);
  for (let index = 8; index < wasm.length; index++) wasm[index] = (index * 31) % 251;
  fs.writeFileSync(path.join(directory, "host_web_bg.wasm"), wasm);
  fs.writeFileSync(path.join(directory, "snippets", "gpui-web", "inline0.js"), "export const x = 1;\n");
  return directory;
}

/// Every file under `directory`, relative to it.
function files(directory) {
  return fs.readdirSync(directory, { recursive: true, withFileTypes: true })
    .filter(entry => entry.isFile())
    .map(entry => path.relative(directory, path.join(entry.parentPath, entry.name)))
    .sort();
}

const compressed = name => name.endsWith(".br") || name.endsWith(".gz");

test("every bundle file has brotli and gzip copies of the same bytes", async () => {
  const out = path.join(scratch, "bundle");
  await assemble({ bindgen: bindgenOutput("bindgen"), out, version: "test" });
  const all = files(out);
  const sources = all.filter(name => !compressed(name));
  for (const expected of ["index.html", "build.json", "host_web.js", "host_web_bg.wasm",
    "snippets/gpui-web/inline0.js", "fonts/index.json", "fonts/Lilex-Regular.ttf", "fonts/DejaVuSans.ttf", "fonts/DejaVuSans-Bold.ttf",
    "fonts/DejaVu-LICENSE.txt", "surfaces/pdf.js"]) {
    assert.ok(sources.includes(expected), `${expected} in the bundle`);
  }
  for (const name of sources) {
    const bytes = fs.readFileSync(path.join(out, name));
    assert.deepEqual(zlib.brotliDecompressSync(fs.readFileSync(path.join(out, `${name}.br`))), bytes, `${name}.br`);
    assert.deepEqual(zlib.gunzipSync(fs.readFileSync(path.join(out, `${name}.gz`))), bytes, `${name}.gz`);
  }
  assert.equal(all.length, sources.length * 3, "nothing but each file and its two copies");
  const registered = JSON.parse(fs.readFileSync(path.join(out, "fonts", "index.json"), "utf8"));
  for (const face of ["Lilex-Regular.ttf", "DejaVuSans.ttf", "DejaVuSans-Bold.ttf"]) {
    assert.ok(registered.includes(face), `the client registers ${face}`);
  }
});

test("assembling in place again leaves no copy of a copy and no orphan", async () => {
  const directory = bindgenOutput("in-place");
  await assemble({ bindgen: directory, out: directory, version: "first" });
  fs.writeFileSync(path.join(directory, "gone.js.br"), "left by an earlier bundle");
  fs.writeFileSync(path.join(directory, "gone.js.gz"), "left by an earlier bundle");
  await assemble({ bindgen: directory, out: directory, version: "second" });
  const all = files(directory);
  assert.ok(!all.some(name => /\.(br|gz)\.(br|gz)$/.test(name)), "no copy of a copy");
  assert.ok(!all.includes("gone.js.br") && !all.includes("gone.js.gz"), "no copy without its file");
  const build = zlib.brotliDecompressSync(fs.readFileSync(path.join(directory, "build.json.br")));
  assert.equal(JSON.parse(build).version, "second", "copies follow the files they copy");
});

test("a bundle assembled without precompression has no copies", async () => {
  const out = path.join(scratch, "plain");
  // An earlier bundle's copy would no longer match its file.
  fs.mkdirSync(out);
  fs.writeFileSync(path.join(out, "index.html.br"), "an earlier bundle's page");
  await assemble({ bindgen: bindgenOutput("plain-bindgen"), out, precompress: false });
  assert.deepEqual(files(out).filter(compressed), []);
});

test("build.json carries the product version the desktop shows unless a release names one", async () => {
  const manifest = fs.readFileSync(new URL("../../desktop/Cargo.toml", import.meta.url), "utf8");
  const desktop = manifest.match(/^\[package\][^[]*?^version = "([^"]+)"/m)[1];
  const read = out => JSON.parse(fs.readFileSync(path.join(out, "build.json"), "utf8")).version;
  const plain = path.join(scratch, "product-version");
  await assemble({ bindgen: bindgenOutput("product-version-bindgen"), out: plain, precompress: false });
  assert.equal(read(plain), desktop, "a local bundle is the version the desktop app shows");
  const tagged = path.join(scratch, "release-version");
  await assemble({ bindgen: bindgenOutput("release-version-bindgen"), out: tagged, version: "v9.9.9", precompress: false });
  assert.equal(read(tagged), "v9.9.9", "a release stamps its tag");
});

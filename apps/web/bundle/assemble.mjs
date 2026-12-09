// Assembles the web client bundle the server serves from CHRO_WEB_BUNDLE:
//
//   node apps/web/bundle/assemble.mjs --bindgen <dir> --out <dir> [--version <tag>] [--module <name>] [--no-precompress]
//
// <dir> after --bindgen holds the wasm-bindgen `--target web` output (the
// macos-cross `web` job's dist/web); it may be the --out directory itself.
// The result:
//
//   index.html                 loads <module>.js (host_web, or the one module there)
//   build.json                 {"version", "protocol", "rustc"}; the server serves
//                              the bundle only when protocol is its WEB_PROTOCOL.
//                              version is the product version the desktop app
//                              shows (apps/desktop/Cargo.toml) unless --version
//                              names a release (CI passes the release tag)
//   <module>.js, <module>_bg.wasm, snippets/**   the wasm-bindgen output
//   fonts/                     the Inter set, Noto Sans JP (variable), Lilex
//                              regular and bold (the monospace face) and DejaVu
//                              Sans regular and bold (the symbols), their licenses,
//                              and index.json naming the font files the client loads
//   surfaces/                  the viewer bundles surface documents load
//   <file>.br, <file>.gz       next to every file above: brotli (quality 11) and
//                              gzip (level 9) copies the server picks by
//                              Accept-Encoding. --no-precompress leaves them out
//                              (brotli takes minutes on a debug test binary).
//
// Every input comes from this checkout, so the bundle matches the sources it
// was built from: WEB_PROTOCOL from crates/server-contract, the product
// version from apps/desktop/Cargo.toml, the toolchain from
// apps/web/rust-toolchain.toml, fonts from apps/desktop/assets/fonts (the
// one place every client takes them from), viewer bundles from
// crates/browser-view/assets.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { promisify } from "node:util";
import zlib from "node:zlib";

const here = path.dirname(fileURLToPath(import.meta.url));
const repository = path.resolve(here, "../../..");

/// The files browser-view's `SurfaceAsset::ALL` names.
const SURFACE_ASSETS = [
  "codemirror.js",
  "codemirror.css",
  "excalidraw.js",
  "excalidraw.css",
  "pdf.js",
  "pdf-worker.js",
];

function read(relative) {
  return fs.readFileSync(path.join(repository, relative), "utf8");
}

/// The wire revision the server checks build.json against.
export function webProtocol() {
  const match = read("crates/server-contract/src/lib.rs").match(/pub const WEB_PROTOCOL: &str = "([^"]+)";/);
  assert.ok(match, "WEB_PROTOCOL in crates/server-contract/src/lib.rs");
  return match[1];
}

/// The product version: the desktop app's package version, which it shows
/// and its packages carry.
export function productVersion() {
  const match = read("apps/desktop/Cargo.toml").match(/^\[package\][^[]*?^version = "([^"]+)"/m);
  assert.ok(match, "[package] version in apps/desktop/Cargo.toml");
  return match[1];
}

function toolchain() {
  const match = read("apps/web/rust-toolchain.toml").match(/^channel = "([^"]+)"/m);
  assert.ok(match, "channel in apps/web/rust-toolchain.toml");
  return match[1];
}

function copyInto(directory, files) {
  fs.mkdirSync(directory, { recursive: true });
  for (const [source, name] of files) {
    fs.copyFileSync(path.join(repository, source), path.join(directory, name));
  }
}

/// The wasm-bindgen module in `bindgen`: `host_web` (the client) when it is
/// there, else the one module the directory holds (a test binary's).
function moduleIn(bindgen) {
  if (fs.existsSync(path.join(bindgen, "host_web.js"))) return "host_web";
  const modules = fs.readdirSync(bindgen)
    .filter(name => name.endsWith("_bg.wasm"))
    .map(name => name.slice(0, -"_bg.wasm".length));
  assert.equal(modules.length, 1, `one wasm-bindgen module in ${bindgen}: ${modules}`);
  return modules[0];
}

const COPY = /\.(br|gz)$/;
const brotli = promisify(zlib.brotliCompress);
const gzip = promisify(zlib.gzip);

/// Every file under `directory`, as absolute paths.
function filesUnder(directory) {
  return fs.readdirSync(directory, { recursive: true, withFileTypes: true })
    .filter(entry => entry.isFile())
    .map(entry => path.join(entry.parentPath, entry.name));
}

/// Writes `<file>.br` and `<file>.gz` beside every file under `directory`
/// and drops copies an earlier bundle left; with `write` false, drops every
/// copy. The copies are made at once, on zlib's worker threads.
async function precompress(directory, write) {
  const all = filesUnder(directory);
  for (const file of all.filter(file => COPY.test(file))) fs.rmSync(file);
  if (!write) return;
  await Promise.all(all.filter(file => !COPY.test(file)).map(async file => {
    const bytes = fs.readFileSync(file);
    const [br, gz] = await Promise.all([
      brotli(bytes, {
        params: {
          [zlib.constants.BROTLI_PARAM_QUALITY]: 11,
          [zlib.constants.BROTLI_PARAM_LGWIN]: 24,
          [zlib.constants.BROTLI_PARAM_SIZE_HINT]: bytes.length,
        },
      }),
      gzip(bytes, { level: 9 }),
    ]);
    fs.writeFileSync(`${file}.br`, br);
    fs.writeFileSync(`${file}.gz`, gz);
  }));
}

export async function assemble({ bindgen, out, version = productVersion(), module, precompress: compress = true }) {
  bindgen = path.resolve(bindgen);
  out = path.resolve(out);
  module ??= moduleIn(bindgen);
  for (const file of [`${module}.js`, `${module}_bg.wasm`]) {
    assert.ok(fs.existsSync(path.join(bindgen, file)), `${file} in ${bindgen}`);
  }
  if (bindgen !== out) fs.cpSync(bindgen, out, { recursive: true });

  fs.writeFileSync(
    path.join(out, "index.html"),
    fs.readFileSync(path.join(here, "index.html"), "utf8").replaceAll("__MODULE__", module),
  );
  fs.writeFileSync(
    path.join(out, "build.json"),
    `${JSON.stringify({ version, protocol: webProtocol(), rustc: toolchain() }, null, 2)}\n`,
  );

  // The fonts every client bundles, from the one place the desktop embeds
  // them from (apps/desktop/assets/fonts/README.md): the static Inter set,
  // Noto Sans JP for Japanese, Lilex for code, DejaVu Sans for the symbols
  // Inter lacks; each with its license.
  const shared = "apps/desktop/assets/fonts";
  const inter = fs.readdirSync(path.join(repository, shared))
    .filter(name => /^Inter-.*\.ttf$/.test(name));
  assert.ok(inter.length > 0, `the Inter set in ${shared}`);
  const faces = [
    ...inter,
    "NotoSansJP-Variable.ttf",
    "Lilex-Regular.ttf",
    "Lilex-Bold.ttf",
    "DejaVuSans.ttf",
    "DejaVuSans-Bold.ttf",
  ];
  const licenses = ["NotoSansJP-OFL.txt", "Lilex-OFL.txt", "DejaVu-LICENSE.txt"];
  copyInto(path.join(out, "fonts"), [...faces, ...licenses].map(name => [`${shared}/${name}`, name]));
  // The client reads this list and adds every face before it lays out text.
  fs.writeFileSync(path.join(out, "fonts", "index.json"), `${JSON.stringify(faces)}\n`);
  copyInto(
    path.join(out, "surfaces"),
    SURFACE_ASSETS.map(name => [`crates/browser-view/assets/${name}`, name]),
  );
  await precompress(out, compress);
  return out;
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  const option = (name, fallback) => {
    const index = process.argv.indexOf(name);
    if (index >= 0 && index + 1 < process.argv.length) return process.argv[index + 1];
    if (fallback !== undefined) return fallback;
    console.error("usage: assemble.mjs --bindgen <dir> --out <dir> [--version <tag>] [--module <name>] [--no-precompress]");
    process.exit(2);
  };
  console.log(await assemble({
    bindgen: option("--bindgen"),
    out: option("--out"),
    version: option("--version", productVersion()),
    module: option("--module", null) ?? undefined,
    precompress: !process.argv.includes("--no-precompress"),
  }));
}

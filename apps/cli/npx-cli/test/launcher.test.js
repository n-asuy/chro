"use strict";

// Runs the launcher exactly as npm installs it: from the packed tarball, with
// a fresh HOME as the profile, against a release served from a local
// directory (R2_PUBLIC_URL), so nothing touches the network.

const { execFileSync, spawn } = require("node:child_process");
const crypto = require("node:crypto");
const fs = require("node:fs");
const http = require("node:http");
const os = require("node:os");
const path = require("node:path");
const { after, before, beforeEach, describe, test } = require("node:test");
const assert = require("node:assert/strict");

const PACKAGE_DIR = path.join(__dirname, "..");
const { version } = require("../package.json");
const TAG = `v${version}`;
const SKIP =
  process.platform === "win32" && "fixture server binary is a shell script";

function platformDir() {
  const arch = process.arch === "arm64" ? "arm64" : "x64";
  const system = { darwin: "macos", linux: "linux" }[process.platform];
  return `${system}-${arch}`;
}

function sha256(file) {
  return crypto
    .createHash("sha256")
    .update(fs.readFileSync(file))
    .digest("hex");
}

function zipDirectory(source, zipPath) {
  execFileSync("zip", ["-q", "-r", zipPath, "."], { cwd: source });
}

// The fixture "server" records what the launcher handed it and exits.
const FIXTURE_SERVER = `#!/bin/sh
printf '%s\\n' "\${CHRO_WEB_BUNDLE-<unset>}" > "$FIXTURE_OUT"
printf '%s\\n' "$@" >> "$FIXTURE_OUT"
`;

let work;
let packageRoot;
let release;
let server;
let baseUrl;
let requests;

function writeRelease({ webZip, webEntry = true }) {
  fs.rmSync(release, { recursive: true, force: true });
  const tagDir = path.join(release, "releases", TAG);
  fs.mkdirSync(path.join(tagDir, platformDir()), { recursive: true });

  const serverSrc = fs.mkdtempSync(path.join(work, "server-src-"));
  fs.writeFileSync(path.join(serverSrc, "chro-server"), FIXTURE_SERVER, {
    mode: 0o755,
  });
  const serverZip = path.join(tagDir, platformDir(), "chro-server.zip");
  zipDirectory(serverSrc, serverZip);

  const manifest = {
    version: TAG,
    platforms: {
      [platformDir()]: {
        "chro-server": { sha256: sha256(serverZip), size: 0 },
      },
    },
  };
  if (webZip) {
    const target = path.join(tagDir, "chro-web.zip");
    fs.copyFileSync(webZip, target);
    if (webEntry)
      manifest.web = { "chro-web": { sha256: sha256(target), size: 0 } };
  }
  fs.writeFileSync(
    path.join(tagDir, "manifest.json"),
    JSON.stringify(manifest),
  );
}

function bundleZip(files) {
  const dir = fs.mkdtempSync(path.join(work, "bundle-src-"));
  for (const [name, contents] of Object.entries(files)) {
    fs.mkdirSync(path.dirname(path.join(dir, name)), { recursive: true });
    fs.writeFileSync(path.join(dir, name), contents);
  }
  const zipPath = path.join(work, `${path.basename(dir)}.zip`);
  zipDirectory(dir, zipPath);
  return zipPath;
}

const GOOD_BUNDLE = {
  "build.json": JSON.stringify({
    version: TAG,
    protocol: "1",
    rustc: "fixture",
  }),
  "index.html": "<!doctype html>",
  "surfaces/pdf.js": "",
};

function runLauncher({ home, env = {}, args = ["--no-open"] }) {
  const out = path.join(home, "fixture-out.txt");
  fs.rmSync(out, { force: true });
  const childEnv = {
    ...process.env,
    ...env,
    HOME: home,
    R2_PUBLIC_URL: baseUrl,
    FIXTURE_OUT: out,
  };
  childEnv.CHRO_LOCAL = undefined;
  if (!("CHRO_WEB_BUNDLE" in env)) childEnv.CHRO_WEB_BUNDLE = undefined;
  return new Promise((resolve) => {
    const child = spawn(
      process.execPath,
      [path.join(packageRoot, "bin", "cli.js"), ...args],
      {
        env: childEnv,
        stdio: ["ignore", "pipe", "pipe"],
      },
    );
    let output = "";
    child.stdout.on("data", (chunk) => {
      output += chunk;
    });
    child.stderr.on("data", (chunk) => {
      output += chunk;
    });
    child.on("exit", (code) => {
      const seen = fs.existsSync(out)
        ? fs.readFileSync(out, "utf8").trim().split("\n")
        : null;
      resolve({ code, output, bundle: seen?.[0], args: seen?.slice(1) });
    });
  });
}

function newProfile() {
  return fs.mkdtempSync(path.join(work, "home-"));
}

function cachedBundle(home) {
  return path.join(home, ".chro", "bin", TAG, "web");
}

describe("npx launcher web bundle", { skip: SKIP }, () => {
  before(async () => {
    work = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), "chro-npx-")));
    const packed = execFileSync(
      "npm",
      ["pack", "--silent", "--pack-destination", work],
      {
        cwd: PACKAGE_DIR,
        encoding: "utf8",
      },
    )
      .trim()
      .split("\n")
      .pop();
    execFileSync("tar", ["-xzf", path.join(work, packed), "-C", work]);
    packageRoot = path.join(work, "package");
    assert.ok(
      !fs.existsSync(path.join(packageRoot, "test")),
      "tests stay out of the tarball",
    );
    assert.ok(
      !fs.existsSync(path.join(packageRoot, "dist")),
      "the tarball is not in local mode",
    );

    release = path.join(work, "release");
    server = http.createServer((req, res) => {
      requests.push(req.url);
      const file = path.join(release, decodeURIComponent(req.url));
      if (
        !file.startsWith(release) ||
        !fs.existsSync(file) ||
        fs.statSync(file).isDirectory()
      ) {
        res.writeHead(404).end();
        return;
      }
      res.writeHead(200);
      fs.createReadStream(file).pipe(res);
    });
    await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
    baseUrl = `http://127.0.0.1:${server.address().port}`;
  });

  after(() => {
    server?.close();
    if (work) fs.rmSync(work, { recursive: true, force: true });
  });

  beforeEach(() => {
    requests = [];
  });

  test("downloads, extracts and hands the bundle to the server", async () => {
    writeRelease({ webZip: bundleZip(GOOD_BUNDLE) });
    const home = newProfile();
    const run = await runLauncher({ home });
    assert.equal(run.code, 0, run.output);
    assert.equal(run.bundle, cachedBundle(home));
    assert.deepEqual(run.args, ["--no-open"]);
    assert.equal(
      fs.readFileSync(path.join(run.bundle, "build.json"), "utf8"),
      GOOD_BUNDLE["build.json"],
    );
    assert.ok(fs.existsSync(path.join(run.bundle, "surfaces", "pdf.js")));
    assert.ok(requests.includes(`/releases/${TAG}/chro-web.zip`));
  });

  test("a second run reuses the extracted bundle without downloading or extracting", async () => {
    writeRelease({ webZip: bundleZip(GOOD_BUNDLE) });
    const home = newProfile();
    assert.equal((await runLauncher({ home })).code, 0);
    // A file the archive does not contain survives only if nothing re-extracts.
    const marker = path.join(cachedBundle(home), "left-by-test");
    fs.writeFileSync(marker, "");
    requests = [];

    const run = await runLauncher({ home });
    assert.equal(run.code, 0, run.output);
    assert.equal(run.bundle, cachedBundle(home));
    assert.ok(fs.existsSync(marker), "bundle was re-extracted");
    assert.deepEqual(requests, []);
  });

  test("a crashed extraction is neither served nor in the way", async () => {
    writeRelease({ webZip: bundleZip(GOOD_BUNDLE) });
    const home = newProfile();
    // What a launcher killed mid-extraction leaves behind.
    const tagDir = path.dirname(cachedBundle(home));
    const partial = path.join(tagDir, "web.partial-12345");
    fs.mkdirSync(partial, { recursive: true });
    fs.writeFileSync(path.join(partial, "index.html"), "half");

    const run = await runLauncher({ home });
    assert.equal(run.code, 0, run.output);
    assert.equal(run.bundle, cachedBundle(home));
    assert.equal(
      fs.readFileSync(path.join(run.bundle, "index.html"), "utf8"),
      "<!doctype html>",
    );
    assert.deepEqual(
      fs.readdirSync(tagDir).filter((name) => name.startsWith("web")),
      ["web"],
    );
  });

  test("CHRO_WEB_BUNDLE already set is passed through untouched", async () => {
    writeRelease({ webZip: bundleZip(GOOD_BUNDLE) });
    const home = newProfile();
    const own = path.join(work, "own bundle");
    const run = await runLauncher({ home, env: { CHRO_WEB_BUNDLE: own } });
    assert.equal(run.code, 0, run.output);
    assert.equal(run.bundle, own);
    assert.ok(
      !requests.some((url) => url.includes("chro-web")),
      requests.join(", "),
    );
    assert.ok(!fs.existsSync(cachedBundle(home)));
  });

  test("a release without the web bundle fails before the server starts", async () => {
    writeRelease({ webZip: null });
    const home = newProfile();
    const run = await runLauncher({ home });
    assert.notEqual(run.code, 0);
    assert.equal(run.bundle, undefined, "server must not start");
    assert.match(run.output, /chro-web\.zip/);
    assert.match(run.output, /CHRO_WEB_BUNDLE/);
  });

  test("a checksum mismatch fails and leaves nothing cached", async () => {
    writeRelease({ webZip: bundleZip(GOOD_BUNDLE) });
    fs.appendFileSync(
      path.join(release, "releases", TAG, "chro-web.zip"),
      "tampered",
    );
    const home = newProfile();
    const run = await runLauncher({ home });
    assert.notEqual(run.code, 0);
    assert.equal(run.bundle, undefined);
    assert.match(run.output, /Checksum mismatch/);
    assert.ok(
      !fs.existsSync(path.join(home, ".chro", "bin", TAG, "chro-web.zip")),
    );
  });

  test("an archive that is not a zip fails clearly", async () => {
    const notZip = path.join(work, "not-a-zip.zip");
    fs.writeFileSync(notZip, "this is not a zip archive");
    writeRelease({ webZip: notZip });
    const home = newProfile();
    const run = await runLauncher({ home });
    assert.notEqual(run.code, 0);
    assert.equal(run.bundle, undefined);
    assert.match(run.output, /chro-web\.zip/);
    assert.match(run.output, /corrupt|extract/i);
    assert.ok(!fs.existsSync(cachedBundle(home)));
  });

  test("an archive without build.json fails clearly", async () => {
    writeRelease({ webZip: bundleZip({ "index.html": "<!doctype html>" }) });
    const home = newProfile();
    const run = await runLauncher({ home });
    assert.notEqual(run.code, 0);
    assert.equal(run.bundle, undefined);
    assert.match(run.output, /build\.json/);
    assert.ok(!fs.existsSync(cachedBundle(home)));
  });

  test("--version answers without touching the release", async () => {
    writeRelease({ webZip: null });
    const run = await runLauncher({ home: newProfile(), args: ["--version"] });
    assert.equal(run.code, 0);
    assert.equal(run.output.trim(), `chro ${version}`);
    assert.deepEqual(requests, []);
  });
});

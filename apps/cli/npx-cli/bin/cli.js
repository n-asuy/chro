#!/usr/bin/env node
"use strict";

const { execFileSync, spawn } = require("node:child_process");
const crypto = require("node:crypto");
const fs = require("node:fs");
const https = require("node:https");
const http = require("node:http");
const path = require("node:path");
const os = require("node:os");
const {
  assertPublicUrlConfigured,
  getPlatformDir,
  getBinaryName,
  R2_PUBLIC_URL,
} = require("./platform");

const CLI_VERSION = require("../package.json").version;
const RELEASE_TAG = `v${CLI_VERSION}`;
const RELEASE_CACHE_DIR = path.join(os.homedir(), ".chro", "bin", RELEASE_TAG);
const LOCAL_DIST_DIR = path.join(__dirname, "..", "dist");
const LOCAL_DEV_MODE =
  fs.existsSync(LOCAL_DIST_DIR) || process.env.CHRO_LOCAL === "1";

function fetchJson(url) {
  return new Promise((resolve, reject) => {
    const client = url.startsWith("https") ? https : http;
    client
      .get(url, (res) => {
        if (
          res.statusCode >= 300 &&
          res.statusCode < 400 &&
          res.headers.location
        ) {
          return fetchJson(res.headers.location).then(resolve, reject);
        }
        if (res.statusCode !== 200) {
          return reject(new Error(`HTTP ${res.statusCode} fetching ${url}`));
        }
        let data = "";
        res.on("data", (chunk) => {
          data += chunk;
        });
        res.on("end", () => {
          try {
            resolve(JSON.parse(data));
          } catch {
            reject(new Error(`Failed to parse JSON from ${url}`));
          }
        });
      })
      .on("error", reject);
  });
}

function downloadFile(url, destPath, expectedSha256) {
  const tempPath = `${destPath}.tmp`;
  return new Promise((resolve, reject) => {
    const file = fs.createWriteStream(tempPath);
    const hash = crypto.createHash("sha256");

    const cleanup = () => {
      try {
        fs.unlinkSync(tempPath);
      } catch {}
    };

    const client = url.startsWith("https") ? https : http;
    client
      .get(url, (res) => {
        if (
          res.statusCode >= 300 &&
          res.statusCode < 400 &&
          res.headers.location
        ) {
          file.close();
          cleanup();
          return downloadFile(res.headers.location, destPath, expectedSha256)
            .then(resolve)
            .catch(reject);
        }

        if (res.statusCode !== 200) {
          file.close();
          cleanup();
          return reject(new Error(`HTTP ${res.statusCode} downloading ${url}`));
        }

        res.on("data", (chunk) => {
          hash.update(chunk);
        });
        res.pipe(file);

        file.on("finish", () => {
          file.close();
          const actualSha256 = hash.digest("hex");
          if (expectedSha256 && actualSha256 !== expectedSha256) {
            cleanup();
            reject(
              new Error(
                `Checksum mismatch: expected ${expectedSha256}, got ${actualSha256}`,
              ),
            );
          } else {
            try {
              fs.renameSync(tempPath, destPath);
              resolve(destPath);
            } catch (err) {
              cleanup();
              reject(err);
            }
          }
        });
      })
      .on("error", (err) => {
        file.close();
        cleanup();
        reject(err);
      });
  });
}

let manifest;
function releaseManifest() {
  assertPublicUrlConfigured();
  if (!manifest) {
    console.log("Fetching release manifest...");
    manifest = fetchJson(
      `${R2_PUBLIC_URL}/releases/${RELEASE_TAG}/manifest.json`,
    );
  }
  return manifest;
}

async function ensureBinaryZip(platformDir, binaryName) {
  // Local dev mode: use binaries from npx-cli/dist/
  if (LOCAL_DEV_MODE) {
    const localZipPath = path.join(
      LOCAL_DIST_DIR,
      platformDir,
      `${binaryName}.zip`,
    );
    if (fs.existsSync(localZipPath)) {
      return localZipPath;
    }
    throw new Error(
      `Local binary not found: ${localZipPath}\nRun ./local-build.sh first to build the binaries.`,
    );
  }

  const cacheDir = path.join(RELEASE_CACHE_DIR, platformDir);
  const zipPath = path.join(cacheDir, `${binaryName}.zip`);
  if (fs.existsSync(zipPath)) return zipPath;

  const binaryInfo = (await releaseManifest()).platforms?.[platformDir]?.[
    binaryName
  ];
  if (!binaryInfo) {
    throw new Error(`Binary ${binaryName} not available for ${platformDir}`);
  }

  fs.mkdirSync(cacheDir, { recursive: true });
  const url = `${R2_PUBLIC_URL}/releases/${RELEASE_TAG}/${platformDir}/${binaryName}.zip`;
  console.log(`Downloading binary for ${platformDir}...`);
  await downloadFile(url, zipPath, binaryInfo.sha256);
  console.log("Download complete. Checksum verified.");
  return zipPath;
}

function unzip(zipPath, destDir) {
  try {
    if (process.platform === "win32") {
      // Paths travel in the environment, never inside the command string.
      execFileSync(
        "powershell",
        [
          "-NoProfile",
          "-NonInteractive",
          "-Command",
          "Expand-Archive -LiteralPath $env:CHRO_UNZIP_ARCHIVE -DestinationPath $env:CHRO_UNZIP_DEST -Force",
        ],
        {
          env: {
            ...process.env,
            CHRO_UNZIP_ARCHIVE: zipPath,
            CHRO_UNZIP_DEST: destDir,
          },
          stdio: ["ignore", "ignore", "pipe"],
        },
      );
    } else {
      execFileSync("unzip", ["-qq", "-o", zipPath, "-d", destDir], {
        stdio: ["ignore", "ignore", "pipe"],
      });
    }
  } catch (err) {
    const detail = err.stderr ? String(err.stderr).trim() : err.message;
    throw new Error(
      `Could not extract ${zipPath}; the archive is corrupt. Delete it and run again.\n${detail}`,
    );
  }
}

const WEB_ARCHIVE = "chro-web.zip";

function processIsAlive(pid) {
  try {
    process.kill(pid, 0);
    return true;
  } catch (err) {
    return err.code === "EPERM";
  }
}

// Extracts next to the destination and renames into place, so a directory at
// `destDir` is always a complete bundle. Staging directories left by a
// launcher that died mid-extraction are removed.
function extractWebBundle(zipPath, destDir) {
  const parent = path.dirname(destDir);
  const stagingPrefix = `${path.basename(destDir)}.partial-`;
  fs.mkdirSync(parent, { recursive: true });
  for (const name of fs.readdirSync(parent)) {
    if (!name.startsWith(stagingPrefix)) continue;
    const pid = Number(name.slice(stagingPrefix.length));
    if (!Number.isInteger(pid) || !processIsAlive(pid)) {
      fs.rmSync(path.join(parent, name), { recursive: true, force: true });
    }
  }

  const staging = path.join(parent, `${stagingPrefix}${process.pid}`);
  fs.rmSync(staging, { recursive: true, force: true });
  fs.mkdirSync(staging);
  try {
    unzip(zipPath, staging);
    if (!fs.existsSync(path.join(staging, "build.json"))) {
      throw new Error(
        `${WEB_ARCHIVE} has no build.json at its root; the archive is corrupt or not a Chro web bundle.`,
      );
    }
    try {
      fs.renameSync(staging, destDir);
    } catch (err) {
      // Another launcher finished the same bundle first.
      if (!fs.existsSync(path.join(destDir, "build.json"))) throw err;
    }
  } finally {
    fs.rmSync(staging, { recursive: true, force: true });
  }
}

async function ensureWebZip() {
  if (LOCAL_DEV_MODE) {
    const localZipPath = path.join(LOCAL_DIST_DIR, WEB_ARCHIVE);
    if (fs.existsSync(localZipPath)) return localZipPath;
    throw new Error(
      `Local web bundle not found: ${localZipPath}\nPlace a chro-web.zip there, or set CHRO_WEB_BUNDLE to a web bundle directory.`,
    );
  }

  const webInfo = (await releaseManifest()).web?.["chro-web"];
  if (!webInfo) {
    throw new Error(
      `Release ${RELEASE_TAG} has no web client bundle (${WEB_ARCHIVE}).\nSet CHRO_WEB_BUNDLE to a web bundle directory to run without it.`,
    );
  }
  const zipPath = path.join(RELEASE_CACHE_DIR, WEB_ARCHIVE);
  fs.mkdirSync(RELEASE_CACHE_DIR, { recursive: true });
  console.log("Downloading web client...");
  await downloadFile(
    `${R2_PUBLIC_URL}/releases/${RELEASE_TAG}/${WEB_ARCHIVE}`,
    zipPath,
    webInfo.sha256,
  );
  console.log("Download complete. Checksum verified.");
  return zipPath;
}

// The directory the server serves the browser client from. An explicit
// CHRO_WEB_BUNDLE wins; otherwise the release's bundle is extracted once per
// version and reused.
async function resolveWebBundle() {
  if (process.env.CHRO_WEB_BUNDLE) return process.env.CHRO_WEB_BUNDLE;

  const bundleDir = path.join(
    LOCAL_DEV_MODE ? LOCAL_DIST_DIR : RELEASE_CACHE_DIR,
    "web",
  );
  if (fs.existsSync(path.join(bundleDir, "build.json"))) return bundleDir;

  const zipPath = await ensureWebZip();
  try {
    extractWebBundle(zipPath, bundleDir);
  } finally {
    // The extracted directory is the cache; a downloaded archive is not kept.
    if (!LOCAL_DEV_MODE) fs.rmSync(zipPath, { force: true });
  }
  return bundleDir;
}

function extractBinary(zipPath, baseName) {
  const extractDir = path.dirname(zipPath);
  const binPath = path.join(extractDir, getBinaryName(baseName));

  if (fs.existsSync(binPath)) {
    try {
      fs.unlinkSync(binPath);
    } catch (err) {
      if (process.env.CHRO_DEBUG) {
        console.warn(
          `Warning: Could not delete existing binary: ${err.message}`,
        );
      }
    }
  }

  unzip(zipPath, extractDir);

  if (!fs.existsSync(binPath)) {
    throw new Error(
      `Extracted binary not found at: ${binPath}\nThis usually indicates a corrupt download. Please reinstall.`,
    );
  }
  if (process.platform !== "win32") {
    try {
      fs.chmodSync(binPath, 0o755);
    } catch {}
  }
  return binPath;
}

function run(binPath, args, webBundle) {
  const proc = spawn(binPath, args, {
    stdio: "inherit",
    env: { ...process.env, CHRO_WEB_BUNDLE: webBundle },
  });
  proc.on("exit", (code) => process.exit(code || 0));
  proc.on("error", (error) => {
    console.error("Failed to launch Chro:", error.message);
    process.exit(1);
  });

  if (process.platform !== "win32") {
    process.on("SIGINT", () => proc.kill("SIGINT"));
    process.on("SIGTERM", () => proc.kill("SIGTERM"));
  }
}

async function main(args) {
  const platformDir = getPlatformDir();
  const binZip = await ensureBinaryZip(platformDir, "chro-server");
  const webBundle = await resolveWebBundle();
  run(extractBinary(binZip, "chro-server"), args, webBundle);
}

const args = process.argv.slice(2);

if (args.length === 1 && ["-v", "-V", "--version"].includes(args[0])) {
  console.log(`chro ${CLI_VERSION}`);
  process.exit(0);
}

console.log(`Starting chro v${CLI_VERSION}...`);

main(args).catch((error) => {
  console.error(`chro: ${error.message}`);
  process.exit(1);
});

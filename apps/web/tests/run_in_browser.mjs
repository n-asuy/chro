// Runs the host-web browser tests in headless Chrome against an isolated
// chro-server, on a page that server serves, so the adapters reach it with
// relative paths and the HttpOnly browser-session cookie exactly as the web
// client does.
//
//   node apps/web/tests/run_in_browser.mjs --server <chro-server> --bindgen <dir> [--filter <text>] [--ignored] [--cpu-throttle <rate>]
//
// --ignored runs the ignored tests the filter selects in the first phase, as
// for a test that waits on a fix elsewhere.
// <dir> holds the wasm-bindgen `--target web` output of the host-web test
// binary, for example from
//   build.sh web --manifest-dir apps/web -p host-web --tests --profile dev --locked --dist <dir>
//
// The server gets a fresh database, home, temporary directory, runtime file
// and port, and no inherited CHRO_* variable, so it never touches a running
// chro app or its data. Chrome gets a fresh profile and no window.
//
// Two phases run in one page. The first runs every test with the browser
// session live. The driver then ends that session (it opens enough new
// sessions that the server evicts the page's) and runs the ignored
// `session_ended` tests, which expect 401s.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

import { assemble } from "../bundle/assemble.mjs";
import { delay, launchChrome, mintHandoff, startServer, stopChrome, stopServer, until } from "./isolated.mjs";

const here = path.dirname(fileURLToPath(import.meta.url));
const DOWNLOAD_NAME = "host-web-download-check.txt";
const DOWNLOAD_CONTENTS = "saved by the host-web browser test\n";
/// The server keeps this many browser sessions and evicts the oldest.
const SERVER_SESSION_LIMIT = 128;
/// A phase that has not reported by then has a hung test.
const PHASE_TIMEOUT_MILLISECONDS = 120_000;

function option(name) {
  const index = process.argv.indexOf(name);
  if (index < 0 || index + 1 >= process.argv.length) {
    throw new Error(`usage: run_in_browser.mjs --server <chro-server> --bindgen <dir> (missing ${name})`);
  }
  return path.resolve(process.argv[index + 1]);
}

/// Assembles the bundle as a release does, without the compressed copies
/// (brotli takes minutes on a debug test binary, and the runner page would
/// not match its copy), then puts the test runner page in place of the
/// client's index.html.
async function writeBundle(bindgen, bundle) {
  const modules = fs.readdirSync(bindgen)
    .filter(name => name.endsWith(".js") && fs.existsSync(path.join(bindgen, name.replace(/\.js$/, "_bg.wasm"))))
    .filter(name => fs.readFileSync(path.join(bindgen, name), "utf8").includes("WasmBindgenTestContext"));
  assert.equal(modules.length, 1, `exactly one test module in ${bindgen}: ${modules}`);
  const module = modules[0].replace(/\.js$/, "");
  await assemble({ bindgen, out: bundle, version: "host-web-tests", module, precompress: false });
  fs.copyFileSync(path.join(here, "runner.html"), path.join(bundle, "index.html"));
  fs.writeFileSync(
    path.join(bundle, "runner.js"),
    fs.readFileSync(path.join(here, "runner.js"), "utf8").replaceAll("__MODULE__", module),
  );
}

/// A one-page PDF of `width` by `height` points holding one filled box.
function pdf(width, height) {
  const content = `0.2 0.4 0.8 rg 10 10 ${width - 20} ${height - 20} re f`;
  const objects = [
    "<< /Type /Catalog /Pages 2 0 R >>",
    "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
    `<< /Type /Page /Parent 2 0 R /MediaBox [0 0 ${width} ${height}] /Contents 4 0 R /Resources << >> >>`,
    `<< /Length ${content.length} >>\nstream\n${content}\nendstream`,
  ];
  let body = "%PDF-1.4\n";
  const offsets = objects.map((object, index) => {
    const offset = body.length;
    body += `${index + 1} 0 obj\n${object}\nendobj\n`;
    return offset;
  });
  const xref = body.length;
  body += `xref\n0 ${objects.length + 1}\n0000000000 65535 f \n`;
  for (const offset of offsets) body += `${String(offset).padStart(10, "0")} 00000 n \n`;
  body += `trailer\n<< /Size ${objects.length + 1} /Root 1 0 R >>\nstartxref\n${xref}\n%%EOF\n`;
  return body;
}

/// A project on the isolated server whose files the surface tests open; the
/// tests find it by its name through the project list (the server treats
/// the bundle as immutable, so nothing is written into it).
async function addFixtureProject(origin, ownerToken, work) {
  const directory = path.join(work, "project");
  fs.mkdirSync(directory);
  fs.writeFileSync(path.join(directory, "notes.txt"), "first line\n");
  fs.writeFileSync(path.join(directory, "sample.pdf"), pdf(200, 100), "latin1");
  fs.writeFileSync(
    path.join(directory, "page.html"),
    "<!doctype html><html><body><a id=\"out\" href=\"https://example.com/elsewhere\">elsewhere</a>" +
      "<script>addEventListener('load', () => setTimeout(() => document.getElementById('out').click(), 100));</script>" +
      "</body></html>",
  );
  execFileSync("git", ["init", "--quiet", directory]);
  const response = await fetch(`${origin}/rpc/projects/ensure`, {
    method: "POST",
    headers: { authorization: `Bearer ${ownerToken}`, "content-type": "application/json" },
    body: JSON.stringify({ git_repo_path: directory, name: "host-web fixture" }),
  });
  assert.equal(response.status, 200, await response.clone().text());
}

function summary(output) {
  const match = output.match(/test result: (\w+)\. (\d+) passed; (\d+) failed; (\d+) ignored/);
  return match
    ? { result: match[1], passed: Number(match[2]), failed: Number(match[3]), ignored: Number(match[4]) }
    : null;
}

async function main() {
  const serverBinary = option("--server");
  const bindgen = option("--bindgen");
  const work = fs.mkdtempSync(path.join(os.tmpdir(), "host-web-tests-"));
  console.log(`work directory: ${work}`);
  await writeBundle(bindgen, path.join(work, "bundle"));
  fs.mkdirSync(path.join(work, "downloads"));

  const { server, origin, ownerToken } = await startServer(serverBinary, work);
  let chrome;
  let ok = false;
  try {
    console.log(`isolated server: ${origin} (pid ${server.pid})`);

    await addFixtureProject(origin, ownerToken, work);
    chrome = await launchChrome(work);
    const { devtools } = chrome;
    await devtools.send("Browser.grantPermissions", {
      origin,
      permissions: ["clipboardReadWrite", "clipboardSanitizedWrite", "notifications"],
    });
    await devtools.send("Browser.setDownloadBehavior", {
      behavior: "allow",
      downloadPath: path.join(work, "downloads"),
    });
    const { targetInfos } = await devtools.send("Target.getTargets");
    const page = targetInfos.find(target => target.type === "page");
    const { sessionId } = await devtools.send("Target.attachToTarget", { targetId: page.targetId, flatten: true });
    const pageCommand = (method, params) => devtools.send(method, params, sessionId);
    const pageLog = fs.createWriteStream(path.join(work, "page.log"));
    devtools.on(message => {
      if (message.sessionId !== sessionId) return;
      if (message.method === "Runtime.consoleAPICalled") {
        pageLog.write(`${message.params.type}: ${message.params.args.map(arg => arg.value ?? arg.description).join(" ")}\n`);
      } else if (message.method === "Runtime.exceptionThrown") {
        pageLog.write(`exception: ${JSON.stringify(message.params.exceptionDetails)}\n`);
      }
    });
    await pageCommand("Runtime.enable");
    await pageCommand("Page.enable");
    await pageCommand("Emulation.setFocusEmulationEnabled", { enabled: true });
    // `--cpu-throttle <rate>` slows the page's CPU by that factor, to expose
    // tests that depend on the machine being fast.
    if (process.argv.includes("--cpu-throttle")) {
      const rate = Number(process.argv[process.argv.indexOf("--cpu-throttle") + 1]);
      await pageCommand("Emulation.setCPUThrottlingRate", { rate });
    }

    // The handoff sets the HttpOnly cookie and redirects to the bundle.
    const token = await mintHandoff(origin, ownerToken);
    await pageCommand("Page.navigate", { url: `${origin}/auth/handoff?token=${token}` });
    const evaluate = async (expression, awaitPromise = false) => {
      const { result, exceptionDetails } = await pageCommand("Runtime.evaluate", {
        expression,
        awaitPromise,
        returnByValue: true,
        userGesture: true,
      });
      if (exceptionDetails) throw new Error(JSON.stringify(exceptionDetails));
      return result.value;
    };
    await until("the test module", () => evaluate("typeof window.hostWebTests === 'object'"), 60_000);
    assert.equal(await evaluate("crossOriginIsolated"), true, "the bundle is served cross-origin isolated");

    const phase = expression => Promise.race([
      evaluate(expression, true),
      delay(PHASE_TIMEOUT_MILLISECONDS).then(() => {
        throw new Error(`no report within ${PHASE_TIMEOUT_MILLISECONDS} ms from ${expression}`);
      }),
    ]);
    // `--filter <text>` runs only the tests whose path contains it.
    const filter = process.argv.includes("--filter") ? process.argv[process.argv.indexOf("--filter") + 1] : "";
    const ignored = process.argv.includes("--ignored");
    const live = await phase(`hostWebTests.run(${JSON.stringify(filter)}, ${ignored})`);
    console.log(`\n--- phase 1: live browser session (${live.selected} tests)\n${live.output}`);

    const downloaded = path.join(work, "downloads", DOWNLOAD_NAME);
    // The download test runs unless a filter leaves it out.
    const downloadRan = "interaction::tests::a_download_is_handed_to_the_browser".includes(filter);
    const download = !downloadRan || await until("the download", () => fs.existsSync(downloaded), 10_000).then(
      () => fs.readFileSync(downloaded, "utf8") === DOWNLOAD_CONTENTS,
      () => false,
    );
    console.log(`download landed with its contents: ${download}`);

    // End the page's session: the server evicts its oldest session once it
    // holds more than SERVER_SESSION_LIMIT, and the page's is the oldest.
    for (let index = 0; index < SERVER_SESSION_LIMIT; index++) {
      const extra = await mintHandoff(origin, ownerToken);
      const exchanged = await fetch(`${origin}/auth/handoff?token=${extra}`, { redirect: "manual" });
      assert.equal(exchanged.status, 303);
    }
    const ended = await phase("hostWebTests.run('session_ended', true)");
    console.log(`\n--- phase 2: ended browser session (${ended.selected} tests)\n${ended.output}`);

    const first = summary(live.output);
    const second = summary(ended.output);
    ok = live.passed && ended.passed && download &&
      first?.failed === 0 && second?.failed === 0 && second?.passed === ended.selected && ended.selected > 0;
    console.log(`\nphase 1: ${JSON.stringify(first)}\nphase 2: ${JSON.stringify(second)}\ndownload: ${download}`);
  } finally {
    await stopChrome(chrome);
    await stopServer(server);
    if (ok && !process.env.KEEP_WORK) fs.rmSync(work, { recursive: true, force: true });
    else console.log(`logs kept in ${work}`);
  }
  console.log(ok ? "\nhost-web browser tests passed" : "\nhost-web browser tests FAILED");
  process.exit(ok ? 0 : 1);
}

main().catch(error => {
  console.error(error);
  process.exit(1);
});

// The web client's core flows (W4 step 8) in headless Chrome against an
// isolated chro-server: project list, session open, a prompt with an
// approval, source-control diff, merge and commit, and the file tree with an
// editor save; on the way, that the wasm arrives brotli-encoded and a reload
// revalidates it (304). The agent is a stand-in Claude CLI (agent/claude.mjs).
//
//   node apps/web/tests/core_flows.mjs --server <chro-server> --bindgen <dir> [--download-mbps <n>]
//
// --download-mbps holds the first load to that bandwidth (20 ms latency), so
// its timing says what a real link costs; the flows after it run unthrottled.
// <dir> holds the wasm-bindgen output of the host-web library (the
// macos-cross `web` job's dist/web). The driver assembles the bundle as a
// release does, opens it through a browser-session handoff, and leaves a
// screenshot of every step in its work directory, which it removes after a
// passing run unless KEEP_WORK is set. A panic in the client fails the run
// with the panic's message.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

import { fileURLToPath } from "node:url";

import { assemble } from "../bundle/assemble.mjs";
import { delay, launchChrome, mintHandoff, startServer, stopChrome, stopServer, until } from "./isolated.mjs";

/// Calls the isolated server's API as its owner.
async function api(origin, ownerToken, method, route, body) {
  const response = await fetch(`${origin}${route}`, {
    method,
    headers: { authorization: `Bearer ${ownerToken}`, "content-type": "application/json" },
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  const text = await response.text();
  assert.ok(response.ok, `${method} ${route}: HTTP ${response.status} ${text}`);
  return text ? JSON.parse(text) : null;
}

/// A git repository with one committed file, as the project the flows use.
function fixtureRepository(work) {
  const directory = path.join(work, "repo");
  fs.mkdirSync(directory);
  fs.writeFileSync(path.join(directory, "notes.txt"), "first line\n");
  const git = (...args) => execFileSync("git", ["-C", directory, ...args], {
    env: { ...process.env, GIT_AUTHOR_NAME: "Fixture", GIT_AUTHOR_EMAIL: "fixture@example.invalid",
      GIT_COMMITTER_NAME: "Fixture", GIT_COMMITTER_EMAIL: "fixture@example.invalid" },
  });
  git("init", "--quiet", "--initial-branch=main");
  git("add", "notes.txt");
  git("commit", "--quiet", "-m", "Initial commit");
  return directory;
}

const here = path.dirname(fileURLToPath(import.meta.url));

function option(name) {
  const index = process.argv.indexOf(name);
  if (index < 0 || index + 1 >= process.argv.length) {
    throw new Error(`usage: core_flows.mjs --server <chro-server> --bindgen <dir> (missing ${name})`);
  }
  return path.resolve(process.argv[index + 1]);
}

async function main() {
  const serverBinary = option("--server");
  const bindgen = option("--bindgen");
  const mbpsAt = process.argv.indexOf("--download-mbps");
  const downloadMbps = mbpsAt < 0 ? null : Number(process.argv[mbpsAt + 1]);
  assert.ok(downloadMbps === null || downloadMbps > 0, "--download-mbps takes a positive number");
  const work = fs.mkdtempSync(path.join(os.tmpdir(), "host-web-flows-"));
  console.log(`work directory: ${work}`);
  await assemble({ bindgen, out: path.join(work, "bundle"), version: "core-flows" });

  // The server runs the stand-in Claude CLI, and git commits under a
  // fixture identity (the server's home is empty).
  const identity = { GIT_AUTHOR_NAME: "Fixture", GIT_AUTHOR_EMAIL: "fixture@example.invalid",
    GIT_COMMITTER_NAME: "Fixture", GIT_COMMITTER_EMAIL: "fixture@example.invalid" };
  // Only node (for the stand-in) and git on the server's PATH: no agent CLI
  // installed on this machine is found or run.
  const bin = path.join(work, "bin");
  fs.mkdirSync(bin);
  fs.symlinkSync(process.execPath, path.join(bin, "node"));
  fs.symlinkSync(execFileSync("which", ["git"]).toString().trim(), path.join(bin, "git"));
  const { server, origin, ownerToken } = await startServer(serverBinary, work, {
    PATH: `${bin}:/usr/bin:/bin`,
    CLAUDE_BIN: path.join(here, "agent", "claude.mjs"),
    ...identity,
  });
  let chrome;
  let ok = false;
  try {
    console.log(`isolated server: ${origin} (pid ${server.pid})`);
    chrome = await launchChrome(work);
    const { devtools } = chrome;
    const { targetInfos } = await devtools.send("Target.getTargets");
    const page = targetInfos.find(target => target.type === "page");
    const { sessionId } = await devtools.send("Target.attachToTarget", { targetId: page.targetId, flatten: true });
    const command = (method, params) => devtools.send(method, params, sessionId);
    const pageLog = fs.createWriteStream(path.join(work, "page.log"));
    const panics = [];
    // What the server answered for the wasm, load by load.
    const wasmLoads = new Map();
    const wasmResponses = () => [...wasmLoads.values()].filter(load => load.status !== undefined);
    devtools.on(message => {
      if (message.sessionId !== sessionId) return;
      if (message.method === "Runtime.consoleAPICalled") {
        const text = message.params.args.map(arg => arg.value ?? arg.description).join(" ");
        if (text.startsWith("panicked at")) panics.push(text.split("\n").slice(0, 2).join(" "));
        pageLog.write(`${message.params.type}: ${text}\n`);
      } else if (message.method === "Network.requestWillBeSent" && message.params.request.url.endsWith("_bg.wasm")) {
        wasmLoads.set(message.params.requestId, {});
      } else if (message.method === "Network.responseReceivedExtraInfo" && wasmLoads.has(message.params.requestId)) {
        // The answer as it came over the wire: a revalidated response is
        // reported to the page (and in responseReceived) as the cached 200.
        const { statusCode, headers } = message.params;
        const header = name => Object.entries(headers).find(([key]) => key.toLowerCase() === name)?.[1];
        Object.assign(wasmLoads.get(message.params.requestId),
          { status: statusCode, encoding: header("content-encoding"), etag: header("etag") });
      } else if (message.method === "Runtime.exceptionThrown") {
        pageLog.write(`exception: ${JSON.stringify(message.params.exceptionDetails)}\n`);
      }
    });
    await command("Runtime.enable");
    await command("Page.enable");
    // Whole stacks in the page log: a Rust panic's frames run deep.
    await command("Page.addScriptToEvaluateOnNewDocument", { source: "Error.stackTraceLimit = 200;" });
    await command("Emulation.setDeviceMetricsOverride", { width: 1280, height: 800, deviceScaleFactor: 1, mobile: false });
    let shot = 0;
    const screenshot = async name => {
      const { data } = await command("Page.captureScreenshot", { format: "png" });
      const file = path.join(work, `${String(++shot).padStart(2, "0")}-${name}.png`);
      fs.writeFileSync(file, Buffer.from(data, "base64"));
      return file;
    };
    const evaluate = async expression => {
      const { result, exceptionDetails } = await command("Runtime.evaluate", {
        expression,
        awaitPromise: true,
        returnByValue: true,
      });
      if (exceptionDetails) throw new Error(JSON.stringify(exceptionDetails));
      return result.value;
    };

    const repository = fixtureRepository(work);
    const { project } = await api(origin, ownerToken, "POST", "/rpc/projects/ensure",
      { git_repo_path: repository, name: "flows" });
    // A returning user: onboarding done and the project among the open
    // workspaces, which the sidebar lists (a page cannot pick a server
    // folder to open one).
    await api(origin, ownerToken, "PUT", "/rpc/ui-state", {
      "chro:onboarding:v1:complete": true,
      "chro.openProjectTabs": [{ id: project.id, slug: project.slug, name: project.name, workspacePath: repository }],
    });
    const git = (...args) => execFileSync("git", ["-C", repository, ...args]).toString().trim();

    // First load: from the navigation to the canvas and to the project list,
    // and what the wasm cost on the wire.
    const throttle = async mbps => {
      await command("Network.emulateNetworkConditions", mbps === null
        ? { offline: false, latency: 0, downloadThroughput: -1, uploadThroughput: -1 }
        : { offline: false, latency: 20, downloadThroughput: mbps * 125_000, uploadThroughput: mbps * 125_000 });
    };
    await command("Network.enable");
    await throttle(downloadMbps);
    const token = await mintHandoff(origin, ownerToken);
    const navigated = Date.now();
    await command("Page.navigate", { url: `${origin}/auth/handoff?token=${token}` });
    await until("GPUI's canvas", () => evaluate("!!document.querySelector('canvas')"), 120_000);
    const canvasAt = Date.now() - navigated;
    // The accessibility mirror: shared UI's controls as DOM nodes, which is
    // how the flows find and press them, as a screen reader would.
    const mirror = async () => {
      await until("the accessibility mirror's button", () =>
        evaluate("!!document.querySelector('[data-gpui-accessibility] button')"), 60_000);
      await evaluate("document.querySelector('[data-gpui-accessibility] button').click()");
    };
    await mirror();
    const nodes = () => evaluate(`[...document.querySelectorAll('[id^="gpui-a11y-"]')].map(node => ({
      id: node.id, role: node.getAttribute('role'), label: node.getAttribute('aria-label'),
    }))`);
    const has = async (label, role) =>
      (await nodes()).some(node => node.label === label && (role === undefined || node.role === role));
    // Presses the control named `label` with `role` (any role for null);
    // `pick` chooses among several. A control that never shows fails with
    // the labels the window did show.
    const press = async (label, role = "button", pick = matches => matches[0]) => {
      const named = async () => (await nodes())
        .filter(node => node.label === label && (role === null || node.role === role));
      const node = await until(`the ${role ?? "control"} "${label}"`, async () => {
        const matches = await named();
        return matches.length > 0 && pick(matches);
      }, 20_000).catch(async error => {
        const shown = (await nodes()).map(node => `${node.role}:${node.label}`).join(", ");
        throw new Error(`${error.message}; the window shows ${shown}`);
      });
      await evaluate(`document.getElementById(${JSON.stringify(node.id)}).click()`);
    };
    // A pointer click, for a surface's frame (its document is not part of
    // shared UI's accessibility tree).
    const click = async ([x, y]) => {
      for (const type of ["mouseMoved", "mousePressed", "mouseReleased"]) {
        await command("Input.dispatchMouseEvent", { type, x, y, button: "left", clickCount: type === "mouseMoved" ? 0 : 1 });
      }
    };
    const key = async (key, code, keyCode, modifiers = 0) => {
      for (const type of ["keyDown", "keyUp"]) {
        await command("Input.dispatchKeyEvent", { type, key, code, windowsVirtualKeyCode: keyCode, modifiers });
      }
    };
    // The page's own shortcuts: the primary modifier is Command on a Mac and
    // Control elsewhere, and the document end is Command-Down on a Mac and
    // Control-End elsewhere, as the client and the editor read them.
    const mac = await evaluate("navigator.platform.startsWith('Mac')");
    const PRIMARY = mac ? 4 : 2;
    const toDocumentEnd = () => mac
      ? key("ArrowDown", "ArrowDown", 40, PRIMARY)
      : key("End", "End", 35, PRIMARY);

    // Project list.
    await until("the project in the project list", () => has("flows"), 30_000).catch(async error => {
      const shown = (await nodes()).map(node => `${node.role}:${node.label}`).join(", ");
      throw new Error(`${error.message}; the window shows ${shown || "no accessibility nodes"}`);
    });
    const listedAt = Date.now() - navigated;
    const wasm = await evaluate(`(() => {
      const entry = performance.getEntriesByType('resource').find(entry => entry.name.endsWith('_bg.wasm'));
      return entry && { transfer: entry.transferSize, encoded: entry.encodedBodySize,
        decoded: entry.decodedBodySize, ms: Math.round(entry.duration) };
    })()`);
    await throttle(null);
    const link = downloadMbps === null ? "unthrottled" : `${downloadMbps} Mbps`;
    console.log(`first load (${link}): canvas ${canvasAt} ms, project list ${listedAt} ms, wasm ${JSON.stringify(wasm)}`);
    console.log(`project list: ${await screenshot("project-list")}`);

    // Delivery: the wasm arrives brotli-encoded with a validator, and a
    // reload revalidates it instead of downloading it again.
    const first = wasmResponses().at(-1);
    assert.equal(first?.encoding, "br", `the wasm's encoding: ${JSON.stringify(first)}`);
    assert.ok(first.etag, "the wasm carries an ETag");
    assert.ok(wasm.encoded * 3 < wasm.decoded, `brotli shrinks the wasm: ${JSON.stringify(wasm)}`);
    const loads = wasmResponses().length;
    await command("Page.reload");
    await until("the reloaded wasm", () => wasmResponses().length > loads, 60_000);
    const reload = wasmResponses().at(-1);
    assert.equal(reload.status, 304, `the reload's answer: ${JSON.stringify(reload)}`);
    await mirror();
    await until("the project after the reload", () => has("flows"), 30_000);

    // Session open: a prompt from the project's composer starts a session.
    await press("flows");
    await press("Research, write, or ship from your notes...", "textbox");
    await command("Input.insertText", { text: "Add a line to notes.txt" });
    // The composer's send button comes after the other "New session".
    await press("New session", "button", matches => matches.at(-1));

    // Prompt with approval: the stand-in agent asks which line to add, the
    // answer goes back through the approval card, and the agent appends it
    // in the session's worktree; the session takes the generated title.
    await until("the agent's question", () => has("second line", "radio"), 30_000);
    console.log(`approval: ${await screenshot("approval")}`);
    await press("second line", "radio");
    await until("the approval to close", async () => !(await has("Approval required")), 20_000);
    const worktreeNotes = () => execFileSync("find", [path.join(work, "worktrees"), "-name", "notes.txt"])
      .toString().trim().split("\n").filter(Boolean).map(file => fs.readFileSync(file, "utf8"));
    await until("the answer in the worktree", () =>
      worktreeNotes().some(text => text === "first line\nsecond line\n"), 20_000);
    await until("the session's title", () => has("Notes line", "tab"), 20_000);
    // The run ends with chro's commit of its changes in the worktree.
    const worktree = path.dirname(execFileSync("find", [path.join(work, "worktrees"), "-name", "notes.txt"])
      .toString().trim().split("\n")[0]);
    await until("the run's commit", () => execFileSync("git", ["-C", worktree, "log", "--format=%s", "-1"])
      .toString().startsWith("Auto-commit"), 30_000);
    await until("the run to end", async () => !(await has("Stop")), 20_000);
    console.log(`answered: ${await screenshot("answered")}`);

    // Source-control diff and commit: the session's change shows as a diff,
    // merges into main, and a change made in main commits with a message.
    await press("Files");
    await press("Source Control", "tab");
    await delay(1_000);
    await press("notes.txt, modified", null);
    await until("the diff", () => has("Diff", "tab"), 20_000);
    console.log(`diff: ${await screenshot("diff")}`);
    // Merge is enabled once the panel has seen the run's commit.
    await until("the merge into main", async () => {
      await press("Merge into main", null);
      await delay(2_000);
      return git("log", "--format=%s", "-1").startsWith("Notes line");
    }, 30_000);
    assert.equal(fs.readFileSync(path.join(repository, "notes.txt"), "utf8"), "first line\nsecond line\n");
    console.log(`merged: ${await screenshot("merged")}`);
    fs.appendFileSync(path.join(repository, "notes.txt"), "outside line\n");
    await press("flows");
    await until("the project's home", () => has("Home", "tab"), 20_000);
    await until("the change in main", () => has("notes.txt, modified"), 20_000);
    await press("Commit message", null);
    await key("a", "KeyA", 65, PRIMARY);
    await command("Input.insertText", { text: "Add an outside line" });
    await press("Stage All", null);
    await until("the staged change", () => git("diff", "--cached", "--name-only") === "notes.txt", 20_000);
    console.log(`staged: ${await screenshot("staged")}`);
    // Commit is enabled once the panel has seen the staged change.
    await until("the commit", async () => {
      await press("Commit", null);
      await delay(2_000);
      return git("log", "--format=%s", "-1") === "Add an outside line";
    }, 30_000);
    assert.equal(git("status", "--porcelain"), "", "the commit took the whole change");
    // The panel catches up with the repository on its own refresh.
    await delay(3_000);
    console.log(`committed: ${await screenshot("committed")}`);

    // File tree with editor save: notes.txt opens from the project's file
    // map in the editor surface, takes a line, and saves to disk.
    await press("Show files");
    await press("notes.txt", "treeitem");
    await until("the editor tab", () => has("notes.txt", "document"), 20_000);
    // The surface is on screen once its host is, and ready for typing once
    // the editor in its frame shows the file (the frame's document loads
    // after the host appears).
    const editorReady = () => evaluate(`(() => {
      const frame = document.querySelector('iframe');
      const host = frame?.parentElement;
      const content = frame?.contentDocument?.querySelector('.cm-content');
      if (!host || host.hidden || host.getBoundingClientRect().width === 0) return null;
      if (!content || !content.textContent.includes('outside line')) return null;
      const box = frame.getBoundingClientRect();
      const line = content.getBoundingClientRect();
      return [Math.round(box.x + line.x + line.width / 2), Math.round(box.y + line.y + line.height / 2)];
    })()`);
    let editor;
    try {
      editor = await until("the editor on screen with the file", editorReady, 20_000).catch(async error => {
        // Where the surface's frame stands: placed and shown by the page, and
        // loaded inside.
        const frames = await evaluate(`[...document.querySelectorAll('iframe')].map(frame => {
          const host = frame.parentElement;
          const box = host.getBoundingClientRect();
          return { hidden: host.hidden, transform: host.style.transform, clip: host.style.clipPath,
            box: [box.x, box.y, box.width, box.height].map(Math.round),
            editor: !!frame.contentDocument?.querySelector('.cm-content') };
        })`);
        throw new Error(`${error.message}; frames: ${JSON.stringify(frames)}`);
      });
    } finally {
      console.log(`editor: ${await screenshot("editor")}`);
    }
    await click(editor);
    await toDocumentEnd();
    await command("Input.insertText", { text: "edited line\n" });
    await key("s", "KeyS", 83, PRIMARY);
    await until("the saved file", () =>
      fs.readFileSync(path.join(repository, "notes.txt"), "utf8").endsWith("outside line\nedited line\n"), 20_000);
    console.log(`saved: ${await screenshot("saved")}`);

    assert.deepEqual(panics, [], "the client runs without a panic");
    ok = true;
  } finally {
    await stopChrome(chrome);
    await stopServer(server);
    if (ok && !process.env.KEEP_WORK) fs.rmSync(work, { recursive: true, force: true });
    else console.log(`logs kept in ${work}`);
  }
  console.log(ok ? "\nthe core flows passed" : "\nthe core flows FAILED");
  process.exit(ok ? 0 : 1);
}

main().catch(error => {
  console.error(error);
  process.exit(1);
});

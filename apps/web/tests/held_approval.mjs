// A run that waits for an approval, seen from the web client, against an
// isolated `parity-fixture` chro-server (the W5 prompt-approval scene's
// server side):
//
//   node apps/web/tests/held_approval.mjs --server <parity-fixture chro-server> --bindgen <dir>
//
// The driver imports a fixture whose only run is running and held open by
// the server (no agent), opens its session, and creates an approval for
// that run as the suite does. The client must follow the run's live log
// stream and show the approval card; Allow must answer it on the server;
// and the run's history before the approval must be in the transcript.
// Controls are found through the accessibility mirror. The work directory
// is removed after a passing run unless KEEP_WORK is set.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

import { assemble } from "../bundle/assemble.mjs";
import { delay, launchChrome, mintHandoff, startServer, stopChrome, stopServer, until } from "./isolated.mjs";

const PROJECT = "00000000-0000-4000-8000-000000000001";
const TASK = "00000000-0000-4000-8000-000000000011";
const RUN = "00000000-0000-4000-8000-000000000021";
const PROMPT = "Check the working tree before changing anything.";

/// The fixture: one project, one task in progress, its run held open
/// waiting for an approval, with the history the agent wrote so far.
function heldRunFixture() {
  const at = "2026-12-04T08:50:00Z";
  return {
    format: 1,
    clock: "2026-12-04T09:00:00Z",
    projects: [{ id: PROJECT, slug: "held", name: "Held", repository: "repo", created_at: at, updated_at: at }],
    tasks: [{
      id: TASK, slug: "check-tree", project_id: PROJECT, title: "Check the working tree", prompt: PROMPT,
      status: "in_progress", last_executor: "CLAUDE_CODE", created_at: at, updated_at: at,
    }],
    runs: [{
      id: RUN, slug: "check-tree-1", task_id: TASK, status: "running", awaiting_approval: true,
      run_reason: "desktop", executor_action: "CLAUDE_CODE", executor_label: "CLAUDE_CODE",
      started_at: at, created_at: at, updated_at: at,
      log: [
        { type: "user_prompt", payload: PROMPT },
        { type: "stdout", payload: JSON.stringify({ type: "system", subtype: "init", session_id: "held-session", model: "claude-stand-in" }) },
        { type: "stdout", payload: JSON.stringify({ type: "assistant", message: { role: "assistant", content: [{ type: "text", text: "I will look at the working tree first." }] } }) },
      ],
    }],
    sessions: [{
      id: "00000000-0000-4000-8000-000000000031", task_id: TASK, run_id: RUN,
      external_session_id: "held-session", prompt: PROMPT, created_at: at, updated_at: at,
    }],
  };
}

function option(name) {
  const index = process.argv.indexOf(name);
  if (index < 0 || index + 1 >= process.argv.length) {
    throw new Error(`usage: held_approval.mjs --server <parity-fixture chro-server> --bindgen <dir> (missing ${name})`);
  }
  return path.resolve(process.argv[index + 1]);
}

async function main() {
  const serverBinary = option("--server");
  const bindgen = option("--bindgen");
  const work = fs.mkdtempSync(path.join(os.tmpdir(), "host-web-held-"));
  console.log(`work directory: ${work}`);
  await assemble({ bindgen, out: path.join(work, "bundle"), version: "held-approval", precompress: false });
  // The fixture's repository, beside the server's database.
  const repository = path.join(work, "repo");
  fs.mkdirSync(repository);
  fs.writeFileSync(path.join(repository, "notes.txt"), "first line\n");
  const identity = { GIT_AUTHOR_NAME: "Fixture", GIT_AUTHOR_EMAIL: "fixture@example.invalid",
    GIT_COMMITTER_NAME: "Fixture", GIT_COMMITTER_EMAIL: "fixture@example.invalid" };
  const git = (...args) => execFileSync("git", ["-C", repository, ...args], { env: { ...process.env, ...identity } });
  git("init", "--quiet", "--initial-branch=main");
  git("add", "notes.txt");
  git("commit", "--quiet", "-m", "Initial commit");

  // A parity-fixture server is a debug build, which keeps its assets in its
  // source tree unless told otherwise.
  const { server, origin, ownerToken } = await startServer(serverBinary, work,
    { CHRO_ASSET_DIR: path.join(work, "assets") });
  const api = async (method, route, body) => {
    const response = await fetch(`${origin}${route}`, {
      method,
      headers: { authorization: `Bearer ${ownerToken}`, "content-type": "application/json" },
      body: body === undefined ? undefined : JSON.stringify(body),
    });
    const text = await response.text();
    assert.ok(response.ok, `${method} ${route}: HTTP ${response.status} ${text}`);
    return text ? JSON.parse(text) : null;
  };
  let chrome;
  let ok = false;
  try {
    const imported = await api("POST", "/rpc/parity/fixture", heldRunFixture());
    assert.equal(imported.runs, 1, `the import: ${JSON.stringify(imported)}`);
    await api("PUT", "/rpc/ui-state", { "chro:onboarding:v1:complete": true });

    chrome = await launchChrome(work);
    const { devtools } = chrome;
    const { targetInfos } = await devtools.send("Target.getTargets");
    const page = targetInfos.find(target => target.type === "page");
    const { sessionId } = await devtools.send("Target.attachToTarget", { targetId: page.targetId, flatten: true });
    const command = (method, params) => devtools.send(method, params, sessionId);
    const panics = [];
    const pageLog = fs.createWriteStream(path.join(work, "page.log"));
    devtools.on(message => {
      if (message.sessionId !== sessionId || message.method !== "Runtime.consoleAPICalled") return;
      const text = message.params.args.map(arg => arg.value ?? arg.description).join(" ");
      if (text.startsWith("panicked at")) panics.push(text.split("\n").slice(0, 2).join(" "));
      pageLog.write(`${message.params.type}: ${text}\n`);
    });
    await command("Runtime.enable");
    await command("Page.enable");
    await command("Emulation.setDeviceMetricsOverride", { width: 1280, height: 800, deviceScaleFactor: 1, mobile: false });
    const evaluate = async expression => {
      const { result, exceptionDetails } = await command("Runtime.evaluate",
        { expression, awaitPromise: true, returnByValue: true });
      if (exceptionDetails) throw new Error(JSON.stringify(exceptionDetails));
      return result.value;
    };
    let shot = 0;
    const screenshot = async name => {
      const { data } = await command("Page.captureScreenshot", { format: "png" });
      const file = path.join(work, `${String(++shot).padStart(2, "0")}-${name}.png`);
      fs.writeFileSync(file, Buffer.from(data, "base64"));
      return file;
    };
    const nodes = () => evaluate(`[...document.querySelectorAll('[id^="gpui-a11y-"]')].map(node => ({
      id: node.id, role: node.getAttribute('role'), label: node.getAttribute('aria-label'),
    }))`);
    const has = async (label, role) =>
      (await nodes()).some(node => node.label === label && (role === undefined || node.role === role));
    const shown = async () => (await nodes()).map(node => `${node.role}:${node.label}`).join(", ");
    const waitFor = (what, probe, milliseconds = 20_000) => until(what, probe, milliseconds).catch(async error => {
      throw new Error(`${error.message}; the window shows ${await shown()}`);
    });

    // The session of the held run, opened from the address.
    const token = await mintHandoff(origin, ownerToken);
    await command("Page.navigate", { url: `${origin}/auth/handoff?token=${token}#/projects/${PROJECT}/session/${TASK}` });
    await until("the accessibility mirror's button", () =>
      evaluate("!!document.querySelector('[data-gpui-accessibility] button')"), 60_000);
    await evaluate("document.querySelector('[data-gpui-accessibility] button').click()");
    await waitFor("the held run's session", () => has("Check the working tree", "tab"));
    await delay(1_000);
    console.log(`session: ${await screenshot("session")}`);

    // The suite's step: an approval for the held run, created on the server.
    const approval = await api("POST", "/rpc/approvals",
      { task_run_id: RUN, tool_name: "Bash", tool_input: { command: "git status" } });
    await waitFor("the approval card", () => has("Approval required", "group"));
    assert.ok(await has("Allow", "button") && await has("Deny", "button"), await shown());
    console.log(`approval: ${await screenshot("approval")}`);

    // Allow answers it on the server.
    const allow = (await nodes()).find(node => node.label === "Allow" && node.role === "button");
    await evaluate(`document.getElementById(${JSON.stringify(allow.id)}).click()`);
    await until("the server to record the answer", async () =>
      !JSON.stringify((await api("GET", `/rpc/approvals/${approval.id}`)).status).includes("pending"), 20_000);
    await waitFor("the card to close", async () => !(await has("Approval required", "group")));
    console.log(`answered: ${await screenshot("answered")}`);

    // What the agent wrote before the run stopped for the approval. (The
    // prompt shows without it: the session carries the prompt itself.)
    await waitFor("the agent's reply from the held run's log (the server's live store for a held \
run must replay the log it was imported with)", () => has("Assistant response", "listitem"), 10_000);

    assert.deepEqual(panics, [], "the client runs without a panic");
    ok = true;
  } finally {
    await stopChrome(chrome);
    await stopServer(server);
    if (ok && !process.env.KEEP_WORK) fs.rmSync(work, { recursive: true, force: true });
    else console.log(`logs kept in ${work}`);
  }
  console.log(ok ? "\nthe held approval passed" : "\nthe held approval FAILED");
  process.exit(ok ? 0 : 1);
}

main().catch(error => {
  console.error(error);
  process.exit(1);
});

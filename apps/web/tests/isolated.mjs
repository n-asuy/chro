// Shared by the browser drivers: an isolated chro-server serving a bundle,
// headless Chrome with a fresh profile, and a small DevTools client.
//
// The server gets a fresh database, home, temporary directory, runtime file
// and port, and no inherited CHRO_* variable, so it never touches a running
// chro app or its data. Chrome gets a fresh profile and no window.
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import fs from "node:fs";
import path from "node:path";

export const delay = milliseconds => new Promise(resolve => setTimeout(resolve, milliseconds));

export async function until(what, probe, timeoutMilliseconds = 30_000) {
  const deadline = Date.now() + timeoutMilliseconds;
  for (;;) {
    const value = await probe();
    if (value) return value;
    if (Date.now() > deadline) throw new Error(`timed out waiting for ${what}`);
    await delay(100);
  }
}

/// Starts chro-server on a fresh port and data, serving the bundle in
/// `<work>/bundle`; resolves once its runtime file names its origin and
/// owner token. `env` adds variables to the server's otherwise empty
/// environment.
export async function startServer(binary, work, env = {}) {
  const { server, runtimeFile } = spawnServer(binary, work, env);
  const runtime = await until("the server's runtime file", () =>
    fs.existsSync(runtimeFile) && JSON.parse(fs.readFileSync(runtimeFile, "utf8")));
  assert.ok(runtime.owner_token, "runtime.json names the owner token");
  return { server, origin: new URL(runtime.url).origin, ownerToken: runtime.owner_token };
}

/// Stops the server, forcefully after ten seconds.
export async function stopServer(server) {
  server.kill("SIGTERM");
  await Promise.race([new Promise(resolve => server.once("exit", resolve)), delay(10_000)]);
  if (server.exitCode === null) server.kill("SIGKILL");
}

function spawnServer(binary, work, extra) {
  const runtimeFile = path.join(work, "runtime.json");
  for (const directory of ["home", "tmp", "worktrees"]) fs.mkdirSync(path.join(work, directory));
  const log = fs.openSync(path.join(work, "server.log"), "w");
  const server = spawn(binary, [
    "--db-path", path.join(work, "chro.db"),
    "--port", "0",
    "--mobile-port", "0",
    "--no-open",
  ], {
    // Built from nothing: no CHRO_* identity of the session running this.
    env: {
      PATH: process.env.PATH,
      LANG: "en_US.UTF-8",
      HOME: path.join(work, "home"),
      TMPDIR: path.join(work, "tmp"),
      CHRO_RUNTIME_FILE: runtimeFile,
      CHRO_CONFIG_PATH: path.join(work, "config.json"),
      CHRO_WORKTREE_DIR: path.join(work, "worktrees"),
      CHRO_WEB_BUNDLE: path.join(work, "bundle"),
      ...extra,
    },
    stdio: ["ignore", log, log],
  });
  return { server, runtimeFile };
}

/// A minimal Chrome DevTools Protocol client over the browser endpoint,
/// with flattened page sessions.
export class Devtools {
  constructor(socket) {
    this.socket = socket;
    this.next = 1;
    this.pending = new Map();
    this.listeners = [];
    socket.addEventListener("message", event => {
      const message = JSON.parse(event.data);
      if (message.id && this.pending.has(message.id)) {
        const { resolve, reject } = this.pending.get(message.id);
        this.pending.delete(message.id);
        if (message.error) reject(new Error(JSON.stringify(message.error)));
        else resolve(message.result);
      } else if (message.method) {
        for (const listener of this.listeners) listener(message);
      }
    });
  }

  static async connect(url) {
    const socket = new WebSocket(url);
    await new Promise((resolve, reject) => {
      socket.addEventListener("open", resolve, { once: true });
      socket.addEventListener("error", reject, { once: true });
    });
    return new Devtools(socket);
  }

  send(method, params = {}, sessionId = undefined) {
    const id = this.next++;
    this.socket.send(JSON.stringify({ id, method, params, sessionId }));
    return new Promise((resolve, reject) => this.pending.set(id, { resolve, reject }));
  }

  on(listener) {
    this.listeners.push(listener);
  }
}

/// Stops the browser and waits until it has exited, forcefully after ten
/// seconds, so its profile can be removed: Chromium on Linux keeps writing
/// it for a moment after the signal.
export async function stopChrome(chrome) {
  if (!chrome) return;
  const { browser } = chrome;
  if (browser.exitCode !== null || browser.signalCode !== null) return;
  const exited = new Promise(resolve => browser.once("exit", resolve));
  browser.kill();
  const timer = setTimeout(() => browser.kill("SIGKILL"), 10_000);
  await exited;
  clearTimeout(timer);
}

export async function launchChrome(work) {
  const chrome = process.env.CHROME ??
    (process.platform === "darwin"
      ? "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"
      : "chromium");
  const profile = path.join(work, "profile");
  const log = fs.openSync(path.join(work, "chrome.log"), "w");
  const browser = spawn(chrome, [
    "--headless=new",
    "--no-first-run",
    "--no-default-browser-check",
    "--disable-popup-blocking",
    "--remote-debugging-port=0",
    `--user-data-dir=${profile}`,
    ...(process.env.CHROME_FLAGS ? process.env.CHROME_FLAGS.split(" ") : []),
    "about:blank",
  ], { stdio: ["ignore", log, log] });
  const activePort = path.join(profile, "DevToolsActivePort");
  const [port, browserPath] = await until("Chrome's DevTools port", () =>
    fs.existsSync(activePort) && fs.readFileSync(activePort, "utf8").split("\n"));
  const devtools = await Devtools.connect(`ws://127.0.0.1:${port}${browserPath}`);
  return { browser, devtools };
}

/// Opens a new browser session on the server, as `chro web` does, and
/// returns its handoff token.
export async function mintHandoff(origin, ownerToken) {
  const response = await fetch(`${origin}/auth/handoff`, {
    method: "POST",
    headers: { authorization: `Bearer ${ownerToken}` },
  });
  assert.equal(response.status, 200, await response.clone().text());
  return (await response.json()).token;
}


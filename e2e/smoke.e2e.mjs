/**
 * The installed Linux package: its window draws in WebKitGTK, the interface reaches the Rust
 * side, and the bundled helpers and licences came along. Nothing else opens what users install.
 *
 *   sudo apt-get install ./gameyfin-app_*.deb webkit2gtk-driver xvfb dbus-daemon
 *   xvfb-run dbus-run-session npm run test:package
 */

import assert from "node:assert/strict";
import { execFileSync, spawn } from "node:child_process";
import fs from "node:fs";
import http from "node:http";
import os from "node:os";
import path from "node:path";
import { after, before, it } from "node:test";

import { Driver } from "./lib/webdriver.mjs";

const APP = process.env.GAMEYFIN_APP ?? "/usr/bin/gameyfin-app";
const PORT = 4444;
/** What the app printed, for the CI step that shows it after a failure. */
const LOG = path.join(os.tmpdir(), "gameyfin-smoke.log");
const base = `http://127.0.0.1:${PORT}`;

let home;
let driver;
let app;

before(async () => {
  home = fs.mkdtempSync(path.join(os.tmpdir(), "gameyfin-smoke-"));
  // The app inherits this environment, so a developer's own profile stays out of it.
  // Tauri lets itself be automated only when asked to.
  const env = { ...process.env, HOME: home, TAURI_WEBVIEW_AUTOMATION: "true" };
  for (const name of ["CONFIG", "DATA", "CACHE"]) env[`XDG_${name}_HOME`] = path.join(home, name.toLowerCase());
  // Into a file: the app inherits these too, and the test runner waits for a pipe to close.
  const log = fs.openSync(LOG, "w");
  driver = spawn(process.env.WEBKIT_WEBDRIVER ?? "WebKitWebDriver", [`--port=${PORT}`], {
    env,
    stdio: ["ignore", log, log],
    detached: true,
  });
  for (let i = 0; !(await fetch(`${base}/status`).then((r) => r.ok, () => false)); i++) {
    assert.ok(i < 50, "WebKitWebDriver did not start");
    await new Promise((r) => setTimeout(r, 200));
  }
  app = await Driver.start(base, { "webkitgtk:browserOptions": { binary: APP, args: [] } });
});

after(async () => {
  // The whole group, so an app that would not quit does not outlive the test.
  await Promise.race([app?.quit(), new Promise((r) => setTimeout(r, 5000).unref())]);
  if (driver) process.kill(-driver.pid, "SIGKILL");
  if (home) fs.rmSync(home, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 });
});

const says = (text) => app.waitFor(`"${text}"`, async () => (await app.text()).includes(text), 30_000);

it("opens on the first-start screen", async () => {
  await says("Welcome to Gameyfin");
});

it("asks the Rust side about a server, and says when nothing answers", async () => {
  await app.fill("#server-url", "http://127.0.0.1:9");
  await app.waitFor("Continue", () => app.clickByText("Continue"));
  await app.waitFor("the error", () => app.text("[role=alert]"), 30_000);
});

it("goes on to sign in once a server answers", async (t) => {
  const asked = [];
  const server = http.createServer((req, res) => {
    asked.push(req.url);
    res.end("<title>Gameyfin</title>");
  });
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  t.after(() => server.close());
  await app.fill("#server-url", `http://127.0.0.1:${server.address().port}`);
  await app.waitFor("Continue", () => app.clickByText("Continue"));
  await says("Sign in to your account.");
  assert.notEqual(asked.length, 0, "the server was never asked");
});

it("brings its helpers and licences", () => {
  const bin = path.dirname(APP);
  for (const helper of ["ludusavi", "umu-run"]) {
    execFileSync(path.join(bin, helper), ["--version"], { stdio: "pipe", env: { ...process.env, HOME: home } });
  }
  const docs = path.join(bin, "../share/doc/gameyfin-app");
  for (const file of ["LICENSE", "licenses/ludusavi.txt", "licenses/umu-launcher.txt"]) {
    assert.ok(fs.statSync(path.join(docs, file)).size > 0, file);
  }
});

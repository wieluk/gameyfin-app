/**
 * The UI in states a real server will not produce on demand: a server that cannot resume,
 * every save state at once, a failing Back up all, and the window sizes, themes and layouts.
 * Runs the frontend under `vite` in Chromium, with backend commands answered by the test.
 *
 *   npx playwright-core install chromium-headless-shell     # once
 *   npm run test:e2e
 *
 * Chromium matches WebView2 (Windows), not WebKitGTK (Linux); smoke.e2e.mjs starts that one.
 */

import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { after, afterEach, before, describe, it } from "node:test";
import { fileURLToPath } from "node:url";

import { chromium } from "playwright-core";

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const SHOTS = process.env.E2E_SCREENSHOTS ?? path.join(os.tmpdir(), "gameyfin-e2e", "ui-screenshots");
const GiB = 1024 ** 3;

let vite;
let base = process.env.UI_URL;
let browser;
let page;
let errors = [];

before(async () => {
  if (!base) {
    const port = 4100 + Math.floor(Math.random() * 400);
    const log = path.join(os.tmpdir(), `gameyfin-e2e-vite-${port}.log`);
    vite = spawn(process.execPath, [path.join(ROOT, "node_modules/vite/bin/vite.js"), "--host", "127.0.0.1", "--port", String(port), "--strictPort"], {
      cwd: ROOT,
      stdio: ["ignore", fs.openSync(log, "w"), fs.openSync(log, "a")],
    });
    base = `http://127.0.0.1:${port}`;
    for (let i = 0; ; i++) {
      if (await fetch(base).then((r) => r.ok, () => false)) break;
      if (i > 150) throw new Error(`vite did not start:\n${fs.readFileSync(log, "utf8")}`);
      await new Promise((r) => setTimeout(r, 200));
    }
  }
  browser = await chromium.launch({ executablePath: process.env.CHROMIUM || undefined });
  fs.mkdirSync(SHOTS, { recursive: true });
});

after(async () => {
  await browser?.close();
  vite?.kill();
});

afterEach(async () => {
  await page?.context().close();
  assert.deepEqual(errors, [], "the page logged errors");
});

/**
 * Opens `route` with `setup` run in the page first. `setup` fills `window.__handlers`: a
 * command name to a function of its arguments, answering in place of the built-in fixtures.
 */
async function open(route, setup = () => {}, { viewport = { width: 1280, height: 800 }, platform, arg } = {}) {
  const context = await browser.newContext({ viewport });
  page = await context.newPage();
  errors = [];
  page.on("pageerror", (e) => errors.push(String(e)));
  page.on("console", (m) => m.type() === "error" && errors.push(m.text()));

  await page.addInitScript(
    ([source, fixtures, os, a]) => {
      window.__handlers = {};
      window.__calls = [];
      if (os) Object.defineProperty(navigator, "platform", { get: () => os });
      // Setups run here with no imports, so the shared fixtures come along as source.
      new Function("arg", `const allSaveStatesInPage = ${fixtures}; (${source})(arg);`)(a);
    },
    [setup.toString(), allSaveStates.toString(), platform, arg],
  );
  // Commands the test answers go to its handlers; the rest keep the built-in fixtures.
  await page.route("**/src/lib/mock.ts*", async (r) => {
    const res = await r.fetch();
    const body = (await res.text()).split("//# sourceMappingURL")[0];
    const fallback = "return answers[command] ?? null;";
    assert.ok(body.includes(fallback), "mock.ts changed shape; update e2e/ui.e2e.mjs");
    const patched = body.replace(
      fallback,
      `window.__calls.push([command, args ?? {}]);
       const handler = window.__handlers[command];
       if (handler) return (await handler(args ?? {}, answers)) ?? null;
       ${fallback}`,
    );
    await r.fulfill({ response: res, body: patched });
  });
  // The backend pushes state changes as events, which a browser never gets; handlers call
  // `window.__changed()` to refetch instead.
  await page.route("**/src/main.tsx*", async (r) => {
    const res = await r.fetch();
    const body = (await res.text()).split("//# sourceMappingURL")[0];
    await r.fulfill({ response: res, body: `${body};window.__changed = () => queryClient.invalidateQueries();` });
  });
  await page.goto(base + route);
  return page;
}

const calls = (command) => page.evaluate((c) => window.__calls.filter(([n]) => n === c).map(([, a]) => a), command);

/** The arguments of each call to `command`, once there are `count` of them. */
async function called(command, count = 1) {
  await page.waitForFunction(([c, n]) => window.__calls.filter(([name]) => name === c).length >= n, [command, count]);
  return calls(command);
}

async function shot(name) {
  await page.screenshot({ path: path.join(SHOTS, `${name}.png`) });
}

/** The page scrolls sideways, or something sticks out of the window. */
function overflow() {
  return page.evaluate(() => {
    const out = [];
    if (document.scrollingElement.scrollWidth > innerWidth) out.push(`page is ${document.scrollingElement.scrollWidth}px wide`);
    for (const el of document.querySelectorAll("header *, .game-header *, .game-line *, [role=dialog] button")) {
      const r = el.getBoundingClientRect();
      if (r.width && (r.right > innerWidth + 1 || r.left < -1)) out.push(`${el.tagName} "${el.innerText?.slice(0, 30)}" at ${Math.round(r.right)}`);
    }
    return out;
  });
}

/** A Downloads row or Saves row by its title. */
const row = (title) => page.locator("article, .rounded-xl").filter({ hasText: title }).last();

// In the page: every save state there is, as the Saves list receives them.
function allSaveStates() {
  const remote = {
    id: "9", gameId: 1, gameTitle: "Hollow Knight", sizeBytes: 2048, contentHash: "x", platform: "PROTON",
    installationId: "other", deviceName: "Deck", ludusaviTitle: "Hollow Knight", locked: false,
    createdAt: new Date(Date.now() - 3600e3).toISOString(),
  };
  const r = (gameId, title, state, installed = true, versions = 1) => ({
    gameId, title, installed, state, versions, newestAt: remote.createdAt, newestDevice: "Deck",
    sizeBytes: 2048, remotePlatform: null, identified: true,
  });
  window.__rows = [
    r(10, "In Sync Game", { kind: "in-sync", lastSyncedAt: remote.createdAt }),
    r(11, "Played Here", { kind: "local-newer", localAt: remote.createdAt }),
    r(12, "Fresh Install", { kind: "never-synced" }, true, 0),
    r(13, "Broken Backup", { kind: "failed", message: "The server is out of space." }),
    r(14, "Newer Elsewhere", { kind: "remote-newer", remoteAt: remote.createdAt, device: "Deck" }),
    r(15, "Two Saves", { kind: "conflict", localAt: remote.createdAt, remote }),
    r(16, "Windows Save", { kind: "platform-mismatch", local: "LINUX", remote: "WINDOWS" }),
    r(17, "Who Is This", { kind: "unmatched", candidates: [] }, true, 0),
    r(18, "Not Here", { kind: "remote-newer", remoteAt: remote.createdAt, device: "Deck" }, false),
  ];
  window.__handlers.save_overview = ({ scope }) =>
    scope === "installed" ? window.__rows.filter((x) => x.installed) : window.__rows;
}

describe("Updating", () => {
  it("shows the release notes, scrolling between a fixed header and footer, then the progress", async () => {
    await open("/settings?tab=about", () => {
      const change = (n) => `- Change number ${n} that is long enough to wrap onto a second line in a narrow window`;
      const releases = ["1.2.0", "1.1.0", "1.0.1"].map((version) => ({
        version,
        notes: `### Changes\n\n${Array.from({ length: 12 }, (_, n) => change(n + 1)).join("\n")}`,
        publishedAt: "2026-12-23T10:00:00Z",
      }));
      window.__handlers.get_settings = (_, answers) => ({ ...answers.get_settings, checkForUpdates: true });
      window.__handlers.update_status = (_, answers) => ({
        ...answers.update_status,
        currentVersion: "1.0.0", latestVersion: "1.2.0", available: true, canInstall: true, channel: "flatpak", releases,
      });
      window.__handlers.install_update = () => new Promise(() => {});
    }, { viewport: { width: 800, height: 600 } });

    await page.getByRole("button", { name: "Review update" }).first().click();
    const dialog = page.getByRole("dialog");
    const notes = dialog.getByRole("region", { name: "What is new" });
    await notes.getByText("1.0.1").waitFor();
    await shot("update-notes");
    assert.ok(await notes.evaluate((el) => el.scrollHeight > el.clientHeight), "the notes scroll");
    const update = dialog.getByRole("button", { name: "Update to 1.2.0" });
    const box = await update.boundingBox();
    assert.ok(box.y + box.height <= 600, "the button stays in the window");
    assert.deepEqual(await overflow(), []);

    await update.click();
    await dialog.getByRole("progressbar").waitFor();
    await shot("update-running");
    await dialog.getByRole("button", { name: "Hide" }).click();
    await page.getByRole("button", { name: "Details" }).waitFor();
    await shot("update-banner");
    assert.equal((await calls("install_update")).length, 1);
  });
});

describe("A library file that cannot be read or saved", () => {
  it("says so until it is saved, and reads everything again once it can", async () => {
    await open("/", () => {
      window.__problem = "unreadable";
      window.__handlers.connection_status = (_, answers) => ({ ...answers.connection_status, libraryProblem: window.__problem });
    });
    const banner = page.getByText("Can't read your library file on this PC");
    await banner.waitFor();
    await shot("library-unreadable");
    const before = (await calls("list_entries")).length;
    await page.evaluate(() => { window.__problem = "unsaved"; });
    // Asked again every 15 seconds.
    await banner.waitFor({ state: "detached", timeout: 20_000 });
    await called("list_entries", before + 1);
    const unsaved = page.getByText("Can't save your library file on this PC");
    await unsaved.waitFor();
    await page.evaluate(() => { window.__problem = null; });
    await unsaved.waitFor({ state: "detached", timeout: 20_000 });
  });
});

describe("Downloads", () => {
  // In the page: Disco Elysium downloads from a server without Range support; Pause pauses it.
  function noResume() {
    const state = { kind: "downloading", receivedBytes: 4.2 * 1024 ** 3, totalBytes: 21 * 1024 ** 3, bytesPerSecond: 18 * 1024 ** 2, resumable: false };
    // A fresh object each time, as from the backend, so the cache sees the change.
    window.__handlers.list_entries = (_, answers) =>
      answers.list_entries.map((e) => (e.game.id === 3 ? { ...e, state: { ...state } } : e));
    window.__handlers.pause_download = () => {
      Object.assign(state, { kind: "paused" });
      delete state.bytesPerSecond;
      setTimeout(() => window.__changed());
    };
  }

  it("warns before and after pausing on a server that cannot resume", async () => {
    await open("/downloads", noResume);
    const pause = row("Disco Elysium").getByRole("button", { name: "Pause" });
    assert.equal(await pause.getAttribute("title"), "This server cannot resume downloads, so it will start over.");
    await pause.click();
    assert.deepEqual(await called("pause_download"), [{ gameId: 3 }]);

    await row("Disco Elysium").getByText("Resuming starts it over.").waitFor();
    await row("Disco Elysium").getByRole("button", { name: "Resume" }).waitFor();
    assert.match(await row("Disco Elysium").innerText(), /4\.2 GB of 21\.0 GB/);
    await shot("downloads-paused-no-resume");
  });

  it("shows how far a paused download got", async () => {
    await open("/downloads", noResume);
    await row("Disco Elysium").getByRole("button", { name: "Pause" }).click();
    await row("Disco Elysium").getByRole("button", { name: "Resume" }).waitFor();
    const bar = await row("Disco Elysium").evaluate((el) => {
      const fill = el.querySelector('[class*="h-1.5"] > span');
      return { fill: getComputedStyle(fill).backgroundColor, track: getComputedStyle(fill.parentElement).backgroundColor, width: fill.style.width };
    });
    assert.equal(bar.width, "20%");
    assert.notEqual(bar.fill, "rgba(0, 0, 0, 0)", "the paused fill has no colour (bg-default-400 is not in the theme)");
    assert.notEqual(bar.fill, bar.track);
  });

  it("Resume starts the download again; Cancel asks, and only Cancel download cancels", async () => {
    await open("/downloads", noResume);
    await row("Disco Elysium").getByRole("button", { name: "Pause" }).click();
    await row("Disco Elysium").getByRole("button", { name: "Resume" }).click();
    assert.deepEqual(await called("start_download"), [{ gameId: 3, root: undefined }]);

    await row("Disco Elysium").getByRole("button", { name: "Show Disco Elysium download details" }).click();
    await row("Disco Elysium").getByRole("button", { name: "Cancel" }).click();
    const dialog = page.getByRole("alertdialog");
    await dialog.getByText("Cancel the download of Disco Elysium?").waitFor();
    await dialog.getByRole("button", { name: "Cancel", exact: true }).click();
    assert.deepEqual(await calls("cancel_download"), []);

    await row("Disco Elysium").getByRole("button", { name: "Cancel" }).click();
    await page.getByRole("alertdialog").getByRole("button", { name: "Cancel download" }).click();
    assert.deepEqual(await called("cancel_download"), [{ gameId: 3 }]);
  });

  it("counts a paused download in the Downloads badge and shows Resume on its tile", async () => {
    await open("/", noResume);
    await page.getByText("Disco Elysium").first().waitFor();
    const badge = () => page.locator("nav, aside").getByRole("link", { name: /Downloads/ }).innerText();
    const before = await badge();
    await page.evaluate(() => window.__handlers.pause_download());
    await page.getByText("Paused, 4.2 GB of 21.0 GB").waitFor();
    assert.equal(await badge(), before, "paused still counts as pending");
    const card = page.locator("article").filter({ hasText: "Disco Elysium" });
    assert.match(await card.innerText(), /Paused/);
    await shot("library-paused-tile");
  });

  it("search narrows the list, and Remove stopped asks before it takes the paused one", async () => {
    await open("/downloads", noResume);
    await row("Disco Elysium").getByRole("button", { name: "Pause" }).click();
    await row("Disco Elysium").getByRole("button", { name: "Resume" }).waitFor();
    await page.getByLabel("Search downloads").fill("no such game");
    await page.getByText('No download matches "no such game"').waitFor();
    await page.getByRole("button", { name: "More download actions" }).click();
    await page.getByRole("menuitem", { name: "Rescan folders" }).waitFor();
    assert.equal(await page.getByRole("menuitem", { name: "Remove stopped" }).count(), 0);
    await page.keyboard.press("Escape");

    await page.getByLabel("Search downloads").fill("disco");
    await page.getByRole("button", { name: "More download actions" }).click();
    await page.getByRole("menuitem", { name: "Remove stopped" }).click();
    const dialog = page.getByRole("alertdialog");
    await dialog.getByText("Remove 1 stopped download?").waitFor();
    assert.deepEqual(await calls("cancel_download"), []);
    await shot("downloads-remove-stopped");
    await dialog.getByRole("button", { name: "Remove stopped" }).click();
    assert.deepEqual(await called("cancel_download"), [{ gameId: 3 }]);
  });
});

describe("Install dialog", () => {
  // In the page: Hades is unpacked, with one program in it that may or may not be a setup.
  function unpacked(recognised) {
    window.__handlers.list_entries = (_, answers) =>
      answers.list_entries.map((e) =>
        e.game.id === 5
          ? { ...e, state: { kind: "extracted", path: "/games/dl/hades", setupCandidates: recognised ? ["setup.exe"] : [], archivePresent: false } }
          : e,
      );
    window.__handlers.install_options = () => ({
      needsInstallPath: true,
      payload: "unpacked files",
      options: [{ key: "move", label: "Move into your games folder", description: "For a game that runs straight from its files, with no setup step.", interactive: false, blockedBy: null }],
      windowsInstallPath: "C:\\Games\\Hades",
      defaultInstallDir: "/games/Hades",
      browseDir: "/games/dl/hades",
      unsupported: null,
      setups: [
        { path: recognised ? "setup.exe" : "Hades.exe", role: recognised ? "game" : "other", matched: recognised, recommended: recognised, silent: false, superseded: false, installed: false },
      ],
    });
  }

  for (const recognised of [true, false]) {
    it(recognised ? "leads with the setup programs when there is one" : "leads with Move when no program is a setup", async () => {
      await open("/downloads", unpacked, { arg: recognised });
      await row("Hades").getByRole("button", { name: "Install" }).click();
      const dialog = page.getByRole("dialog");
      await dialog.getByText("Install Hades").waitFor();
      await shot(`install-${recognised ? "setup" : "no-setup"}`);
      const cards = await dialog.locator("section h3").allInnerTexts();
      if (recognised) {
        assert.deepEqual(cards.map((c) => c.replace(/\s+/g, " ").trim()), ["Run the setup programs Recommended", "Move into your games folder"]);
      } else {
        assert.deepEqual(cards, ["Move into your games folder"], "Hades.exe is the game, not a setup program");
      }
    });
  }
});

describe("Saves", () => {
  it("puts what needs you first and counts it in buttons", async () => {
    await open("/saves", allSaveStates);
    await page.getByText("Two Saves").waitFor();
    const titles = await page.locator(".game-line .font-semibold[title]").evaluateAll((ps) => ps.map((p) => p.firstChild.textContent.trim()));
    assert.deepEqual(titles, [
      "Two Saves", "Windows Save", "Who Is This", "Broken Backup", "Newer Elsewhere", "Played Here", "Fresh Install", "In Sync Game",
    ]);
    for (const [name, count] of [["Review", 3], ["Failed", 1], ["To restore", 1], ["To back up", 2]]) {
      await page.getByRole("button", { name: new RegExp(`^${name}\\s*${count}$`) }).waitFor();
    }
    await shot("saves-all-states");
  });

  it("Show picks the list and is remembered", async () => {
    await open("/saves", allSaveStates);
    await page.getByLabel("Show saves for").selectOption("all");
    await page.getByText("Not Here").waitFor();
    assert.equal(await row("Not Here").getByText("Install to restore").count(), 1);
    await page.reload();
    await page.getByText("Not Here").waitFor();
    assert.equal(await page.getByLabel("Show saves for").inputValue(), "all");
  });

  it("Search narrows by title and says when nothing matches", async () => {
    await open("/saves", allSaveStates);
    await page.getByLabel("Search saves").fill("sav");
    await page.getByText("Two Saves").waitFor();
    assert.equal(await page.getByText("In Sync Game").count(), 0);
    await page.getByLabel("Search saves").fill("zzz");
    await page.getByText('Nothing matches "zzz"').waitFor();
  });

  it("Back up all skips what needs a decision, shows progress, and names what failed", async () => {
    await open("/saves", () => {
      allSaveStatesInPage();
      window.__handlers.backup_saves = async ({ gameId }) => {
        await new Promise((r) => setTimeout(r, 250));
        if (gameId === 13) throw "The server is out of space.";
        return { kind: "in-sync", lastSyncedAt: new Date().toISOString() };
      };
    });
    await page.getByRole("button", { name: "More save actions" }).click();
    assert.deepEqual(await page.getByRole("menuitem").allInnerTexts(), ["Find saves on this PC", "Open backups folder", "Delete all saves…"]);
    await page.keyboard.press("Escape");
    await page.getByRole("button", { name: "Back up all" }).click();
    const dialog = page.getByRole("alertdialog");
    await dialog.waitFor();
    // In sync, played here, never synced, failed, and another system's line: the rest wait on a decision.
    assert.match(await dialog.innerText(), /Back up 5 games\?/);
    await shot("saves-backup-all-confirm");
    await dialog.getByRole("button", { name: "Back up all" }).click();
    await dialog.getByText(/Backing up .*, 1 of 5…/).waitFor();
    await shot("saves-backup-all-progress");
    await page.getByText("Backed up 4 games. Not finished: Broken Backup. Its row says why.").waitFor();
    assert.deepEqual((await calls("backup_saves")).map((a) => a.gameId).sort(), [10, 11, 12, 13, 16]);
    assert.ok((await calls("backup_saves")).every((a) => a.force === false), "never forced over a newer save");
  });

  it("Delete all saves asks first", async () => {
    await open("/saves", () => {
      window.__handlers.delete_all_saves = () => 7;
    });
    await page.getByRole("button", { name: "More save actions" }).click();
    await page.getByRole("menuitem", { name: "Delete all saves…" }).click();
    await page.getByRole("alertdialog").waitFor();
    assert.deepEqual(await calls("delete_all_saves"), [], "nothing is deleted before confirming");
    await page.getByRole("alertdialog").getByRole("button", { name: /Delete/ }).last().click();
    await page.getByText("Deleted 7 saves.").waitFor();
  });
});

describe("Game details", () => {
  // In the page: Hades carries an admin note and a series, as Gameyfin 2.8 sends them.
  function noted() {
    window.__handlers.list_entries = (_, answers) =>
      answers.list_entries.map((e) =>
        e.game.id === 5
          ? { ...e, game: { ...e.game, comment: "Install with **setup.exe**, then untick *Launch*.", series: ["Hades"] } }
          : e,
      );
  }

  it("shows the admin note above the summary and filters by series", async () => {
    await open("/", noted);
    await page.locator("article").filter({ hasText: "Hades" }).getByRole("button").first().click();
    const dialog = page.getByRole("dialog", { name: "Hades" });
    const note = dialog.getByRole("region", { name: "Information" });
    await note.waitFor();
    assert.equal(await note.locator("strong").innerText(), "setup.exe");
    await shot("game-details-note");

    await dialog.getByRole("button", { name: "Hades", exact: true }).click();
    await dialog.waitFor({ state: "detached" });
    assert.equal(await page.getByLabel("All series").inputValue(), "Hades");
    assert.deepEqual(await page.locator("article h3").allInnerTexts(), ["Hades"]);
  });
});

describe("layouts", () => {
  const variants = [
    { name: "dark-1280", viewport: { width: 1280, height: 800 } },
    { name: "smallest-940", viewport: { width: 940, height: 600 } },
    { name: "light-940", viewport: { width: 940, height: 600 }, light: true },
    { name: "windows-940", viewport: { width: 940, height: 600 }, platform: "Win32" },
    { name: "mac-940", viewport: { width: 940, height: 600 }, platform: "MacIntel" },
    { name: "controller-1280", viewport: { width: 1280, height: 800 }, couch: true },
  ];
  for (const v of variants) {
    for (const [route, ready] of [
      ["/downloads", "Disco Elysium"],
      ["/saves", "Two Saves"],
      ["/installed", "Hollow Knight"],
    ]) {
      it(`${route} fits at ${v.name}`, async () => {
        await open(
          route,
          (opts) => {
            allSaveStatesInPage();
            if (opts.light) window.__handlers.get_settings = (_, answers) => ({ ...answers.get_settings, theme: "light" });
          },
          { viewport: v.viewport, platform: v.platform, arg: { light: v.light } },
        );
        await page.getByText(ready).first().waitFor();
        if (v.couch) {
          await page.evaluate(async () => (await import("/src/state/couch.ts")).useCouch.getState().setCouch(true));
          // The sidebar animates to its larger width.
          await page.waitForTimeout(400);
        }
        await shot(`layout-${route.slice(1)}-${v.name}`);
        assert.deepEqual(await overflow(), []);
      });
    }
  }
});

describe("A start refused without administrator rights", () => {
  // The backend keeps the game installed and puts the failure under `busy`.
  function refusedStart() {
    const busy = { kind: "failed", stage: "launch", message: "It needs administrator rights", elevationRequired: true };
    window.__handlers.list_entries = (_, answers) =>
      answers.list_entries.map((e) => (e.game.id === 1 ? { ...e, state: { ...e.state, busy } } : e));
  }

  it("is explained in Library, and its button retries as administrator", async () => {
    await open("/", refusedStart, { platform: "Win32" });
    const tile = page.locator("article").filter({ hasText: "Hollow Knight" }).first();
    await tile.getByText("Launch failed").waitFor();
    await tile.getByRole("button", { name: "Hollow Knight", exact: true }).click();
    const dialog = page.getByRole("dialog", { name: "Hollow Knight" });
    await dialog.getByText("It needs administrator rights").waitFor();
    await dialog.getByRole("button", { name: "Run as administrator" }).click();
    assert.deepEqual(await called("launch_game_elevated"), [{ gameId: 1 }]);
    assert.deepEqual(await calls("launch_game"), []);
  });

  it("retries as administrator from Installed too", async () => {
    await open("/installed?game=1", refusedStart, { platform: "Win32" });
    await page.getByRole("button", { name: "Run as administrator" }).first().click();
    assert.deepEqual(await called("launch_game_elevated"), [{ gameId: 1 }]);
  });
});

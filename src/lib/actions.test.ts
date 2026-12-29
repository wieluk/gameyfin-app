import { describe, expect, it } from "vitest";

import { backend } from "./backend";
import { failureMessage, isInDownloads, isInstalled, isLocal, needsChooser, primaryAction } from "./actions";
import * as fixture from "./testing";
import type { GameState } from "@/types";

const entry = fixture.testEntry;

describe("isLocal", () => {
  it("counts everything the user could act on without the server", () => {
    expect(isLocal(entry(fixture.installed()))).toBe(true);
    expect(isLocal(entry(fixture.running()))).toBe(true);
    expect(isLocal(entry({ kind: "downloaded", archivePath: "/a.zip", bytes: 10, extractable: true }))).toBe(true);
    expect(
      isLocal(entry({ kind: "extracted", path: "/x", setupCandidates: [], archivePresent: true })),
    ).toBe(true);
  });

  it("excludes a game that exists only on the server", () => {
    expect(isLocal(entry({ kind: "not-installed" }))).toBe(false);
  });

  it("excludes transfers with nothing usable on disk yet", () => {
    // Listed in Downloads, but not finishable without the server.
    expect(
      isLocal(
        entry({ kind: "downloading", receivedBytes: 1, totalBytes: 9, bytesPerSecond: 1, resumable: true }),
      ),
    ).toBe(false);
    expect(isLocal(entry({ kind: "preparing", message: "Setting up" }))).toBe(false);
    expect(isLocal(entry(fixture.failed({ message: "no" })))).toBe(false);
  });

  it("is narrower than the Downloads filter", () => {
    const failed = entry(fixture.failed({ message: "no" }));
    expect(isInDownloads(failed)).toBe(true);
    expect(isLocal(failed)).toBe(false);
  });

  it("agrees with isInstalled for installed games", () => {
    const installed = entry(fixture.installed());
    expect(isInstalled(installed)).toBe(true);
    expect(isLocal(installed)).toBe(true);
  });
});

describe("an installed game with work in progress", () => {
  const preparing = fixture.installed({
    busy: { kind: "preparing", message: "Setting up Wine" },
  });

  it("stays in Installed while its prefix is set up", () => {
    // Setting up Wine must not move a playable game back to Downloads.
    expect(isInstalled(entry(preparing))).toBe(true);
    expect(isInDownloads(entry(preparing))).toBe(false);
    expect(isLocal(entry(preparing))).toBe(true);
  });

  it("offers no Play until the work finishes", () => {
    const action = primaryAction(preparing);
    expect(action.disabled).toBe(true);
    expect(action.label).toBe("Setting up…");
  });

  it("offers Play again once only a failure is left", () => {
    const state = fixture.installed({
      busy: {
        kind: "failed",
        message: "the installer exited with code 1",
        stage: "install",
        elevationRequired: false,
      },
    });
    expect(primaryAction(state).label).toBe("Play");
    expect(primaryAction(state).disabled).toBe(false);
  });
});

describe("an installed game that fails to start", () => {
  const refused = (stage: "launch" | "install", elevationRequired = true) =>
    fixture.installed({ busy: { kind: "failed", message: "It was refused", stage, elevationRequired } });

  it("offers administrator rights when the start was refused without them", () => {
    expect(primaryAction(refused("launch"))).toMatchObject({
      label: "Run as administrator",
      disabled: false,
      run: backend.launchElevated,
    });
  });

  it("offers Play after any other failure", () => {
    expect(primaryAction(refused("launch", false)).run).toBe(backend.launch);
    // The setup was refused, not the game: running that as administrator would not help.
    expect(primaryAction(refused("install")).run).toBe(backend.launch);
  });

  it("says why", () => {
    expect(failureMessage(refused("launch"))).toBe("It was refused");
    expect(failureMessage(fixture.failed({ message: "It broke" }))).toBe("It broke");
    expect(failureMessage(fixture.installed())).toBeNull();
  });
});

describe("a game that fails to start", () => {
  const failedLaunch = fixture.failed({ stage: "launch" });

  it("stays in Installed, because it is", () => {
    // The files are on disk, so re-downloading was never the fix.
    expect(isInstalled(entry(failedLaunch))).toBe(true);
    expect(isInDownloads(entry(failedLaunch))).toBe(false);
    expect(isLocal(entry(failedLaunch))).toBe(true);
  });

  it("offers Play rather than Retry download", () => {
    expect(primaryAction(failedLaunch).label).toBe("Play");
    // Else pressing it opens the install dialog instead.
    expect(needsChooser(failedLaunch)).toBe(false);
  });

  it("offers administrator rights once it would not start without them", () => {
    const refused = fixture.failed({ stage: "launch", elevationRequired: true });
    expect(primaryAction(refused).label).toBe("Run as administrator");
  });

  it("leaves the other failures where they were", () => {
    for (const stage of ["download", "extract", "install"] as const) {
      const state: GameState = fixture.failed({ stage });
      expect(isInDownloads(entry(state))).toBe(true);
      expect(isInstalled(entry(state))).toBe(false);
    }
  });
});

describe("a paused download", () => {
  const paused = entry({ kind: "paused", receivedBytes: 4, totalBytes: 9, resumable: true });

  it("waits in Downloads", () => {
    expect(isInDownloads(paused)).toBe(true);
    expect(isLocal(paused)).toBe(false);
  });

  it("offers Resume, which picks the download up again", () => {
    const action = primaryAction(paused.state);
    expect(action.label).toBe("Resume");
    expect(action.disabled).toBe(false);
  });
});

describe("a finished download", () => {
  const downloaded = (extractable: boolean): GameState => ({
    kind: "downloaded",
    archivePath: "/a",
    bytes: 10,
    extractable,
  });

  it("offers Extract for an archive, since that is what the chooser does next", () => {
    expect(primaryAction(downloaded(true)).label).toBe("Extract");
  });

  it("offers Install for a setup program, which has nothing to unpack", () => {
    expect(primaryAction(downloaded(false)).label).toBe("Install");
  });
});

import { describe, expect, it } from "vitest";

import { canDeleteDownload, isLeftover, outOfSpace, usageByGame } from "./diskUsage";
import { testEntry, testGame } from "./testing";
import type { DiskItem } from "@/bindings/DiskItem";
import type { GameState } from "@/types";

const item = (category: string, gameId: number | null, path: string, bytes: number | null = 10): DiskItem => ({
  root: "/games", category, gameId, path, bytes,
});
const installed = { kind: "installed", path: "/games/(1) Celeste", busy: null } as unknown as GameState;
const entry = (state: GameState, archivePresent = false) =>
  testEntry(state, { game: testGame({ id: 1, title: "Celeste" }), archivePresent });

describe("usageByGame", () => {
  it("makes one row of everything a game keeps, largest first", () => {
    const rows = usageByGame(
      [
        item("Games", 1, "/games/(1) Celeste", 50),
        item("Prefixes", 1, "/games/Prefixes/1", 20),
        item("Games", null, "/games/By hand", 60),
        item("Saves", 7, "/games/Saves/7.zip", null),
      ],
      new Map([[1, entry(installed)]]),
    );
    expect(rows.map((r) => [r.title, r.bytes, r.partial])).toEqual([
      ["Celeste", 70, false],
      ["By hand", 60, false],
      ["Game 7", 0, true],
    ]);
  });
});

describe("isLeftover", () => {
  const download = item("Downloads", 1, "/d");
  const prefix = item("Prefixes", 1, "/p");

  it("offers the download of an installed game, and no other", () => {
    expect(isLeftover(download, entry(installed, true))).toBe(true);
    expect(isLeftover(download, entry(installed, false))).toBe(false);
    const waiting = entry({ kind: "downloaded" } as unknown as GameState, true);
    expect(isLeftover(download, waiting)).toBe(false);
    expect(canDeleteDownload(waiting)).toBe(true);
  });

  it("offers a prefix only when nothing is installed or being installed", () => {
    expect(isLeftover(prefix, undefined)).toBe(true);
    expect(isLeftover(prefix, entry({ kind: "not-installed" }))).toBe(true);
    expect(isLeftover(prefix, entry(installed))).toBe(false);
    expect(isLeftover(prefix, entry({ kind: "installing" } as unknown as GameState))).toBe(false);
  });

  it("never offers a game's files or its saves", () => {
    expect(isLeftover(item("Games", 9, "/g"), undefined)).toBe(false);
    expect(isLeftover(item("Saves", 9, "/s"), undefined)).toBe(false);
  });
});

it("recognises a full drive in what the backend says", () => {
  expect(outOfSpace("not enough space on /games: needs 21.0 GB, 3.0 GB free")).toBe(true);
  expect(outOfSpace("No space left on device (os error 28)")).toBe(true);
  expect(outOfSpace("There is not enough space on the disk. (os error 112)")).toBe(true);
  expect(outOfSpace("connection reset")).toBe(false);
});

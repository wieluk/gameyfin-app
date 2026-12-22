import { expect, it } from "vitest";
import { recentGames } from "@/components/ContinuePlaying";
import { withMember } from "./collections";
import { isInDownloads, isLocal, primaryAction } from "./actions";
import { installed, running, testEntry, testGame } from "./testing";

it("shows only the four most recently played games that can start now", () => {
  const playable = installed({ executable: "game.exe" });
  const date = (id: number) => new Date(2026, 1, id).toISOString();
  const games = [2, 1, 5, 3, 4].map(id =>
    testEntry(playable, { game: testGame({ id }), lastPlayedAt: date(id) }));
  games.push(testEntry(playable), testEntry(running(), { lastPlayedAt: date(8) }),
    testEntry(installed(), { lastPlayedAt: date(9) }),
    testEntry(installed({ executable: "game.exe", busy: { kind: "preparing", message: "Moving" } }),
      { lastPlayedAt: date(10) }));
  expect(recentGames(games).map(e => e.game.id)).toEqual([5, 4, 3, 2]);
});

it("keeps collection membership unique and preserves the other games", () => {
  const ids = [2, 3];
  expect(withMember(ids, 2, true)).toEqual(ids);
  expect(withMember(ids, 1, true)).toEqual([2, 3, 1]);
  expect(withMember(ids, 2, false)).toEqual([3]);
  expect(ids).toEqual([2, 3]);
});

it("shows a queued game in Downloads without offering a second download", () => {
  const entry = testEntry({ kind: "queued", position: 1 });
  expect(isInDownloads(entry)).toBe(true);
  expect(isLocal(entry)).toBe(false);
  expect(primaryAction(entry.state)).toMatchObject({ label: "Queued", disabled: true });
});

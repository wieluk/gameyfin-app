import { describe as group, expect, it } from "vitest";

import {
  attentionSummary,
  backsUp,
  byAttention,
  describe,
  outcomeOf,
  restoredOutcome,
} from "./saveState";
import type { SaveSyncState } from "@/types";

group("restoredOutcome", () => {
  it("says a restore put the save back and where, never that it backed up", () => {
    const outcome = restoredOutcome({
      state: { kind: "in-sync", lastSyncedAt: null },
      files: 1,
      folders: ["/games/Celeste/Saves"],
      savedAt: null,
      device: null,
    });

    expect(outcome.ok).toBe(true);
    expect(outcome.text).toContain("Restored");
    expect(outcome.text).toContain("1 file to /games/Celeste/Saves");
    expect(outcome.text).not.toContain("Backed up");
  });

  it("says when a save went to the registry, which has no files to count", () => {
    const registry = restoredOutcome({
      state: { kind: "in-sync", lastSyncedAt: null },
      files: 0,
      folders: [],
      savedAt: null,
      device: null,
    });
    expect(registry.ok).toBe(true);
    expect(registry.text).toContain("Windows registry");
  });

  it("does not call a restore that wrote nothing a success", () => {
    const unmatched = restoredOutcome({
      state: { kind: "unmatched", candidates: [] },
      files: 0,
      folders: [],
      savedAt: null,
      device: null,
    });
    expect(unmatched.ok).toBe(false);
  });
});

group("outcomeOf", () => {
  it("says a backup worked", () => {
    expect(outcomeOf({ kind: "in-sync", lastSyncedAt: null })).toEqual({
      text: "Backed up.",
      ok: true,
    });
  });

  it("names the title it searched under when nothing was found", () => {
    // The title tells the user whether the game was matched to the wrong entry.
    const outcome = outcomeOf({
      kind: "nothing-to-back-up",
      title: "Death Must Die",
      known: true,
    });

    expect(outcome.ok).toBe(false);
    expect(outcome.text).toContain("Death Must Die");
    expect(outcome.text).toContain("Set folders");
  });

  it("points at the database when the title is not in it", () => {
    const outcome = outcomeOf({
      kind: "nothing-to-back-up",
      title: "Some Obscure Game",
      known: false,
    });

    expect(outcome.text).toContain("no entry");
    expect(outcome.text).toContain("game database");
  });

  it("passes a failure message through rather than inventing one", () => {
    expect(outcomeOf({ kind: "failed", message: "the disk is full" })).toEqual({
      text: "the disk is full",
      ok: false,
    });
  });
});

group("describe", () => {
  it("does not blame the server when sync is switched off here", () => {
    // A local checkbox being off must not read as the server lacking save sync.
    const off = describe({ kind: "off" });
    const unsupported = describe({ kind: "unsupported" });

    expect(off.text).not.toEqual(unsupported.text);
    expect(off.text).toContain("Settings");
    expect(off.text).not.toContain("server");
    expect(unsupported.text).toContain("server");
  });

  it("distinguishes an unknown title from an empty one", () => {
    const known = describe({ kind: "nothing-to-back-up", title: "Celeste", known: true });
    const unknown = describe({ kind: "nothing-to-back-up", title: "Celeste", known: false });

    expect(known.text).not.toEqual(unknown.text);
    expect(unknown.text).toContain("database");
  });
});

group("attention", () => {
  const row = (state: SaveSyncState, installed = true) => ({ state, installed });
  const inSync = row({ kind: "in-sync", lastSyncedAt: null });
  const newer = row({ kind: "remote-newer", remoteAt: null, device: null });
  const failed = row({ kind: "failed", message: "HTTP 507" });
  const unknown = row({ kind: "unmatched", candidates: [] });

  it("puts what needs the user first and keeps the server's order otherwise", () => {
    const sorted = byAttention([inSync, newer, unknown, failed]);
    expect(sorted).toEqual([unknown, failed, newer, inSync]);
  });

  it("does not ask to restore a game that is not installed here", () => {
    const remote = row({ kind: "remote-newer", remoteAt: null, device: null }, false);
    expect(attentionSummary([remote])).toEqual([]);
  });

  it("asks nothing for a backup the server refuses, or a game that is not here", () => {
    const refused = { ...row({ kind: "local-newer", localAt: null }), localOnly: true };
    expect(attentionSummary([refused, row({ kind: "failed", message: "x" }, false)])).toEqual([]);
    expect(backsUp(refused)).toBe(true);
  });

  it("names each kind of problem once, with its count", () => {
    expect(attentionSummary([inSync, newer, failed, unknown, row({ kind: "failed", message: "x" })])).toEqual([
      { label: "Review", count: 1 },
      { label: "Failed", count: 2 },
      { label: "To restore", count: 1 },
    ]);
  });

  it("backs up only installed games with nothing to settle", () => {
    expect(backsUp(inSync)).toBe(true);
    expect(backsUp(failed)).toBe(true);
    expect(backsUp(newer)).toBe(false);
    expect(backsUp(unknown)).toBe(false);
    expect(backsUp(row({ kind: "local-newer", localAt: null }, false))).toBe(false);
  });
});

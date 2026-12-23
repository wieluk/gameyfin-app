import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { MemoryRouter } from "react-router-dom";
import { beforeEach, describe, expect, it, vi } from "vitest";

import { DownloadsView } from "./DownloadsView";
import { failed, testEntry, testGame } from "@/lib/testing";
import type { GameState, LibraryEntry } from "@/types";

vi.mock("@/lib/useTauriEvent", () => ({ useTauriEvent: () => undefined }));
vi.mock("@/lib/rescan", () => ({ useRescanOnOpen: () => undefined }));
vi.mock("@/components/DownloadProvider", () => ({ DownloadProvider: () => null }));
vi.mock("@/components/SpeedLimit", () => ({ SpeedLimit: () => null }));

let entries: LibraryEntry[] = [];
let queuePaused = false;
const set = (id: number, state: GameState | null) => {
  entries = entries.flatMap(e => e.game.id !== id ? [e] : state ? [{ ...e, state }] : []);
};
const changeQueue = vi.fn(async (_action: string, _id?: number, _limit?: number, _anchor?: number) => {});
const cancelDownload = vi.fn(async (id: number) => set(id, null));
const deleteDownload = vi.fn(async (id: number) => set(id, null));

vi.mock("@/lib/backend", () => ({
  backend: {
    listEntries: async () => entries,
    getSettings: async () => ({ queuePaused, parallelDownloads: 1 }),
    listUntrackedFolders: async () => [
      { path: "/d/zelda", name: "Zelda", folder: "downloads", bytes: 1, gameId: null },
      { path: "/d/doom", name: "Doom", folder: "downloads", bytes: 1, gameId: null },
    ],
    changeQueue: (...args: Parameters<typeof changeQueue>) => changeQueue(...args),
    cancelDownload: (id: number) => cancelDownload(id),
    deleteDownload: (id: number) => deleteDownload(id),
  },
}));

const paused: GameState = { kind: "paused", receivedBytes: 1, totalBytes: 2, resumable: true };
const game = (id: number, title: string, state: GameState) => testEntry(state, { game: testGame({ id, title }) });

async function show() {
  render(
    <QueryClientProvider client={new QueryClient()}>
      <MemoryRouter><DownloadsView /></MemoryRouter>
    </QueryClientProvider>,
  );
  await screen.findByLabelText("Search downloads");
}

const search = (value: string) =>
  fireEvent.change(screen.getByLabelText("Search downloads"), { target: { value } });

function openActions() {
  fireEvent.click(screen.getByRole("button", { name: "More download actions" }));
}

async function removeStopped() {
  openActions();
  fireEvent.click(await screen.findByRole("menuitem", { name: "Remove stopped" }));
  const dialog = screen.getByRole("alertdialog");
  const text = dialog.textContent;
  await act(async () => fireEvent.click(within(dialog).getByRole("button", { name: "Remove stopped" })));
  return text;
}

describe("DownloadsView", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    queuePaused = false;
    entries = [
      game(1, "Half-Life", paused),
      game(2, "Portal", failed({ stage: "download" })),
      game(3, "Braid", failed({ stage: "install" })),
      game(4, "Celeste", { kind: "queued", position: 1 }),
      game(5, "Hades", { kind: "queued", position: 2 }),
      game(6, "Hollow Knight", { kind: "downloading", receivedBytes: 1, totalBytes: 2, bytesPerSecond: 1, resumable: true }),
    ];
  });

  it("limits cleanup to the filtered group and resets after the last match leaves", async () => {
    await show();
    fireEvent.click(screen.getByRole("button", { name: /Paused 1/ }));
    expect(screen.queryByText("Portal")).toBeNull();
    expect(await removeStopped()).toContain("Remove 1 stopped download?");
    expect(cancelDownload).toHaveBeenCalledExactlyOnceWith(1);
    expect(deleteDownload).not.toHaveBeenCalled();
    await screen.findByText("Portal");
  });

  it("keeps the full queue available for a controller move", async () => {
    await show();
    fireEvent.click(screen.getByRole("button", { name: /Waiting 2/ }));
    expect(screen.queryByText("Portal")).toBeNull();
    fireEvent.change(screen.getByLabelText("Move Celeste"), { target: { value: "last" } });
    await waitFor(() => expect(changeQueue).toHaveBeenCalledWith("after", 4, undefined, 5));
  });

  it("uses the queue limit in transfer settings", async () => {
    await show();
    fireEvent.click(screen.getByRole("button", { name: "Transfer settings" }));
    fireEvent.change(screen.getByLabelText("Simultaneous downloads"), { target: { value: "4" } });
    await waitFor(() => expect(changeQueue).toHaveBeenCalledWith("limit", undefined, 4, undefined));
  });

  it("removes paused and failed downloads, but no finished, running or waiting ones", async () => {
    await show();
    expect(await removeStopped()).toContain("Remove 2 stopped downloads?");
    await waitFor(() => expect(deleteDownload).toHaveBeenCalledExactlyOnceWith(2));
    expect(cancelDownload).toHaveBeenCalledExactlyOnceWith(1);
    expect(changeQueue).not.toHaveBeenCalled();
    await waitFor(() => expect(screen.queryByText("Portal")).toBeNull());
    openActions();
    expect(screen.queryByRole("menuitem", { name: /Remove stopped|Removing/ })).toBeNull();
  });

  it("clears waiting games of a paused queue, with the files one of them had", async () => {
    queuePaused = true;
    changeQueue.mockImplementation(async (_action, id) => set(id!, id === 5 ? paused : null));
    await show();
    await screen.findByText("Queue paused");
    expect(await removeStopped()).toContain("2 of them leave the queue, which is paused.");
    await waitFor(() => expect(cancelDownload.mock.calls).toEqual([[1], [5]]));
    expect(changeQueue.mock.calls.map(([action, id]) => [action, id])).toEqual([["remove", 4], ["remove", 5]]);
  });

  it("leaves a download alone that was resumed while the dialog was open", async () => {
    await show();
    openActions();
    fireEvent.click(screen.getByRole("menuitem", { name: "Remove stopped" }));
    set(1, { kind: "queued", position: 3 });
    const dialog = screen.getByRole("alertdialog");
    await act(async () => fireEvent.click(within(dialog).getByRole("button", { name: "Remove stopped" })));
    await waitFor(() => expect(deleteDownload).toHaveBeenCalledWith(2));
    expect(cancelDownload).not.toHaveBeenCalled();
  });

  it("carries on past a failure and says which game it was", async () => {
    cancelDownload.mockRejectedValueOnce("The file is in use.");
    await show();
    await removeStopped();
    await screen.findByText("Could not remove Half-Life: The file is in use.");
    expect(deleteDownload).toHaveBeenCalledWith(2);
  });

  it("removes only the matches while searching", async () => {
    await show();
    search(" HALF ");
    expect(await removeStopped()).toContain('Only downloads matching "HALF" are included.');
    await waitFor(() => expect(cancelDownload).toHaveBeenCalledWith(1));
    expect(deleteDownload).not.toHaveBeenCalled();
  });

  it("removes only what a status filter shows, and says so", async () => {
    await show();
    fireEvent.click(screen.getByRole("button", { name: /^Paused/ }));
    expect(await removeStopped()).toContain("Only downloads shown under Paused are included.");
    await waitFor(() => expect(cancelDownload).toHaveBeenCalledWith(1));
    expect(deleteDownload).not.toHaveBeenCalled();
  });

  it("keeps a waiting game's place in the queue while searching, and can move it to the front", async () => {
    await show();
    search("hades");
    expect(screen.getByText("#2")).toBeTruthy();
    expect(screen.queryByText("Celeste")).toBeNull();
    expect(screen.queryByText("Half-Life")).toBeNull();
    expect(screen.queryByRole("button", { name: "Move Hades up" })).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Move Hades to the front" }));
    await waitFor(() => expect(changeQueue).toHaveBeenCalledWith("before", 5, undefined, 4));
  });

  it("searches unlinked folders too, and says when no download matches", async () => {
    await show();
    await screen.findByText("Zelda");
    search("zelda");
    expect(screen.getByText('No download matches "zelda"')).toBeTruthy();
    expect(screen.getByText("Zelda")).toBeTruthy();
    expect(screen.queryByText("Doom")).toBeNull();
  });
});

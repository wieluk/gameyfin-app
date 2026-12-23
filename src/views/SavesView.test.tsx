import { fireEvent, render, screen, within } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { SaveOverviewRow } from "@/bindings/SaveOverviewRow";
import { SavesView } from "./SavesView";

vi.mock("@/lib/useTauriEvent", () => ({ useTauriEvent: () => undefined }));

const save = (gameId: number, title: string, state: SaveOverviewRow["state"]): SaveOverviewRow => ({
  gameId, title, state, installed: true, versions: 0, newestAt: null, newestDevice: null,
  sizeBytes: 0, remotePlatform: null, identified: true, localOnly: false,
});
const backup = vi.fn();
vi.mock("@/lib/backend", () => ({
  backend: {
    getSettings: async () => ({ saveBackend: "webdav", saveSyncEnabled: true }),
    listEntries: async () => [],
    listSaveVersions: async () => [],
    backupSaves: (id: number) => backup(id),
    saveOverview: async (scope: string) => [
      save(1, "Hades", { kind: "never-synced" }),
      save(2, "Celeste", { kind: "remote-newer", device: "Deck", remoteAt: null }),
      save(3, "TUNIC", { kind: "local-newer", localAt: null }),
      ...(scope === "all" ? [{ ...save(4, "Portal", { kind: "never-synced" }), installed: false }] : []),
    ],
  },
}));

describe("SavesView", () => {
  beforeEach(async () => {
    localStorage.clear();
    backup.mockClear();
    render(<QueryClientProvider client={new QueryClient()}><SavesView /></QueryClientProvider>);
    await screen.findByText("Celeste");
  });

  it("explains the full backup scope before backing up from a filtered list", async () => {
    fireEvent.click(screen.getByRole("button", { name: /To restore 1/ }));
    expect(screen.queryByText("TUNIC")).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Back up all" }));
    const dialog = within(screen.getByRole("alertdialog"));
    expect(dialog.getByText("Back up 2 games?")).toBeTruthy();
    expect(dialog.getByText(/WebDAV/)).toBeTruthy();
    expect(backup).not.toHaveBeenCalled();
    fireEvent.click(dialog.getByRole("button", { name: "Back up all" }));
    await screen.findByText("Backed up 2 games.");
    expect(backup.mock.calls).toEqual([[1], [3]]);
  });

  it("opens details from the title and restores the full list on a scope change", async () => {
    fireEvent.click(screen.getByText("Celeste"));
    expect(screen.getByRole("button", { name: "Hide Celeste's saves" })).toBeTruthy();
    expect(screen.getByRole("button", { name: "Set folders" })).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: /To restore 1/ }));
    fireEvent.change(screen.getByLabelText("Show saves for"), { target: { value: "all" } });
    await screen.findByText("Portal");
    expect(screen.getByText("Hades")).toBeTruthy();
  });
});

import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { MemoryRouter } from "react-router-dom";
import { beforeEach, expect, it, vi } from "vitest";

import { backend } from "@/lib/backend";
import { installed, running, testEntry } from "@/lib/testing";
import type { LibraryEntry, SaveSyncState } from "@/types";
import { GameDetail } from "./GameDetail";

vi.mock("@/lib/useTauriEvent", () => ({ useTauriEvent: () => {} }));
vi.mock("./ShortcutOptions", () => ({ ShortcutOptions: () => null }));
vi.mock("./SaveVersionList", () => ({ SaveVersionList: () => <p>stored versions</p> }));

function show(entry: LibraryEntry) {
  render(
    <QueryClientProvider client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}>
      <MemoryRouter>
        <GameDetail entry={entry} onClose={() => {}} onPrimaryAction={() => {}} />
      </MemoryRouter>
    </QueryClientProvider>,
  );
}

beforeEach(() => {
  vi.restoreAllMocks();
  vi.spyOn(backend, "listExecutables").mockResolvedValue(["game.exe", "launcher.exe"]);
  vi.spyOn(backend, "listSaveVersions").mockResolvedValue([]);
  vi.spyOn(backend, "saveState").mockResolvedValue({ kind: "never-synced" });
});

it("changes what an installed game launches", async () => {
  const set = vi.spyOn(backend, "setExecutable").mockResolvedValue(undefined);
  const entry = testEntry(installed({ executable: "game.exe" }));
  show(entry);

  const picker = await screen.findByLabelText<HTMLSelectElement>("Launch executable");
  await screen.findByRole("option", { name: "launcher.exe" });
  expect(picker.value).toBe("game.exe");
  fireEvent.change(picker, { target: { value: "launcher.exe" } });
  await waitFor(() => expect(set).toHaveBeenCalledWith(entry.game.id, "launcher.exe"));
});

it("offers no executable for a game that is not installed or is running", () => {
  show(testEntry({ kind: "not-installed" }));
  show(testEntry(running()));
  expect(screen.queryByLabelText("Launch executable")).toBeNull();
  expect(backend.listExecutables).not.toHaveBeenCalled();
});

it("keeps the save versions folded, even when a newer save waits", async () => {
  vi.spyOn(backend, "saveState").mockResolvedValue({
    kind: "remote-newer",
    remoteAt: "2026-12-01T10:00:00Z",
    device: "Desk",
  } as SaveSyncState);
  show(testEntry(installed()));

  const toggle = await screen.findByRole("button", { name: /versions/i });
  expect(toggle.getAttribute("aria-expanded")).toBe("false");
  expect(screen.queryByText("stored versions")).toBeNull();
  fireEvent.click(toggle);
  expect(screen.getByText("stored versions")).toBeTruthy();
});

it("asks for the save versions only when the section shows", async () => {
  show(testEntry({ kind: "not-installed" }));
  await waitFor(() => expect(backend.saveState).toHaveBeenCalled());
  await Promise.resolve();
  expect(backend.listSaveVersions).not.toHaveBeenCalled();
});

it("shows scaled photos, and the full size once opened", () => {
  show({ ...testEntry({ kind: "not-installed" }), screenshotUrls: ["/shot.jpg"] });
  const photo = screen.getByAltText(/photo$/);
  expect(photo.getAttribute("srcset")).toContain("/shot.jpg?w=480 480w");
  expect(photo.getAttribute("loading")).toBe("lazy");
  fireEvent.click(photo);
  const full = screen.getByRole("dialog", { name: "Photo" }).querySelector("img")!;
  expect(full.getAttribute("src")).toBe("/shot.jpg");
  expect(full.hasAttribute("srcset")).toBe(false);
});

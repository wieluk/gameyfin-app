import { fireEvent, render, screen, within } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { MemoryRouter } from "react-router-dom";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { LibraryEntry } from "@/types";

import { InstalledView } from "./InstalledView";
import { installed, running, testEntry, testGame } from "@/lib/testing";

vi.mock("@/lib/useTauriEvent", () => ({ useTauriEvent: () => undefined }));
vi.mock("@/lib/rescan", () => ({ useRescanOnOpen: () => undefined }));

const launch = vi.fn(async (_id: number) => {});
vi.mock("@/lib/backend", () => ({
  backend: {
    listEntries: async () => [...["Celeste", "Hades"].map((title, i) =>
      testEntry(installed({ executable: "/games/run", path: "/games/" + (i + 1) }), { game: testGame({ id: i + 1, title }) })), ...extra],
    listLibraryRoots: async () => [{ path: "/games" }],
    diskUsage: async () => [
      { category: "Games", gameId: 2, path: "/games/2", bytes: 2048 },
      { category: "Games", gameId: 3, path: "/games/3", bytes: 4096 },
    ],
    listExecutables: async () => ["game.exe"],
    listUntrackedFolders: async () => [],
    launch: (id: number) => launch(id),
  },
}));

let extra: LibraryEntry[] = [];
const row = (title: string) => screen.getByText(title).closest("article")!;
const search = (value: string) =>
  fireEvent.change(screen.getByLabelText("Search installed games"), { target: { value } });

describe("InstalledView", () => {
  beforeEach(async () => {
    render(
      <QueryClientProvider client={new QueryClient()}>
        <MemoryRouter><InstalledView /></MemoryRouter>
      </QueryClientProvider>,
    );
    await screen.findByText("Hades");
  });

  it("sorts by measured game size and keeps the selected game open", async () => {
    fireEvent.click(screen.getByText("Hades"));
    fireEvent.change(screen.getByLabelText("Sort installed games"), { target: { value: "size" } });
    await screen.findByText(/2.0 KB/);
    expect(screen.getAllByRole("article")[0]).toBe(row("Hades"));
    expect(screen.getByLabelText("Launch executable")).toBeTruthy();
    expect(screen.getByRole("button", { name: "Advanced launch settings" }).getAttribute("aria-expanded")).toBe("false");
  });

  it("shows only the titles that match", () => {
    search(" hAd");
    expect(row("Hades").hidden).toBe(false);
    expect(row("Celeste").hidden).toBe(true);
    search("zelda");
    expect(row("Hades").hidden).toBe(true);
    expect(screen.getByText('No installed game matches "zelda"')).toBeTruthy();
  });

  it("keeps a row's error through a search", async () => {
    launch.mockRejectedValueOnce("It did not start.");
    fireEvent.click(screen.getAllByRole("button", { name: "Play" })[0]);
    await screen.findByText("It did not start.");
    search("hades");
    search("");
    expect(screen.getByText("It did not start.")).toBeTruthy();
  });
});

describe("InstalledView states", () => {
  const show = async (entry: LibraryEntry) => {
    extra = [entry];
    render(
      <QueryClientProvider client={new QueryClient()}>
        <MemoryRouter><InstalledView /></MemoryRouter>
      </QueryClientProvider>,
    );
    await screen.findByText("Portal");
  };
  const game = testGame({ id: 3, title: "Portal" });

  it("measures a running game, which does not say where it is installed", async () => {
    await show(testEntry(running(), { game }));
    fireEvent.change(screen.getByLabelText("Sort installed games"), { target: { value: "size" } });
    await screen.findByText(/4.0 KB/);
    expect(screen.getAllByRole("article")[0]).toBe(row("Portal"));
  });

  it("shows the size of a game that still needs setup when sorting by it", async () => {
    await show(testEntry(installed({ path: "/games/3" }), { game }));
    fireEvent.change(screen.getByLabelText("Sort installed games"), { target: { value: "size" } });
    await screen.findByText("Choose a launch file • 4.0 KB");
  });

  it("does not ask to set up a game that is still being installed", async () => {
    await show(testEntry(installed({ busy: { kind: "installing" } }), { game }));
    expect(screen.queryByRole("button", { name: /Needs setup/ })).toBeNull();
    expect(row("Portal").textContent).toContain("Installing");
    expect(within(row("Portal")).queryByRole("button", { name: "Set up" })).toBeNull();
    expect(row("Portal").textContent).not.toContain("Never played");
  });
});

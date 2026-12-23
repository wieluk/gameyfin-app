import { fireEvent, render, screen } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { MemoryRouter } from "react-router-dom";
import { beforeEach, describe, expect, it, vi } from "vitest";

import { InstalledView } from "./InstalledView";
import { installed, testEntry, testGame } from "@/lib/testing";

vi.mock("@/lib/useTauriEvent", () => ({ useTauriEvent: () => undefined }));
vi.mock("@/lib/rescan", () => ({ useRescanOnOpen: () => undefined }));

const launch = vi.fn(async (_id: number) => {});
vi.mock("@/lib/backend", () => ({
  backend: {
    listEntries: async () => ["Celeste", "Hades"].map((title, i) =>
      testEntry(installed({ executable: "/games/run" }), { game: testGame({ id: i + 1, title }) })),
    listUntrackedFolders: async () => [],
    launch: (id: number) => launch(id),
  },
}));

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

import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { MemoryRouter } from "react-router-dom";
import { beforeEach, describe, expect, it, vi } from "vitest";

import type { UpdateStatus } from "@/bindings/UpdateStatus";
import { useUpdateState } from "@/state/update";
import { AboutSection } from "@/views/settings/AboutSection";
import { UpdateBanner } from "./UpdateBanner";

vi.mock("@/lib/useTauriEvent", () => ({ useTauriEvent: () => undefined }));

const mock = vi.hoisted(() => ({
  status: {} as unknown,
  install: vi.fn(),
  restart: vi.fn(),
  openUrl: vi.fn(),
}));
vi.mock("@/lib/backend", () => ({
  isMockBackend: false,
  backend: {
    getSettings: async () => ({ checkForUpdates: true }),
    appVersion: async () => "1.0.0",
    updateStatus: async () => mock.status,
    installUpdate: mock.install,
    restartApp: mock.restart,
    openUrl: mock.openUrl,
  },
}));

const status: UpdateStatus = {
  currentVersion: "1.0.0",
  latestVersion: "1.2.0",
  available: true,
  channel: "flatpak",
  canInstall: true,
  releaseUrl: "https://example.org/1.2.0",
  releases: [
    { version: "1.2.0", notes: "### Fixed\n\n- Second fix", publishedAt: "2026-12-23T10:00:00Z" },
    { version: "1.1.0", notes: "- First fix", publishedAt: null },
  ],
  restartNeeded: false,
  error: null,
};

const open = () =>
  render(
    <QueryClientProvider client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}>
      <MemoryRouter>
        <UpdateBanner />
        <main>
          <AboutSection />
        </main>
      </MemoryRouter>
    </QueryClientProvider>,
  );

const settings = () => within(screen.getByRole("main"));
const review = async () => {
  fireEvent.click((await screen.findAllByRole("button", { name: "Review update" }))[0]);
  return within(screen.getByRole("dialog"));
};

describe("updating", () => {
  beforeEach(() => {
    mock.status = status;
    mock.install.mockReset();
    mock.restart.mockReset().mockResolvedValue(undefined);
    mock.openUrl.mockReset();
    useUpdateState.setState(useUpdateState.getInitialState(), true);
  });

  it("shows what every version since the running one changed before installing", async () => {
    open();
    const dialog = await review();
    expect(dialog.getAllByRole("heading", { level: 3 }).map((h) => h.textContent)).toEqual([
      expect.stringContaining("1.2.0"),
      "1.1.0",
    ]);
    expect(dialog.getAllByRole("listitem").map((li) => li.textContent)).toEqual(["Second fix", "First fix"]);
    expect(mock.install).not.toHaveBeenCalled();
  });

  it("runs one install, followed wherever it is looked at, then offers the restart", async () => {
    let finish = (_: unknown) => {};
    mock.install.mockReturnValue(new Promise((resolve) => (finish = resolve)));
    open();
    const dialog = await review();
    fireEvent.click(dialog.getByRole("button", { name: "Update to 1.2.0" }));
    act(() => useUpdateState.getState().setProgress({ phase: "Updating…", receivedBytes: 0, totalBytes: 0, percent: 45 }));
    // One in the banner, one in the dialog, both of the same install.
    expect(screen.getAllByText("Updating… 45%")).toHaveLength(2);
    expect(settings().getByRole("button", { name: "Updating…" })).toBeTruthy();
    void useUpdateState.getState().install();
    expect(mock.install).toHaveBeenCalledOnce();

    await act(async () => finish({ message: "Updated.", restartNeeded: true }));
    fireEvent.click(settings().getByRole("button", { name: "Restart now" }));
    await waitFor(() => expect(mock.restart).toHaveBeenCalledOnce());
  });

  it("keeps the reason of a failed install and lets it be tried again", async () => {
    mock.install.mockRejectedValue("No newer build yet");
    open();
    const dialog = await review();
    fireEvent.click(dialog.getByRole("button", { name: "Update to 1.2.0" }));
    expect((await dialog.findByRole("alert")).textContent).toBe("No newer build yet");
    expect(dialog.getByRole("button", { name: "Try again" })).toBeTruthy();
  });

  it("offers only the restart when the system installed the update already", async () => {
    mock.status = { ...status, restartNeeded: true };
    open();
    expect(await screen.findAllByRole("button", { name: "Restart now" })).toHaveLength(2);
    expect(screen.queryByRole("button", { name: "Review update" })).toBeNull();
  });

  it("leads a system package to its download", async () => {
    mock.status = { ...status, channel: "system-package", canInstall: false };
    open();
    const dialog = await review();
    fireEvent.click(dialog.getByRole("button", { name: "Open the download page" }));
    expect(mock.openUrl).toHaveBeenCalledWith("https://example.org/1.2.0");
  });

  it("stays away for a version waved away, while Settings still offers it", async () => {
    open();
    fireEvent.click(await screen.findByRole("button", { name: "Not now" }));
    expect(screen.queryByText(/is available/)).toBeNull();
    expect(settings().getByRole("button", { name: "Review update" })).toBeTruthy();
  });
});

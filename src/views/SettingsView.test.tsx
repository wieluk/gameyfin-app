import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { MemoryRouter } from "react-router-dom";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { SettingsView } from "./SettingsView";

vi.mock("@/lib/useTauriEvent", () => ({ useTauriEvent: () => undefined }));

const mock = vi.hoisted(() => ({
  settings: {} as Record<string, unknown>,
  update: vi.fn(),
  roots: [] as unknown[],
  proton: {} as Record<string, unknown>,
}));
vi.mock("@/lib/backend", () => ({
  isMockBackend: false,
  backend: {
    getSettings: async () => mock.settings,
    updateSettings: mock.update,
    appVersion: async () => "1.2.3",
    updateStatus: async () => { throw new Error("must not ask GitHub"); },
    listEntries: async () => [],
    listLibraryRoots: async () => mock.roots,
    diskUsage: async () => [],
    protonStatus: async () => mock.proton,
    umuStatus: async () => ({ entries: 0, ageSeconds: null, enabled: true, resolved: null }),
    memoryInfo: async () => ({ automaticMib: null }),
    saveToolStatus: async () => ({ manifest: null, installed: null, bundled: null, latest: null, available: [] }),
  },
}));

const open = (tab: string) =>
  render(
    <QueryClientProvider client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}>
      <MemoryRouter initialEntries={[`/settings?tab=${tab}`]}>
        <SettingsView onSignedOut={() => {}} />
      </MemoryRouter>
    </QueryClientProvider>,
  );

describe("SettingsView", () => {
  beforeEach(() => {
    localStorage.clear();
    mock.settings = { saveBackend: "server" };
    mock.update.mockReset().mockResolvedValue(undefined);
  });

  it("keeps a refused save in sight until a save works or the tab changes", async () => {
    open("library");
    mock.update.mockRejectedValueOnce("No space left on device");
    fireEvent.click(await screen.findByRole("switch", { name: "Extract automatically" }));
    const alert = await screen.findByRole("alert");
    expect(alert.textContent).toContain("No space left on device");
    // Outside the pane that scrolls, or it can be out of view.
    expect(screen.getByRole("tabpanel").contains(alert)).toBe(false);

    fireEvent.click(screen.getByRole("switch", { name: "Extract automatically" }));
    await waitFor(() => expect(screen.queryByRole("alert")).toBeNull());
  });

  it("moves between tabs with the arrow keys and wraps around", () => {
    open("account");
    const tab = (name: string) => screen.getByRole("tab", { name });
    fireEvent.keyDown(tab("Account"), { key: "ArrowRight" });
    expect(tab("Library").getAttribute("aria-selected")).toBe("true");
    expect(document.activeElement).toBe(tab("Library"));
    fireEvent.keyDown(tab("Library"), { key: "Home" });
    fireEvent.keyDown(tab("Account"), { key: "ArrowLeft" });
    expect(tab("About").getAttribute("aria-selected")).toBe("true");
  });

  it("shows the running version with startup checks off", async () => {
    mock.settings = { checkForUpdates: false };
    open("about");
    expect(await screen.findByText("1.2.3")).toBeTruthy();
    expect(screen.getByText("Not checked")).toBeTruthy();
  });

  it("does not offer a missing games folder as the default", async () => {
    const root = { isDefault: false, exists: true, freeBytes: 1, totalBytes: 2 };
    mock.roots = [
      { ...root, path: "/games", isDefault: true },
      { ...root, path: "/ssd" },
      { ...root, path: "/gone", exists: false },
    ];
    open("storage");
    await screen.findByText("/gone");
    expect(screen.getAllByRole("button", { name: "Make default" })).toHaveLength(1);
  });

  it("says where each Proton build stands", async () => {
    const release = (tag: string) => ({ tag, sizeBytes: 1024 });
    mock.proton = {
      installed: [
        { name: "UMU-Proton-9", family: "umu-proton", path: "/x" },
        { name: "GE-Proton10-1", family: "ge-proton", path: "/x" },
      ],
      latestUmu: null, latestGe: release("GE-Proton10-2"), latestCachyos: release("cachyos-1"),
      launcherProblem: null, supports32bit: true, supports32bitGraphics: true, missingI386Extension: false,
    };
    open("compatibility");
    expect(await screen.findByText("UMU-Proton-9, could not check for a newer build")).toBeTruthy();
    expect(screen.getByText("GE-Proton10-1, update available")).toBeTruthy();
    expect(screen.getByText("Not installed")).toBeTruthy();
  });

  it("folds copying saves away, and says why it cannot start", async () => {
    open("saves");
    expect(screen.queryByLabelText("Copy from")).toBeNull();
    fireEvent.click(await screen.findByRole("button", { name: "Copy saves here…" }));
    expect(screen.getByText("Choose the folder to copy from first.")).toBeTruthy();
    fireEvent.change(screen.getByLabelText("Copy from"), { target: { value: "webdav" } });
    expect(screen.getByText(/Enter the address of the WebDAV share/)).toBeTruthy();
  });
});

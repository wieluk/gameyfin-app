import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import type { ReactNode } from "react";
import { MemoryRouter } from "react-router-dom";
import { beforeEach, expect, it, vi } from "vitest";

import { backend } from "@/lib/backend";
import { testEntry } from "@/lib/testing";
import type { InstallPlan } from "@/bindings/InstallPlan";
import { GameDetail, mayLackMacVersion } from "./GameDetail";
import { InstallDialog } from "./InstallDialog";

vi.mock("@/lib/platform", async (original) => ({
  ...(await original<typeof import("@/lib/platform")>()),
  isMac: true,
  isWindows: false,
  usesProton: false,
}));
vi.mock("@/lib/useTauriEvent", () => ({ useTauriEvent: () => {} }));
vi.mock("./ShortcutOptions", () => ({ ShortcutOptions: () => null }));

const ONLY_WINDOWS = "This download only holds a Windows version.";
const plan: InstallPlan = {
  payload: "unpacked files",
  options: [],
  defaultInstallDir: "/games/Hades",
  windowsInstallPath: null,
  needsInstallPath: false,
  setups: [],
  browseDir: null,
  unsupported: ONLY_WINDOWS,
};

function show(ui: ReactNode) {
  render(
    <QueryClientProvider client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}>
      <MemoryRouter>{ui}</MemoryRouter>
    </QueryClientProvider>,
  );
}

beforeEach(() => {
  vi.restoreAllMocks();
});

it("says why a Windows game cannot be installed, and lets an app be picked", async () => {
  const pick = vi.spyOn(backend, "pickFile").mockResolvedValue("/Applications/Hades.app");
  const locate = vi.spyOn(backend, "locateInstall").mockResolvedValue(undefined as never);
  const entry = testEntry({ kind: "downloaded", path: "/dl/hades", extractable: false } as never);
  show(<InstallDialog entry={entry} plan={plan} onClose={() => {}} />);

  expect(screen.getByText(ONLY_WINDOWS)).toBeTruthy();
  expect(screen.queryByText(/This app cannot install/)).toBeNull();
  expect(screen.queryByText("Choose a setup program")).toBeNull();

  fireEvent.click(screen.getByText("Installed it yourself"));
  await waitFor(() => expect(locate).toHaveBeenCalledWith(entry.game.id, "/Applications/Hades.app"));
  expect(pick).toHaveBeenCalledWith("/Applications");
});

it("warns before downloading a game that is not listed for Mac", () => {
  const entry = testEntry({ kind: "not-installed" });
  show(
    <GameDetail
      entry={{ ...entry, game: { ...entry.game, platforms: ["PC (Microsoft Windows)"] } }}
      onClose={() => {}}
      onPrimaryAction={() => {}}
    />,
  );
  expect(screen.getByText(/not listed for Mac/)).toBeTruthy();
});

it("takes an empty platform list as unknown", () => {
  expect(mayLackMacVersion([])).toBe(false);
  expect(mayLackMacVersion(["Linux", "Mac"])).toBe(false);
  expect(mayLackMacVersion(["Linux"])).toBe(true);
});

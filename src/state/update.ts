import { create } from "zustand";

import type { UpdateOutcome } from "@/bindings/UpdateOutcome";
import type { UpdateProgress } from "@/bindings/UpdateProgress";
import { backend } from "@/lib/backend";
import { messageOf } from "@/lib/errors";

/** One update for the whole app, so the banner, the dialog and Settings cannot disagree. */
interface UpdateState {
  busy: "installing" | "restarting" | null;
  progress: UpdateProgress | null;
  outcome: UpdateOutcome | null;
  error: string | null;
  /** The dialog with the release notes is open. */
  reviewing: boolean;
  /** What the banner was waved away for, so something newer still shows. */
  dismissed: string | null;
  review: (open: boolean) => void;
  dismiss: (what: string | null) => void;
  setProgress: (progress: UpdateProgress) => void;
  install: () => Promise<void>;
  restart: () => Promise<void>;
}

export const useUpdateState = create<UpdateState>((set, get) => {
  async function run(busy: NonNullable<UpdateState["busy"]>, work: () => Promise<void>) {
    if (get().busy) return;
    set({ busy, progress: null, error: null });
    try {
      await work();
    } catch (e) {
      set({ error: messageOf(e) });
    } finally {
      set({ busy: null, progress: null });
    }
  }

  return {
    busy: null,
    progress: null,
    outcome: null,
    error: null,
    reviewing: false,
    dismissed: null,
    review: (reviewing) => set({ reviewing }),
    dismiss: (dismissed) => set({ dismissed, error: null, reviewing: false }),
    // A step arriving after the end would leave the next install starting from it.
    setProgress: (progress) => set((state) => (state.busy === "installing" ? { progress } : {})),
    install: () => run("installing", async () => set({ outcome: await backend.installUpdate() })),
    restart: () => run("restarting", () => backend.restartApp()),
  };
});

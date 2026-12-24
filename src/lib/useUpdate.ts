import { useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";

import { backend, type UpdateStatus } from "@/lib/backend";
import { useAppSettings } from "@/lib/queries";
import { isWindows } from "@/lib/platform";
import { useUpdateState } from "@/state/update";
import { useTauriEvent } from "@/lib/useTauriEvent";

const UPDATE_KEY = ["update"];

/** Read once and reused everywhere. Asks GitHub only when checks are on. */
export function useUpdate() {
  const queryClient = useQueryClient();
  const checks = useAppSettings().data?.checkForUpdates === true;
  const installed = useUpdateState((state) => state.outcome?.restartNeeded === true);
  const query = useQuery({
    queryKey: UPDATE_KEY,
    queryFn: () => backend.updateStatus(),
    // Releases are not frequent enough to be worth asking about more often.
    staleTime: 60 * 60 * 1000,
    enabled: checks,
  });
  // The backend keeps checking while the window is hidden or left open.
  useTauriEvent<UpdateStatus>("update-status", (status) =>
    queryClient.setQueryData(UPDATE_KEY, status),
  );
  const [checking, setChecking] = useState(false);
  /** "Check now": skips the backend's cached answer, and works with checks off. */
  async function checkNow() {
    setChecking(true);
    try {
      queryClient.setQueryData(UPDATE_KEY, await backend.updateStatus(true));
    } finally {
      setChecking(false);
    }
  }
  return {
    status: query.data,
    /** A newer version is on disk, put there by Gameyfin or by the system. */
    restartNeeded: installed || query.data?.restartNeeded === true,
    checking: checking || query.isFetching,
    checkNow,
    /** Reads the status again. The backend reuses its last answer from GitHub. */
    refresh: query.refetch,
  };
}

/** What pressing Update leads to, so closing or restarting does not come as a surprise. */
export function installNote(status: UpdateStatus): string {
  switch (status.channel) {
    case "self-install":
      return isWindows
        ? "Gameyfin closes to install the update, then opens again."
        : "Restart Gameyfin afterwards to run the new version.";
    case "flatpak":
      return "Flatpak installs the update. Restart Gameyfin afterwards to run it.";
    default:
      return updateChannelNote(status);
  }
}

/** A sentence explaining what this package format can and cannot do about updating. */
export function updateChannelNote(status: UpdateStatus): string {
  switch (status.channel) {
    case "self-install":
      return "Gameyfin can download and apply updates itself.";
    case "flatpak":
      return "Updates come from the Gameyfin Flatpak repository, so your system installs them alongside everything else. Updating from here runs the same thing.";
    case "system-package":
      return "This copy was installed as a system package, so Gameyfin cannot replace it. Download the new package and install it over this one.";
    default:
      return "This is a build from source, so there is nothing to update it to.";
  }
}

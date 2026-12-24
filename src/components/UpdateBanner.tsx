import type { UpdateProgress } from "@/bindings/UpdateProgress";
import { Icon } from "@/components/Icon";
import { Button } from "@/components/ui";
import { UpdateDialog } from "@/components/UpdateDialog";
import { UpdateProgressBar } from "@/components/UpdateProgressBar";
import { useTauriEvent } from "@/lib/useTauriEvent";
import { useUpdate } from "@/lib/useUpdate";
import { useUpdateState } from "@/state/update";

/** A strip saying a new version exists, and the dialog it opens. Always mounted, so it follows the install. */
export function UpdateBanner() {
  const reviewing = useUpdateState((state) => state.reviewing);
  useTauriEvent<UpdateProgress>("update-progress", useUpdateState((state) => state.setProgress));

  return (
    <>
      <Strip />
      {reviewing && <UpdateDialog />}
    </>
  );
}

function Strip() {
  const { status, restartNeeded } = useUpdate();
  const { busy, error, dismissed, review, dismiss, restart } = useUpdateState();

  const about = restartNeeded ? "restart" : status?.available ? status.latestVersion : null;
  if (!busy && !error && (about === null || about === dismissed)) return null;

  return (
    <div className="flex shrink-0 flex-wrap items-center justify-center gap-x-3 gap-y-1 bg-primary/15 px-4 py-1.5 text-[0.6875rem] text-primary">
      <span className="flex items-center gap-2">
        <Icon name="download" className="h-3.5 w-3.5 shrink-0" />
        {restartNeeded
          ? "Gameyfin was updated. Restart it to run the new version."
          : status?.available
            ? `Gameyfin ${status.latestVersion} is available. You have ${status.currentVersion}.`
            : "Gameyfin update"}
      </span>

      {busy === "installing" && <UpdateProgressBar />}
      {error && <span className="text-danger">{error}</span>}

      {restartNeeded ? (
        <Button size="sm" variant="primary" disabled={busy !== null} onClick={() => void restart()}>
          {busy === "restarting" ? "Restarting…" : "Restart now"}
        </Button>
      ) : (
        <Button size="sm" variant={busy ? "secondary" : "primary"} onClick={() => review(true)}>
          {busy ? "Details" : "Review update"}
        </Button>
      )}

      {!busy && (
        <Button size="sm" variant="ghost" onClick={() => dismiss(about)}>
          Not now
        </Button>
      )}
    </div>
  );
}

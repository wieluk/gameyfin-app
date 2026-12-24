import { useEffect } from "react";

import type { ReleaseNotes } from "@/bindings/ReleaseNotes";
import { Alert } from "@/components/Alert";
import { Modal, ModalFooter } from "@/components/Modal";
import { Summary } from "@/components/Summary";
import { Button, IconButton } from "@/components/ui";
import { UpdateProgressBar } from "@/components/UpdateProgressBar";
import { backend } from "@/lib/backend";
import { installNote, useUpdate } from "@/lib/useUpdate";
import { useUpdateState } from "@/state/update";

const RELEASES_PAGE = "https://github.com/wieluk/gameyfin-app/releases";

/** What an update changes, then the update itself. Closing it leaves a running install alone. */
export function UpdateDialog() {
  const { status, restartNeeded, refresh } = useUpdate();
  const { busy, outcome, error, review, dismiss, install, restart } = useUpdateState();
  const close = () => review(false);

  // The system may have installed the update since the last look.
  useEffect(() => void refresh(), [refresh]);

  async function update() {
    await install();
    await refresh();
  }

  if (!status) return null;
  const { releases } = status;
  const title = restartNeeded
    ? "Gameyfin was updated"
    : status.available
      ? `Gameyfin ${status.latestVersion} is available`
      : "Gameyfin is up to date";

  return (
    <Modal label={title} size="lg" fitted onDismiss={close}>
      <header className="flex items-start justify-between gap-4 border-b border-default-200/60 px-5 py-4">
        <div className="min-w-0">
          <h2 className="text-sm font-semibold">{title}</h2>
          <p className="mt-1 text-xs text-foreground/60">You are running {status.currentVersion}.</p>
        </div>
        <IconButton icon="close" label="Close" size="sm" onClick={close} />
      </header>

      {releases.length > 0 && (
        <div
          role="region"
          aria-label="What is new"
          tabIndex={0}
          className="min-h-0 flex-1 space-y-5 overflow-y-auto px-5 py-4"
        >
          {releases.map((release) => (
            <Release key={release.version} release={release} />
          ))}
        </div>
      )}

      <div className="space-y-2 border-t border-default-200/60 px-5 py-3 text-xs text-foreground/60">
        {busy === "installing" ? (
          <UpdateProgressBar wide />
        ) : restartNeeded ? (
          <p>Restart Gameyfin to run the new version.</p>
        ) : outcome ? (
          <p>{outcome.message}</p>
        ) : (
          status.available && <p>{installNote(status)}</p>
        )}
        {error && <Alert>{error}</Alert>}
      </div>

      <ModalFooter>
        <Button variant="ghost" className="mr-auto" onClick={() => void backend.openUrl(RELEASES_PAGE)}>
          All releases
        </Button>
        {busy === "installing" ? (
          <Button onClick={close}>Hide</Button>
        ) : (
          <Button onClick={() => dismiss(restartNeeded ? "restart" : status.latestVersion)}>
            Not now
          </Button>
        )}
        {restartNeeded ? (
          <Button data-nav-entry variant="primary" disabled={busy !== null} onClick={() => void restart()}>
            {busy === "restarting" ? "Restarting…" : "Restart now"}
          </Button>
        ) : status.canInstall ? (
          <Button
            data-nav-entry
            variant="primary"
            disabled={busy !== null || !status.available}
            onClick={() => void update()}
          >
            {busy ? "Updating…" : error ? "Try again" : `Update to ${status.latestVersion}`}
          </Button>
        ) : (
          <Button data-nav-entry variant="primary" onClick={() => void backend.openUrl(status.releaseUrl)}>
            Open the download page
          </Button>
        )}
      </ModalFooter>
    </Modal>
  );
}

function Release({ release }: { release: ReleaseNotes }) {
  const date = release.publishedAt && new Date(release.publishedAt).toLocaleDateString();
  return (
    <section>
      <h3 className="mb-2 flex items-baseline gap-2 text-sm font-semibold">
        {release.version}
        {date && <span className="text-[0.6875rem] font-normal text-foreground/45">{date}</span>}
      </h3>
      <Summary
        text={release.notes || "No notes for this version."}
        className="text-xs leading-relaxed text-foreground/70"
      />
    </section>
  );
}

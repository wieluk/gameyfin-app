import { useQuery } from "@tanstack/react-query";

import { Facts, Row, Section, useSettingSaver } from "./controls";
import { Alert } from "@/components/Alert";
import { Button, SwitchField } from "@/components/ui";
import {
  UpdateProgressBar,
  updateChannelNote,
  useInstallUpdate,
  useUpdate,
} from "@/components/UpdateBanner";
import { backend } from "@/lib/backend";
import { useAppSettings } from "@/lib/queries";
import { HINT } from "@/lib/ui";

export function AboutSection() {
  const update = useUpdate();
  const { busy, outcome, error, progress, install, restart } = useInstallUpdate();
  const settings = useAppSettings();
  const save = useSettingSaver();
  // Asked of the app itself: with startup checks off no update status says it.
  const version = useQuery({ queryKey: ["app-version"], queryFn: backend.appVersion, staleTime: Infinity });
  const status = update.data;

  return (
    <Section title="Version and updates" help="updates">
      <Facts>
        <Row label="Version" value={version.data ?? "…"} />
        <Row
          label="Latest release"
          value={
            update.checking
              ? "Checking…"
              : status?.error
                ? "Could not check"
                : (status?.latestVersion ?? "Not checked")
          }
          tone={status?.available ? "new" : undefined}
        />
      </Facts>

      <div className="flex flex-wrap gap-2">
        <Button disabled={update.checking} onClick={() => void update.checkNow()}>
          {update.checking ? "Checking…" : "Check now"}
        </Button>
        {outcome?.restartNeeded ? (
          <Button variant="primary" disabled={busy} onClick={() => void restart()}>
            {busy ? "Restarting…" : outcome.message}
          </Button>
        ) : (
          status?.available &&
          status.canInstall && (
            <Button variant="primary" disabled={busy} onClick={() => void install()}>
              {busy ? "Updating…" : `Update to ${status.latestVersion}`}
            </Button>
          )
        )}
        {status && (
          <Button onClick={() => void backend.openUrl(status.releaseUrl)}>Release notes</Button>
        )}
      </div>

      {busy && !outcome?.restartNeeded && (
        <div className="pt-1 text-[0.6875rem]">
          <UpdateProgressBar progress={progress} />
        </div>
      )}

      {outcome && !outcome.restartNeeded && (
        <p className="text-[0.6875rem] text-foreground/65">{outcome.message}</p>
      )}
      {error && <Alert inline>{error}</Alert>}

      <SwitchField
        label="Check for updates at startup"
        hint="One request to GitHub when the app opens. Nothing is downloaded until you ask."
        checked={settings.data?.checkForUpdates ?? true}
        onChange={(next) => save({ checkForUpdates: next })}
      />

      {status && <p className={HINT}>{updateChannelNote(status)}</p>}
    </Section>
  );
}

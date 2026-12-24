import { useQuery } from "@tanstack/react-query";

import { Facts, Row, Section, useSettingSaver } from "./controls";
import { Button, SwitchField } from "@/components/ui";
import { backend } from "@/lib/backend";
import { useAppSettings } from "@/lib/queries";
import { HINT } from "@/lib/ui";
import { updateChannelNote, useUpdate } from "@/lib/useUpdate";
import { useUpdateState } from "@/state/update";

export function AboutSection() {
  const update = useUpdate();
  const { busy, review, restart } = useUpdateState();
  const settings = useAppSettings();
  const save = useSettingSaver();
  // Asked of the app itself: with startup checks off no update status says it.
  const version = useQuery({ queryKey: ["app-version"], queryFn: backend.appVersion, staleTime: Infinity });
  const { status, restartNeeded } = update;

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
        {/* The banner and the dialog show how it goes, so this only leads there. */}
        {restartNeeded ? (
          <Button variant="primary" disabled={busy !== null} onClick={() => void restart()}>
            {busy === "restarting" ? "Restarting…" : "Restart now"}
          </Button>
        ) : (
          status?.available && (
            <Button variant="primary" onClick={() => review(true)}>
              {busy ? "Updating…" : "Review update"}
            </Button>
          )
        )}
        {status && (
          <Button onClick={() => void backend.openUrl(status.releaseUrl)}>Release notes</Button>
        )}
      </div>

      <SwitchField
        label="Check for updates"
        hint="Asks GitHub at startup and twice a day. Nothing is downloaded until you ask."
        checked={settings.data?.checkForUpdates ?? true}
        onChange={(next) => save({ checkForUpdates: next })}
      />

      {status && <p className={HINT}>{updateChannelNote(status)}</p>}
    </Section>
  );
}

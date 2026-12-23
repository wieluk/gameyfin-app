import { useState } from "react";

import { Alert } from "@/components/Alert";
import { Button, Radio } from "@/components/ui";
import { backend } from "@/lib/backend";
import { formatBytes, formatRelative, plural } from "@/lib/format";
import { keys, useInvalidate } from "@/lib/queries";
import { offeredFrom } from "@/lib/saveState";
import { useAction } from "@/lib/useAction";
import { usePromptQueue } from "@/lib/usePromptQueue";
import type { SavePullOffer } from "@/bindings/SavePullOffer";
import { Modal, ModalFooter, ModalHeader } from "./Modal";

/** Asks which stored save to play with on a game's first start here, then starts the game. */
export function SavePullPrompt() {
  const invalidate = useInvalidate();
  const action = useAction();
  const { prompt: offer, next: nextOffer } = usePromptQueue<SavePullOffer>("save-pull-offer");
  // Null until the user picks, so the newest version that restores here is the default.
  const [picked, setPicked] = useState<string | null>(null);

  if (!offer) return null;

  const chosen =
    picked ?? offer.versions.find((offered) => offered.restorable)?.version.id ?? null;

  function next() {
    setPicked(null);
    nextOffer();
  }

  function dismiss() {
    if (!action.busy) next();
  }

  function answer({ gameId }: SavePullOffer, saveId: string | null) {
    void action.run(async () => {
      await backend.answerSavePullOffer(gameId, saveId);
      await invalidate(keys.saveOverviewAll);
      // The launch stopped to ask, so it has to be started again either way.
      await backend.launch(gameId);
      next();
    });
  }

  return (
    // Escape means "not now": the game does not start, and the offer returns next time.
    <Modal label={`Saves found for ${offer.title}`} role="alertdialog" onDismiss={dismiss}>
      <ModalHeader
        title={`Which save for ${offer.title}?`}
        description={
          offer.localSaves ? (
            <>
              This PC already has save files for it ({localSummary(offer)}). Restoring a stored
              save replaces them.
            </>
          ) : (
            "First start here. Pick a stored save to play with, or start without one."
          )
        }
      />

      <ul role="radiogroup" className="flex max-h-[40vh] flex-col gap-1 overflow-y-auto px-5 pb-3">
        {offer.versions.map(({ version, restorable }) => (
          <li key={version.id}>
            <label
              className={`flex items-center gap-3 rounded-lg border px-2.5 py-2 text-xs ${
                chosen === version.id ? "border-primary bg-primary/5" : "border-default-200/60"
              } ${restorable ? "cursor-pointer" : "opacity-50"}`}
            >
              <Radio
                name="offered-save"
                checked={chosen === version.id}
                disabled={!restorable || action.busy}
                onChange={() => setPicked(version.id)}
              />
              <span className="min-w-0 flex-1 truncate">
                {formatRelative(version.createdAt)}
                {version.deviceName ? ` from ${version.deviceName}` : ""}
              </span>
              <span className="shrink-0 text-foreground/45">
                {offeredFrom({ version, restorable })}
              </span>
              <span className="shrink-0 text-foreground/45">{formatBytes(version.sizeBytes)}</span>
            </label>
          </li>
        ))}
      </ul>

      {action.error && (
        <div className="px-5 pb-2">
          <Alert>{action.error}</Alert>
        </div>
      )}

      <ModalFooter>
        <Button variant="ghost" disabled={action.busy} onClick={dismiss}>
          Not now
        </Button>
        <Button disabled={action.busy} onClick={() => answer(offer, null)}>
          {offer.localSaves ? "Keep mine and play" : "Play without a save"}
        </Button>
        <Button
          variant="primary"
          disabled={action.busy || chosen === null}
          onClick={() => answer(offer, chosen)}
        >
          {action.busy ? "Working…" : "Restore and play"}
        </Button>
      </ModalFooter>
    </Modal>
  );
}

/** What this PC has, sized so a fresh default save stands out beside the stored ones. */
function localSummary(offer: SavePullOffer): string {
  if (offer.localFiles === 0 && offer.localRegistry) return "Kept in the Windows registry";
  const changed = offer.localAt ? `, last changed ${formatRelative(offer.localAt)}` : "";
  return `${plural(offer.localFiles, "file")}, ${formatBytes(offer.localBytes)}${changed}`;
}

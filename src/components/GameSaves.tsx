import { useCallback, useEffect, useRef, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";

import { Alert } from "@/components/Alert";
import { Icon } from "@/components/Icon";
import { SaveVersionList } from "@/components/SaveVersionList";
import { Button } from "@/components/ui";
import { backend } from "@/lib/backend";
import { messageOf } from "@/lib/errors";
import { plural } from "@/lib/format";
import { keys } from "@/lib/queries";
import { describe, outcomeFor, type Outcome } from "@/lib/saveState";
import { useAction } from "@/lib/useAction";
import { useTauriEvent } from "@/lib/useTauriEvent";
import type { LibraryEntry, SaveSyncState } from "@/types";

/** The states that mean this game has saves worth a section of its own. */
const SHOWN_STATES: SaveSyncState["kind"][] = [
  "in-sync",
  "local-newer",
  "remote-newer",
  "conflict",
  "platform-mismatch",
  "failed",
];

/** A game's synced saves in its detail popup, against whichever location is configured. */
export function GameSaves({ entry }: { entry: LibraryEntry }) {
  const gameId = entry.game.id;
  const queryClient = useQueryClient();
  const [state, setState] = useState<SaveSyncState | null>(null);
  const { run, busy, error } = useAction();
  // What the last press achieved, which the state does not tell apart from finding nothing.
  const [outcome, setOutcome] = useState<Outcome | null>(null);
  const [open, setOpen] = useState(false);
  // A first backup starts in the Saves tab: a line about none on every page would be noise.
  const shown = state !== null && SHOWN_STATES.includes(state.kind);
  // The same query the list runs, read here only for the count on the toggle.
  const versions = useQuery({
    queryKey: keys.saveVersions(gameId),
    queryFn: () => backend.listSaveVersions(gameId),
    enabled: shown,
  });

  // Numbered, so a slow answer for the previous game cannot overwrite a newer one.
  const request = useRef(0);
  const load = useCallback(async () => {
    const mine = ++request.current;
    try {
      const next = await backend.saveState(gameId);
      if (mine !== request.current) return;
      setState(next);
      await queryClient.invalidateQueries({ queryKey: keys.saveVersions(gameId) });
    } catch (e) {
      if (mine === request.current) setState({ kind: "failed", message: messageOf(e) });
    }
  }, [gameId, queryClient]);

  useEffect(() => {
    void load();
  }, [load]);

  // The launch hooks back up and restore on their own.
  useTauriEvent("save-state", () => void load());

  function act(action: () => Promise<unknown>) {
    setOutcome(null);
    void run(async () => {
      setOutcome(outcomeFor(await action()));
      await load();
    });
  }

  if (!shown) return null;

  const summary = describe(state);
  const count = versions.data?.length;

  return (
    <section className="mt-6">
      <h3 className="mb-2 text-xs font-semibold uppercase tracking-wide text-foreground/45">
        Saves
      </h3>

      <div className="rounded-xl border border-default-200/60 bg-content1 px-4 py-3">
        <div className="flex items-center gap-3">
          <p className={`min-w-0 flex-1 text-xs ${summary.tone}`}>{summary.text}</p>
          <Button
            variant="ghost"
            aria-expanded={open}
            aria-controls={`save-versions-${gameId}`}
            onClick={() => setOpen(!open)}
          >
            {count === undefined ? "Versions" : plural(count, "version")}
            <Icon
              name="chevron"
              className={`h-3.5 w-3.5 transition-transform ${open ? "-rotate-90" : "rotate-90"}`}
            />
          </Button>
          <Button disabled={busy} onClick={() => act(() => backend.backupSaves(gameId, false))}>
            {busy ? "Working…" : "Back up now"}
          </Button>
        </div>

        {error && <Alert className="mt-2">{error}</Alert>}
        {outcome && !error && (
          <p
            role="status"
            className={`mt-2 text-xs leading-relaxed ${
              outcome.ok ? "text-success-600" : "text-warning-600"
            }`}
          >
            {outcome.text}
          </p>
        )}

        {open && (
          <div
            id={`save-versions-${gameId}`}
            className="mt-3 border-t border-default-200/60 pt-3"
          >
            <SaveVersionList
              gameId={gameId}
              busy={busy}
              onRestore={(saveId) => act(() => backend.restoreSaves(gameId, saveId))}
              onChanged={() => void load()}
            />
          </div>
        )}
      </div>
    </section>
  );
}

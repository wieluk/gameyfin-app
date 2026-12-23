import { SaveConflictDialog } from "@/components/SaveConflictDialog";
import { backend } from "@/lib/backend";
import { keys, useInvalidate } from "@/lib/queries";
import { useAction } from "@/lib/useAction";
import { usePromptQueue } from "@/lib/usePromptQueue";
import type { SaveConflictPrompt as Prompt } from "@/bindings/SaveConflictPrompt";
import type { ConflictChoice } from "@/types";

/** Settles a conflict the automatic sync ran into. A launch waits here for the answer. */
export function SaveConflictPrompt() {
  const invalidate = useInvalidate();
  const action = useAction();
  const { prompt, next } = usePromptQueue<Prompt>("save-conflict");

  if (!prompt) return null;
  const launching = prompt.moment === "launch";

  function choose({ gameId }: Prompt, choice: ConflictChoice) {
    void action.run(async () => {
      await backend.resolveSaveConflict(gameId, choice);
      await invalidate(keys.saveOverviewAll);
      if (launching) await backend.launch(gameId);
      next();
    });
  }

  return (
    <SaveConflictDialog
      title={prompt.title}
      localAt={prompt.localAt}
      remote={prompt.remote}
      busy={action.busy}
      error={action.error}
      cancelLabel={launching ? "Not now" : "Decide later"}
      onChoose={(choice) => choose(prompt, choice)}
      onCancel={() => {
        if (action.busy) return;
        action.setError(null);
        next();
      }}
    />
  );
}

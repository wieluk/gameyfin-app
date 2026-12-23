import { useQueryClient } from "@tanstack/react-query";

import { UninstallDialog } from "@/components/UninstallDialog";
import { installedFiles } from "@/lib/actions";
import { backend } from "@/lib/backend";
import { keys } from "@/lib/queries";
import { usePreloaded } from "@/lib/usePreloaded";
import type { LibraryEntry } from "@/types";

/** Asks before uninstalling. `run` is the caller's own way of reporting a failure. */
export function useUninstall(run: (work: () => Promise<unknown>) => Promise<unknown>) {
  const client = useQueryClient();
  // The uninstaller is looked for first, so the dialog opens knowing what it will run.
  const prompt = usePreloaded((entry: LibraryEntry) => backend.findUninstaller(entry.game.id));
  const entry = prompt.opened?.target;

  const dialog = entry && prompt.opened && (
    <UninstallDialog
      gameId={entry.game.id}
      title={entry.game.title}
      detected={prompt.opened.data}
      installDir={installedFiles(entry.state).path}
      onConfirm={(options) => {
        prompt.close();
        // The uninstaller (chosen in the dialog) runs first to clear registry entries and shortcuts.
        void run(async () => {
          try {
            await backend.uninstall(entry.game.id, options.runUninstaller, options.uninstaller, options.deletePrefix);
          } finally {
            // Also on failure: the game can be gone while its prefix could not be deleted.
            await Promise.all(
              [keys.entries, keys.prefixes, keys.diskUsage, keys.libraryRoots].map((queryKey) =>
                client.invalidateQueries({ queryKey }),
              ),
            );
          }
        });
      }}
      onCancel={prompt.close}
    />
  );
  return { ask: (target: LibraryEntry) => void run(() => prompt.open(target)), dialog };
}

import { UninstallDialog } from "@/components/UninstallDialog";
import { installedFiles } from "@/lib/actions";
import { backend } from "@/lib/backend";
import { keys, useInvalidate } from "@/lib/queries";
import { usePreloaded } from "@/lib/usePreloaded";
import type { LibraryEntry } from "@/types";

/** Asks before uninstalling. `run` is the caller's own way of reporting a failure. */
export function useUninstall(run: (work: () => Promise<unknown>) => Promise<unknown>) {
  const invalidate = useInvalidate();
  // The uninstaller is looked for first, so the dialog opens knowing what it will run.
  const prompt = usePreloaded((entry: LibraryEntry) => backend.findUninstaller(entry.game.id));
  const entry = prompt.opened?.target;

  const dialog = entry && prompt.opened && (
    <UninstallDialog
      gameId={entry.game.id}
      title={entry.game.title}
      detected={prompt.opened.data}
      installDir={installedFiles(entry.state).path}
      onConfirm={({ runUninstaller, uninstaller, deletePrefix }) => {
        prompt.close();
        // The uninstaller (chosen in the dialog) runs first to clear registry entries and shortcuts.
        void run(async () => {
          try {
            await backend.uninstall(entry.game.id, runUninstaller, uninstaller, deletePrefix);
          } finally {
            // Also on failure: the game can be gone while its prefix could not be deleted.
            await invalidate(keys.entries, keys.prefixes, keys.diskUsage, keys.libraryRoots);
          }
        });
      }}
      onCancel={prompt.close}
    />
  );
  return { ask: (target: LibraryEntry) => void run(() => prompt.open(target)), dialog };
}

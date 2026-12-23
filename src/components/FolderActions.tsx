import { useState } from "react";
import { useQueryClient } from "@tanstack/react-query";

import { OverflowMenu, type MenuItem } from "./OverflowMenu";
import { Button } from "@/components/ui";
import { UntrackedJump } from "@/components/UntrackedFolders";
import { backend, type LibraryFolder } from "@/lib/backend";
import { keys } from "@/lib/queries";
import { messageOf } from "@/lib/errors";

/** Rescan, Open folder and any unlinked folders, shared by the Downloads and Installed headers. */
export function FolderActions({
  folder,
  needle,
  onError,
  items = [],
}: {
  folder: LibraryFolder;
  items?: MenuItem[];
  /** The view's search in lower case, which narrows the unlinked folders too. */
  needle: string;
  /** Where to show a failure. Both actions can fail on an unreadable or missing folder. */
  onError: (message: string | null) => void;
}) {
  const queryClient = useQueryClient();
  const [rescanning, setRescanning] = useState(false);

  async function rescan() {
    setRescanning(true);
    onError(null);
    try {
      await backend.rescanLibrary();
      await Promise.all([keys.entries, keys.untracked, keys.diskUsage].map(queryKey =>
        queryClient.invalidateQueries({ queryKey })));
    } catch (e) {
      onError(messageOf(e));
    } finally {
      setRescanning(false);
    }
  }

  async function open() {
    onError(null);
    try {
      await backend.openLibraryFolder(folder);
    } catch (e) {
      onError(messageOf(e));
    }
  }

  return (
    <>
      <UntrackedJump folder={folder} needle={needle} />
      {folder === "installations" && (
        <Button icon="folder" onClick={() => void open()}>Open folder</Button>
      )}
      <OverflowMenu
        label={folder === "downloads" ? "More download actions" : "More installed game actions"}
        items={[
          { label: rescanning ? "Rescanning…" : "Rescan folders", disabled: rescanning, onSelect: () => void rescan() },
          ...(folder === "downloads" ? [{ label: "Open folder", onSelect: () => void open() }] : []),
          ...items,
        ]}
      />
    </>
  );
}

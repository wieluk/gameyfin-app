import { useState } from "react";

import { OverflowMenu, type MenuItem } from "./OverflowMenu";
import { Button } from "@/components/ui";
import { UntrackedJump } from "@/components/UntrackedFolders";
import { backend, type LibraryFolder } from "@/lib/backend";
import { keys, useInvalidate } from "@/lib/queries";
import type { Run } from "@/lib/useAction";

/** Rescan, Open folder and any unlinked folders, shared by the Downloads and Installed headers. */
export function FolderActions({
  folder,
  needle,
  run,
  items = [],
}: {
  folder: LibraryFolder;
  items?: MenuItem[];
  /** The view's search in lower case, which narrows the unlinked folders too. */
  needle: string;
  /** The page's own, which shows a failure. */
  run: Run;
}) {
  const invalidate = useInvalidate();
  const [rescanning, setRescanning] = useState(false);

  async function rescan() {
    setRescanning(true);
    await run(async () => {
      await backend.rescanLibrary();
      await invalidate(keys.entries, keys.untracked, keys.diskUsage);
    });
    setRescanning(false);
  }
  const open = () => run(() => backend.openLibraryFolder(folder));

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

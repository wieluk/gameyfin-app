import { useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { useNavigate } from "react-router-dom";
import type { LibraryEntry } from "@/types";
import { backend } from "@/lib/backend";
import { useAction } from "@/lib/useAction";
import { formatBytes } from "@/lib/format";
import { useLibraryRoots } from "./RootChooser";
import { Modal, ModalFooter, ModalHeader } from "./Modal";
import { Alert } from "./Alert";
import { Button, Radio } from "./ui";

export function MoveGame({ entry }: { entry: LibraryEntry }) {
  const [open, setOpen] = useState(false);
  const [root, setRoot] = useState("");
  const roots = useLibraryRoots();
  const client = useQueryClient();
  const navigate = useNavigate();
  const action = useAction();
  const { state, game } = entry;
  if (state.kind !== "installed") return null;
  const progress = state.busy?.kind === "preparing" ? state.busy.progress : undefined;
  const normalized = (s: string) => s.replaceAll("\\", "/").replace(/\/$/, "");
  const other = (roots.data ?? []).filter(r => !normalized(state.path).startsWith(normalized(r.path) + "/Gameyfin/"));
  const close = () => { if (!action.busy) setOpen(false); };
  function move() {
    void action.run(async () => {
      try {
        await backend.moveGame(game.id, root);
        setOpen(false);
      } finally {
        await Promise.all(["entries", "library-roots", "disk-usage", "prefix-list", "game-options", "untracked-folders"].map(
          key => client.invalidateQueries({ queryKey: [key] })));
      }
    });
  }
  return <>
    <Button size="sm" icon="drive" disabled={!!state.busy && state.busy.kind !== "failed"}
      onClick={() => { action.setError(null); setRoot(""); setOpen(true); void roots.refetch(); }}>Move</Button>
    {open && <Modal label="Move game" onDismiss={close}>
      <ModalHeader title={`Move ${game.title}`} description="Game files, the compatibility prefix and local save backups move together. Downloads stay where they are. Third-party launchers may still expect the old path." />
      <div className="space-y-2 px-5 pb-5">
        {other.map(r => <label key={r.path} className="flex items-center gap-3 rounded-lg border border-default-200 p-3 text-xs">
          <Radio name="destination" checked={r.path === root} disabled={!r.exists || action.busy} onChange={() => setRoot(r.path)} />
          <span className="min-w-0 flex-1 break-all">{r.path}</span>
          <span className="text-foreground/65">{!r.exists ? "Unavailable" : r.freeBytes === null ? "" : formatBytes(r.freeBytes) + " free"}</span>
        </label>)}
        {!other.length && <Button onClick={() => navigate("/settings?tab=library")}>Add a games folder in Settings</Button>}
        {action.busy && progress && <div role="status" className="space-y-1 text-xs">
          <progress className="w-full accent-primary" value={progress.receivedBytes} max={progress.totalBytes || 1} />
          <p>{formatBytes(progress.receivedBytes)} of {formatBytes(progress.totalBytes)} copied</p>
        </div>}
        {action.error && <Alert>{action.error}</Alert>}
      </div>
      <ModalFooter>
        <Button onClick={close} disabled={action.busy}>Cancel</Button>
        <Button variant="primary" onClick={move} disabled={!other.some(r => r.exists && r.path === root) || action.busy}>
          {action.busy ? "Moving…" : "Move game"}
        </Button>
      </ModalFooter>
    </Modal>}
  </>;
}

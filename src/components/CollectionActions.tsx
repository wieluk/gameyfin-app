import { useState } from "react";
import type { LibraryEntry } from "@/types";
import type { useCollections } from "@/lib/collections";
import { Alert } from "./Alert";
import { Button, Checkbox, TextInput } from "./ui";
import { Modal, ModalFooter, ModalHeader } from "./Modal";

export function CollectionActions({ entry, library }: { entry: LibraryEntry; library: ReturnType<typeof useCollections> }) {
  const [open, setOpen] = useState(false);
  const [name, setName] = useState("");
  const [server, setServer] = useState(false);
  const { action, lists, favorites, toggle, editable } = library;
  const liked = favorites.has(entry.game.id);
  const close = () => { if (!action.busy) setOpen(false); };
  return <>
    <Button icon="heart" iconFilled={liked} pressed={liked} disabled={action.busy} onClick={() => void toggle(entry)}>
      {liked ? "Favorited" : "Favorite"}
    </Button>
    <Button icon="library" onClick={() => setOpen(true)}>Collections</Button>
    {!open && action.error && <Alert>{action.error}</Alert>}
    {open && <Modal label="Collections" onDismiss={close}>
      <ModalHeader title="Collections" description={entry.game.title} />
      <div className="space-y-3 px-5 pb-5 text-xs">
        {lists.filter(c => editable(c) && (!entry.localOnly || c.kind === "LOCAL")).map(c =>
          <label key={c.id} className="flex items-center gap-2">
            <Checkbox disabled={action.busy} checked={c.gameIds?.includes(entry.game.id) ?? false} onChange={() => void toggle(entry,c)} />
            <span className="min-w-0 flex-1 truncate">{c.name}</span>
            <span className="text-foreground/60">{c.kind === "LOCAL" ? "This PC" : "Server"}</span>
          </label>)}
        <form className="space-y-3" onSubmit={async e => {
          e.preventDefault();
          if (await library.create(name,entry,server)) setName("");
        }}>
          <div className="flex items-center gap-2">
            <TextInput className="flex-1" placeholder="New collection" value={name} maxLength={255} onChange={e => setName(e.target.value)} />
            <Button type="submit" disabled={!name.trim() || action.busy}>Create & add</Button>
          </div>
          {library.canCreate && !entry.localOnly ? <label className="flex items-center gap-2">
            <Checkbox checked={server} onChange={e => setServer(e.target.checked)} />Create privately on the server
          </label> : <p className="text-foreground/65">New collections are saved on this PC.</p>}
        </form>
        {action.error && <Alert>{action.error}</Alert>}
      </div>
      <ModalFooter><Button variant="primary" onClick={close}>Done</Button></ModalFooter>
    </Modal>}
  </>;
}

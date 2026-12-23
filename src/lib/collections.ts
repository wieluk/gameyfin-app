import { useMemo, useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { backend } from "./backend";
import { readStored, writeStored } from "./storage";
import { useStatus } from "./queries";
import { useAction } from "./useAction";
import type { Collection } from "@/bindings/Collection";
import type { LibraryEntry } from "@/types";

export function withMember(ids: number[], id: number, present: boolean) {
  return present ? [...new Set([...ids, id])] : ids.filter(n => n !== id);
}

/** Lists kept under the address, as test builds before 0.10 did, join the library's own once. */
export function readLocalLists(key: string, server?: string | null, username?: string | null): Collection[] {
  const current = readStored<Collection[]>(key, []);
  const old = "gameyfin.collections." + JSON.stringify([server, username]);
  const earlier = readStored<Collection[]>(old, []);
  if (!earlier.length) return current;
  const merged = [...current];
  for (const list of earlier) {
    const at = merged.findIndex(c => c.id === list.id);
    if (at < 0) merged.push(list);
    else merged[at] = { ...merged[at], gameIds: [...new Set([...(merged[at].gameIds ?? []), ...(list.gameIds ?? [])])] };
  }
  try {
    localStorage.setItem(key, JSON.stringify(merged));
    // Only once they are safe, and so a list deleted later does not come back.
    localStorage.removeItem(old);
  } catch {
    // Kept where they are, for the next start.
  }
  return merged;
}

export function useCollections() {
  const { data: account } = useStatus();
  // By library rather than address, so the lists stay when the server moves.
  const key = `gameyfin.collections.${account?.profile ?? 0}`;
  const [local, setLocal] = useState(() => readLocalLists(key, account?.serverUrl, account?.username));
  const [filter, setFilter] = useState("");
  const action = useAction();
  const remote = useQuery({
    queryKey: ["collections", key],
    enabled: !!account && !account.offline,
    retry: false,
    staleTime: 60_000,
    initialData: () => readStored<Collection[] | undefined>(key + ".server", undefined),
    initialDataUpdatedAt: 0,
    queryFn: async () => {
      const result = await backend.collections() ?? [];
      writeStored(key + ".server", result);
      return result;
    },
  });
  const all = useMemo(() => [...local, ...(remote.data ?? [])], [local, remote.data]);
  const editable = (c: Collection) => c.kind === "LOCAL" ||
    (c.kind === "CUSTOM" && !c.smartEnabled && c.ownerName === account?.username);
  const ownFavorites = all.filter(c => c.kind === "FAVOURITES" && (!c.ownerName || c.ownerName === account?.username));
  const favorites = new Set(ownFavorites.flatMap(c => c.gameIds ?? []));
  const lists = all.filter(c => c.kind !== "FAVOURITES");
  const selected = lists.find(c => String(c.id) === filter);
  const members = useQuery({
    queryKey: ["members", key, selected?.id],
    enabled: !!selected && selected.gameIds === null && !account?.offline,
    queryFn: async () => {
      const ids = await backend.collectionGames(selected!.id);
      writeStored(key + "." + selected!.id, ids);
      return ids;
    },
    initialData: () => readStored<number[] | undefined>(key + "." + selected?.id, undefined),
    initialDataUpdatedAt: 0,
    retry: false,
  });
  const ids = filter === "favorites" ? favorites : selected ? new Set(selected.gameIds ?? members.data ?? []) : null;
  const personal = (account?.login === "session" || account?.login === "device-token") && !!remote.data && !remote.error &&
    (!remote.data.length || remote.data.some(c => c.kind));
  function save(next: Collection[]) {
    localStorage.setItem(key, JSON.stringify(next));
    setLocal(next);
  }
  async function serverChange(work: Promise<void>) {
    await work;
    const refreshed = await remote.refetch();
    if (refreshed.error) throw refreshed.error;
  }
  function toggle(entry: LibraryEntry, collection?: Collection) {
    return action.run(async () => {
      const id = entry.game.id;
      const present = collection ? !collection.gameIds?.includes(id) : !favorites.has(id);
      const favorite = !collection;
      const target = collection ?? ownFavorites.find(c => c.id > 0 && c.gameIds?.includes(id));
      if (target ? target.id > 0 : present && personal && !account?.offline && !entry.localOnly) {
        if (account?.offline) throw new Error("Reconnect to edit this server collection.");
        await serverChange(backend.editCollection(favorite ? "favorite" : "membership", id, present, target?.id));
        if (present || !favorite) return;
      }
      const localId = collection?.id ?? 0;
      if (favorite && present && !local.some(c => c.id === 0)) {
        save([...local, { id: 0, name: "Favorites", gameIds: [id], kind: "FAVOURITES", ownerName: null, smartEnabled: false }]);
      } else {
        save(local.map(c => c.id === localId
          ? { ...c, gameIds: withMember(c.gameIds ?? [], id, present) } : c));
      }
    });
  }
  function create(name: string, entry: LibraryEntry, server: boolean) {
    return action.run(async () => {
      if (!name.trim()) throw new Error("Enter a collection name.");
      if (server) {
        await serverChange(backend.editCollection("create", entry.game.id, true, undefined, name.trim()));
      } else {
        save([...local, { id: -Date.now(), name: name.trim(), gameIds: [entry.game.id], kind: "LOCAL", ownerName: null, smartEnabled: false }]);
      }
      return true;
    });
  }
  function removeLocal(c: Collection) {
    if (c.kind !== "LOCAL") return;
    void action.run(async () => {
      save(local.filter(row => row.id !== c.id));
      if (filter === String(c.id)) setFilter("");
    });
  }
  return { lists, selected, filter, setFilter, favorites, ids, toggle, create, removeLocal, editable, action,
    canCreate: personal && !account?.offline, loading: members.isLoading || remote.isLoading,
    unavailable: !!members.error || (selected?.gameIds === null && !members.data && account?.offline) };
}

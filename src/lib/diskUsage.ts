import { isInstalled } from "@/lib/actions";
import type { DiskItem } from "@/bindings/DiskItem";
import type { LibraryEntry } from "@/types";

/** Everything one game keeps on this PC, so it is one row rather than one per folder. */
export interface GameUsage {
  key: string;
  title: string;
  entry?: LibraryEntry;
  items: DiskItem[];
  bytes: number;
  /** Some of it could not be read, so the size is only the least it takes. */
  partial: boolean;
}

export const CATEGORIES = ["Games", "Downloads", "Prefixes", "Saves"] as const;

const LABELS: Record<string, string> = {
  Games: "Game files",
  Downloads: "Download",
  Prefixes: "Compatibility prefix",
  Saves: "Save backups",
};

export const categoryLabel = (category: string) => LABELS[category] ?? category;

export function sum(items: DiskItem[]): number {
  return items.reduce((total, item) => total + (item.bytes ?? 0), 0);
}

function folderTitle(item: DiskItem): string {
  const name = item.path.split(/[\\/]/).pop() ?? item.path;
  if (item.gameId !== null && Number.parseInt(name) === item.gameId) return `Game ${item.gameId}`;
  return name.replace(/^\(\d+\) /, "");
}

/** Largest first. Folders no game claims get a row of their own. */
export function usageByGame(items: DiskItem[], entries: Map<number, LibraryEntry>): GameUsage[] {
  const games = new Map<string, DiskItem[]>();
  for (const item of items) {
    const key = item.gameId === null ? item.path : String(item.gameId);
    games.set(key, [...(games.get(key) ?? []), item]);
  }
  return [...games]
    .map(([key, own]) => {
      const entry = own[0].gameId === null ? undefined : entries.get(own[0].gameId);
      return {
        key,
        entry,
        title: entry?.game.title ?? folderTitle(own[0]),
        items: own,
        bytes: sum(own),
        partial: own.some((item) => item.bytes === null),
      };
    })
    .sort((a, b) => b.bytes - a.bytes);
}

/** Whether a finished download can go, without stopping anything. */
export function canDeleteDownload(entry?: LibraryEntry): boolean {
  const state = entry?.state;
  if (state?.kind === "downloaded" || state?.kind === "extracted") return true;
  return state?.kind === "installed" && !state.busy && Boolean(entry?.archivePresent || state.stagingPresent);
}

/** Left over: the download of a game that is installed, or the prefix of one that is not. */
export function isLeftover(item: DiskItem, entry?: LibraryEntry): boolean {
  if (item.gameId === null) return false;
  if (item.category === "Downloads") return !!entry && isInstalled(entry) && canDeleteDownload(entry);
  // Any other state may be an install that is about to use its prefix.
  return item.category === "Prefixes" && (!entry || entry.state.kind === "not-installed");
}

/** Matches the backend's messages for a full drive, which offer a way to Storage. */
export const outOfSpace = (message: string) => /not enough (free )?space|no space left/i.test(message);

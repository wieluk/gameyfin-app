import { primaryAction } from "@/lib/actions";
import { formatRelative } from "@/lib/format";
import { sortEntries } from "@/lib/sort";
import { titleGradient } from "@/lib/ui";
import type { LibraryEntry } from "@/types";
import { Icon } from "./Icon";

export function recentGames(entries: LibraryEntry[]) {
  return sortEntries(entries.filter(e => e.lastPlayedAt && e.state.kind === "installed" &&
    e.state.executable && !e.state.busy), "recent", "asc").slice(0, 4);
}

export function ContinuePlaying({ entries, onPlay }: {entries: LibraryEntry[]; onPlay: (entry: LibraryEntry) => void}) {
  const recent = recentGames(entries);
  if (!recent.length) return null;
  return <section className="mb-6">
    <h2 className="mb-3 text-sm font-semibold">Continue playing</h2>
    <div className="flex gap-3 overflow-x-auto pb-1">
      {recent.map(entry => <button key={entry.game.id} onClick={() => onPlay(entry)} aria-label={`Play ${entry.game.title}`}
        className="flex min-w-45 max-w-72 flex-1 items-center gap-3 rounded-xl border border-default-200 bg-content1 pr-3 text-left hover:border-primary/60">
        <span className="h-16 w-12 shrink-0 overflow-hidden rounded-l-xl" style={{background: titleGradient(entry.game.title)}}>
          {entry.coverUrl && <img className="h-full w-full object-cover" alt="" src={entry.coverUrl} />}
        </span>
        <span className="min-w-0 flex-1">
          <span className="block truncate text-sm font-medium">{entry.game.title}</span>
          <span className="text-xs text-foreground/65">{formatRelative(entry.lastPlayedAt!)}</span>
        </span>
        <Icon name={primaryAction(entry.state).icon} filled className="h-4 w-4 shrink-0 text-primary" />
      </button>)}
    </div>
  </section>;
}

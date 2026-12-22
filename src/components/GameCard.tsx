import { memo } from "react";
import { Icon } from "./Icon";
import { isInstalled, primaryAction } from "@/lib/actions";
import {
  formatBytes,
  formatEta,
  formatInstallProgress,
  formatPlaytime,
  formatSpeed,
} from "@/lib/format";
import { titleGradient } from "@/lib/ui";
import type { LibraryEntry, TransferProgress } from "@/types";
import { blurhashBackground } from "@/lib/blurhash";

/** A library tile; 2:3 cover art so the grid reads as a shelf, not a table. */
/** What to call a failure, by the step that failed. */
const STAGE_FAILURE = {
  download: "Download failed",
  extract: "Extract failed",
  install: "Install failed",
  launch: "Launch failed",
} as const;

// Memoized: progress patches one entry five times a second, and only that card should redraw.
export const GameCard = memo(function GameCard({
  entry,
  coverSizes,
  onPrimaryAction,
  onOpen,
  favorite,
  onFavorite,
}: {
  entry: LibraryEntry;
  /** The widest the card can be drawn, as an `<img sizes>` value. */
  coverSizes: string;
  onPrimaryAction: (entry: LibraryEntry) => void;
  favorite?: boolean;
  onFavorite?: (entry: LibraryEntry) => void;
  onOpen: (entry: LibraryEntry) => void;
}) {
  const { game } = entry;
  const coverUrl = entry.coverUrl ?? null;
  const action = primaryAction(entry.state);

  return (
    // `content-visibility` skips offscreen cards; keeps scrolling smooth in the CPU-composited Flatpak webview.
    // So hover is not animated and adds no shadow: each frame of either is a full repaint there.
    // `data-pad-hold`: holding X on the focused tile presses its action button.
    <article data-pad-hold className="group relative flex flex-col gap-2 [contain-intrinsic-size:auto_320px] [content-visibility:auto]">
      <div
        role="button"
        tabIndex={0}
        onClick={(e) => {
          // A mouse click focuses the tile too, and the Escape that closes the game would then
          // light its keyboard ring. Keyboard and controller opens (detail 0) keep their place.
          if (e.detail > 0) e.currentTarget.blur();
          onOpen(entry);
        }}
        onKeyDown={(e) => {
          // Only the tile itself: a press on the action button inside it is that button's.
          if (e.target !== e.currentTarget) return;
          if (e.key === "Enter" || e.key === " ") {
            e.preventDefault();
            onOpen(entry);
          }
        }}
        className="relative aspect-2/3 cursor-pointer overflow-hidden rounded-xl bg-default-200 shadow-xs ring-1 ring-default-300/40 group-hover:-translate-y-1 focus:outline-hidden focus-visible:ring-2 focus-visible:ring-primary"
        style={coverUrl ? blurhashBackground(game.cover?.blurhash) : undefined}
      >
        {coverUrl ? (
          <img
            src={coverUrl}
            srcSet={coverSrcSet(coverUrl)}
            sizes={coverSizes}
            alt=""
            className="h-full w-full object-cover"
            loading="lazy"
          />
        ) : (
          <PlaceholderArt title={game.title} />
        )}

        <StateBadge entry={entry} />

        {/* `focus-within` as well as hover: a controller focuses the button without a pointer. */}
        <div className="absolute inset-0 flex items-end justify-center bg-linear-to-t from-black/80 via-black/10 to-transparent p-3 opacity-0 group-hover:opacity-100 group-focus-within:opacity-100">
          <button
            type="button"
            data-pad-hold-action
            disabled={action.disabled}
            onClick={(e) => {
              // The tile opens the detail view; this button must not trigger it too.
              e.stopPropagation();
              onPrimaryAction(entry);
            }}
            className="relative flex w-full items-center justify-center gap-2 overflow-hidden rounded-lg bg-primary px-3 py-2 text-sm font-medium text-primary-foreground transition-colors hover:bg-primary-600 disabled:cursor-not-allowed disabled:opacity-60"
          >
            <Icon name={action.icon} className="h-4 w-4" filled={action.icon === "play"} />
            {action.label}
          </button>
        </div>
      </div>

      {onFavorite && (
        <button type="button" onClick={() => onFavorite(entry)} aria-pressed={favorite}
          aria-label={`${favorite ? "Remove from" : "Add to"} favorites, ${game.title}`}
          className={`absolute top-2 right-2 flex h-8 w-8 items-center justify-center rounded-full bg-black/65 text-white hover:bg-black/85 focus-visible:opacity-100 group-hover:opacity-100 ${favorite ? "opacity-100" : "opacity-0"}`}>
          <Icon name="heart" className={favorite ? "h-4 w-4 text-rose-400" : "h-4 w-4"} filled={favorite} />
        </button>
      )}
      <div className="min-w-0 cursor-pointer" onClick={() => onOpen(entry)}>
        <h3 className="truncate text-sm font-medium text-foreground" title={game.title}>
          {game.title}
        </h3>
        <p className="truncate text-xs text-foreground/50">{cardSubtitle(entry)}</p>
      </div>
    </article>
  );
});

/** Widths the backend scales covers to. The webview takes the smallest that fills the card at
 * this screen's density, since a full-size cover decoded for a small tile is memory thrown away. */
const COVER_WIDTHS = [320, 480, 640, 960, 1280, 1920];

function coverSrcSet(url: string): string {
  const separator = url.includes("?") ? "&" : "?";
  return COVER_WIDTHS.map((width) => `${url}${separator}w=${width} ${width}w`).join(", ");
}

function PlaceholderArt({ title }: { title: string }) {
  return (
    <div
      className="flex h-full w-full items-center justify-center p-3"
      style={{ background: titleGradient(title) }}
    >
      <span className="line-clamp-3 text-center text-sm font-semibold text-white/85">{title}</span>
    </div>
  );
}

function InstallingBadge({ progress }: { progress?: TransferProgress }) {
  const percent =
    progress && progress.totalBytes > 0 ? (progress.receivedBytes / progress.totalBytes) * 100 : undefined;
  return (
    <div className="absolute inset-x-0 bottom-0 bg-black/80 px-2.5 py-1.5">
      <div className="mb-1 flex justify-between text-[0.625rem] text-white/80">
        <span>Installing</span>
        {progress ? <span>{formatInstallProgress(progress)}</span> : null}
      </div>
      <div className="h-1 overflow-hidden rounded-full bg-white/20">
        <div
          className={`h-full rounded-full bg-warning ${percent === undefined ? "animate-pulse" : ""}`}
          style={{ width: `${percent ?? 100}%` }}
        />
      </div>
    </div>
  );
}

// No backdrop blur and no width transition: with progress landing five times a second, either
// one keeps the webview repainting the cover for the whole download.
function StateBadge({ entry }: { entry: LibraryEntry }) {
  const { state } = entry;

  if (state.kind === "downloading") {
    const percent = state.totalBytes > 0 ? (state.receivedBytes / state.totalBytes) * 100 : 0;
    const eta = formatEta(state.receivedBytes, state.totalBytes, state.bytesPerSecond);
    return (
      <div className="absolute inset-x-0 bottom-0 bg-black/80 px-2.5 py-1.5">
        <div className="mb-1 flex justify-between text-[0.625rem] text-white/80">
          <span>{formatSpeed(state.bytesPerSecond)}</span>
          {eta ? <span>{eta}</span> : null}
        </div>
        <div className="h-1 overflow-hidden rounded-full bg-white/20">
          <div className="h-full rounded-full bg-primary" style={{ width: `${percent}%` }} />
        </div>
      </div>
    );
  }

  if (state.kind === "queued") {
    return <span className="absolute left-2 top-2 rounded-md bg-black/75 px-2 py-1 text-xs text-white">Queued #{state.position}</span>;
  }
  if (state.kind === "paused") {
    const percent = state.totalBytes > 0 ? (state.receivedBytes / state.totalBytes) * 100 : 0;
    return (
      <div className="absolute inset-x-0 bottom-0 bg-black/80 px-2.5 py-1.5">
        <div className="mb-1 text-[0.625rem] text-white/80">Paused</div>
        <div className="h-1 overflow-hidden rounded-full bg-white/20">
          <div className="h-full rounded-full bg-white/50" style={{ width: `${percent}%` }} />
        </div>
      </div>
    );
  }

  if (state.kind === "installing") return <InstallingBadge progress={state.progress} />;

  if (state.kind === "downloaded") {
    return (
      <span className="absolute left-2 top-2 rounded-md bg-warning/90 px-2 py-0.5 text-[0.625rem] font-medium text-white shadow-sm">
        Ready to {state.extractable ? "extract" : "install"}
      </span>
    );
  }

  if (state.kind === "failed") {
    return (
      <div
        className="absolute inset-x-0 bottom-0 bg-danger/90 px-2.5 py-1.5"
        title={state.message}
      >
        <p className="truncate text-[0.625rem] font-medium text-white">
          {STAGE_FAILURE[state.stage]}
        </p>
        <p className="truncate text-[0.625rem] text-white/80">{state.message}</p>
      </div>
    );
  }

  if (state.kind === "running") {
    return (
      <span className="absolute left-2 top-2 flex items-center gap-1.5 rounded-md bg-success px-2 py-0.5 text-[0.625rem] font-semibold text-white shadow-sm">
        <span className="h-1.5 w-1.5 animate-pulse rounded-full bg-white" />
        Running
      </span>
    );
  }

  if (state.kind === "installed") {
    const busy = state.busy;
    const download = busy?.kind === "preparing" ? busy.progress : undefined;
    if (download && download.totalBytes > 0) {
      return (
        <div
          className="absolute inset-x-0 bottom-0 bg-black/80 px-2.5 py-1.5"
          title={busy?.kind === "preparing" ? busy.message : undefined}
        >
          <div className="mb-1 flex justify-between text-[0.625rem] text-white/80">
            <span>Setting up</span>
            <span>{formatSpeed(download.bytesPerSecond)}</span>
          </div>
          <div className="h-1 overflow-hidden rounded-full bg-white/20">
            <div
              className="h-full rounded-full bg-primary"
              style={{ width: `${(download.receivedBytes / download.totalBytes) * 100}%` }}
            />
          </div>
        </div>
      );
    }
    if (busy?.kind === "installing" && busy.progress) {
      return <InstallingBadge progress={busy.progress} />;
    }
    if (busy) {
      return (
        <span
          title={busy.kind === "installing" ? undefined : busy.message}
          className={`absolute left-2 top-2 rounded-md px-2 py-0.5 text-[0.625rem] font-medium text-white ${
            busy.kind === "failed" ? "bg-danger/85" : "bg-black/80"
          }`}
        >
          {busy.kind === "preparing"
            ? "Setting up…"
            : busy.kind === "installing"
              ? "Installing…"
              : "Setup failed"}
        </span>
      );
    }
    return (
      <span className="absolute left-2 top-2 rounded-md bg-black/75 px-2 py-0.5 text-[0.625rem] font-medium text-white/90">
        Installed
      </span>
    );
  }

  return null;
}

/** The line under a tile. Each form says what its number is, since they sit side by side. */
export function cardSubtitle(entry: LibraryEntry): string {
  if (entry.state.kind === "downloading") {
    return `${formatBytes(entry.state.receivedBytes)} of ${formatBytes(entry.state.totalBytes)}`;
  }
  if (entry.state.kind === "paused") {
    return `Paused, ${formatBytes(entry.state.receivedBytes)} of ${formatBytes(entry.state.totalBytes)}`;
  }
  if (entry.state.kind === "downloaded") {
    return `Downloaded (${formatBytes(entry.state.bytes)})`;
  }
  if (entry.state.kind === "installing") return "Installing";
  if (entry.minutesPlayed > 0) return `${formatPlaytime(entry.minutesPlayed)} played`;
  if (isInstalled(entry)) return "Not played yet";
  const size = entry.game.metadata.fileSize;
  return size > 0 ? `${formatBytes(size)} download` : "Not installed";
}

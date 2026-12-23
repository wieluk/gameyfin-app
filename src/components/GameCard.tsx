import { memo, type ReactNode } from "react";
import { Icon } from "./Icon";
import { STAGE_FAILURE, isInstalled, primaryAction } from "@/lib/actions";
import {
  formatBytes,
  formatEta,
  formatInstallProgress,
  formatPlaytime,
  formatSpeed,
  percentOf,
} from "@/lib/format";
import { CoverArt } from "./CoverArt";
import type { GameState, LibraryEntry, TransferProgress } from "@/types";
import { blurhashBackground } from "@/lib/blurhash";

/** A library tile. Memoized: progress patches one entry five times a second, and only it should redraw. */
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
    // Offscreen cards are skipped. `data-pad-hold`: holding X presses the action button.
    <article data-pad-hold className="group relative flex flex-col gap-2 [contain-intrinsic-size:auto_320px] [content-visibility:auto]">
      <div
        role="button"
        aria-label={game.title}
        tabIndex={0}
        onClick={(e) => {
          // Else the Escape that closes the game lights the keyboard ring. Detail 0 is a keyboard or pad.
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
        <CoverArt title={game.title} url={coverUrl} sizes={coverSizes}
          srcSet={coverUrl ? coverSrcSet(coverUrl) : undefined} />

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
        <button data-favorite type="button" onClick={() => onFavorite(entry)} aria-pressed={favorite}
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

/** Widths the backend scales covers to, so no full-size cover is decoded for a small tile. */
const COVER_WIDTHS = [320, 480, 640, 960, 1280, 1920];

function coverSrcSet(url: string): string {
  const separator = url.includes("?") ? "&" : "?";
  return COVER_WIDTHS.map((width) => `${url}${separator}w=${width} ${width}w`).join(", ");
}

/** Progress along the bottom of the cover. No blur or animated width, which would repaint it all along. */
function Strip({
  left,
  right,
  percent,
  bar = "bg-primary",
  title,
}: {
  left: string;
  right?: string | null;
  percent: number;
  bar?: string;
  title?: string;
}) {
  return (
    <div className="absolute inset-x-0 bottom-0 bg-black/80 px-2.5 py-1.5" title={title}>
      <div className="mb-1 flex justify-between text-[0.625rem] text-white/80">
        <span>{left}</span>
        {right && <span>{right}</span>}
      </div>
      <div className="h-1 overflow-hidden rounded-full bg-white/20">
        <div className={`h-full rounded-full ${bar}`} style={{ width: `${percent}%` }} />
      </div>
    </div>
  );
}

/** A word or two in the corner of the cover. */
function Pill({ tone = "bg-black/75", title, children }: { tone?: string; title?: string; children: ReactNode }) {
  return (
    <span
      title={title}
      className={`absolute left-2 top-2 flex items-center gap-1.5 rounded-md px-2 py-0.5 text-[0.625rem] font-medium text-white ${tone}`}
    >
      {children}
    </span>
  );
}

function InstallingStrip({ progress }: { progress?: TransferProgress }) {
  const percent = percentOf(progress);
  return (
    <Strip
      left="Installing"
      right={progress && formatInstallProgress(progress)}
      percent={percent ?? 100}
      bar={`bg-warning ${percent === undefined ? "animate-pulse" : ""}`}
    />
  );
}

function StateBadge({ entry: { state } }: { entry: LibraryEntry }) {
  switch (state.kind) {
    case "downloading":
      return (
        <Strip
          left={formatSpeed(state.bytesPerSecond)}
          right={formatEta(state.receivedBytes, state.totalBytes, state.bytesPerSecond)}
          percent={percentOf(state) ?? 0}
        />
      );
    case "paused":
      return <Strip left="Paused" percent={percentOf(state) ?? 0} bar="bg-white/50" />;
    case "queued":
      return <Pill>Queued #{state.position}</Pill>;
    case "installing":
      return <InstallingStrip progress={state.progress} />;
    case "downloaded":
      return <Pill tone="bg-warning/90 shadow-sm">Ready to {state.extractable ? "extract" : "install"}</Pill>;
    case "failed":
      return (
        <div className="absolute inset-x-0 bottom-0 bg-danger/90 px-2.5 py-1.5" title={state.message}>
          <p className="truncate text-[0.625rem] font-medium text-white">{STAGE_FAILURE[state.stage]}</p>
          <p className="truncate text-[0.625rem] text-white/80">{state.message}</p>
        </div>
      );
    case "running":
      return (
        <Pill tone="bg-success shadow-sm">
          <span className="h-1.5 w-1.5 animate-pulse rounded-full bg-white" />
          Running
        </Pill>
      );
    case "installed":
      return <InstalledBadge busy={state.busy} />;
    default:
      return null;
  }
}

function InstalledBadge({ busy }: { busy: Extract<GameState, { kind: "installed" }>["busy"] }) {
  switch (busy?.kind) {
    case undefined:
      return <Pill>Installed</Pill>;
    case "failed":
      return <Pill tone="bg-danger/85" title={busy.message}>Setup failed</Pill>;
    case "installing":
      return busy.progress ? <InstallingStrip progress={busy.progress} /> : <Pill>Installing…</Pill>;
    case "preparing": {
      const percent = percentOf(busy.progress);
      if (percent === undefined || !busy.progress) return <Pill title={busy.message}>Setting up…</Pill>;
      return (
        <Strip
          left="Setting up"
          right={formatSpeed(busy.progress.bytesPerSecond)}
          percent={percent}
          title={busy.message}
        />
      );
    }
  }
}

/** The line under a tile. Each form says what its number is, since they sit side by side. */
export function cardSubtitle({ state, minutesPlayed, game }: LibraryEntry): string {
  switch (state.kind) {
    case "downloading":
      return `${formatBytes(state.receivedBytes)} of ${formatBytes(state.totalBytes)}`;
    case "paused":
      return `Paused, ${formatBytes(state.receivedBytes)} of ${formatBytes(state.totalBytes)}`;
    case "downloaded":
      return `Downloaded (${formatBytes(state.bytes)})`;
    case "installing":
      return "Installing";
  }
  if (minutesPlayed > 0) return `${formatPlaytime(minutesPlayed)} played`;
  if (isInstalled({ state })) return "Not played yet";
  const size = game.metadata.fileSize;
  return size > 0 ? `${formatBytes(size)} download` : "Not installed";
}

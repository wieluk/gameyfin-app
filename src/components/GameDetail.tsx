import { Alert } from "@/components/Alert";
import { Trailers } from "@/components/Trailers";
import { useRef, useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { useNavigate } from "react-router-dom";
import { ExecutablePicker } from "./ExecutablePicker";
import { GameSaves } from "./GameSaves";
import { Icon } from "./Icon";
import { ShortcutOptions } from "./ShortcutOptions";
import { installedFiles, isInstalled, primaryAction } from "@/lib/actions";
import { backend } from "@/lib/backend";
import { messageOf } from "@/lib/errors";
import { keys } from "@/lib/queries";
import { formatBytes, formatPlaytime, formatRelative } from "@/lib/format";
import { useLibraryView, type FacetKey } from "@/state/libraryView";
import type { LibraryEntry } from "@/types";
import { PANEL_BODY, titleGradient } from "@/lib/ui";
import { Button } from "@/components/ui";
import { useDismissOnEscape } from "@/lib/useDismiss";
import { usePadScope } from "@/lib/usePadScope";
import { Summary } from "@/components/Summary";
import { blurhashBackground } from "@/lib/blurhash";

/** Game details as a dialog over the library, so the grid keeps its scroll and filters. */
export function GameDetail({
  entry,
  onClose,
  onPrimaryAction,
  children,
}: {
  children?: React.ReactNode;
  entry: LibraryEntry;
  onClose: () => void;
  onPrimaryAction: (entry: LibraryEntry) => void;
}) {
  const { game, state } = entry;
  // No path while the game runs, which hides the picker until it can be changed again.
  const { path, executable } = installedFiles(state);
  const [stopError, setStopError] = useState<string | null>(null);

  // Through the shared stack, so Escape closes this dialog rather than every open one.
  useDismissOnEscape(onClose);
  const scope = useRef<HTMLDivElement>(null);
  usePadScope(scope);

  const facts: [string, string][] = [
    ["Size", formatBytes(game.metadata.fileSize)],
    ["Playtime", formatPlaytime(entry.minutesPlayed)],
    ...(entry.lastPlayedAt
      ? ([["Last played", formatRelative(entry.lastPlayedAt)]] as [string, string][])
      : []),
    ...(game.userRating !== null
      ? ([["Player rating", score(game.userRating)]] as [string, string][])
      : []),
    ...(game.criticRating !== null
      ? ([["Critic rating", score(game.criticRating)]] as [string, string][])
      : []),
    ...(game.release ? ([["Released", game.release]] as [string, string][]) : []),
    ...(game.developers.length
      ? ([["Developer", game.developers.join(", ")]] as [string, string][])
      : []),
    ...(game.publishers.length
      ? ([["Publisher", game.publishers.join(", ")]] as [string, string][])
      : []),
    ...(game.platforms.length
      ? ([["Platforms", game.platforms.join(", ")]] as [string, string][])
      : []),
  ];

  return (
    <div
      ref={scope}
      data-nav-scope
      className="fixed inset-0 z-40 flex items-center justify-center bg-black/60 p-4 backdrop-blur-xs"
      role="dialog"
      aria-modal="true"
      aria-label={game.title}
      onClick={onClose}
    >
      <div
        className="flex h-[min(92vh,1000px)] w-full max-w-336 flex-col overflow-hidden rounded-2xl border border-default-200 bg-content1 shadow-2xl"
        onClick={(e) => e.stopPropagation()}
      >
        <Header entry={entry} onClose={onClose} />

        <div className={PANEL_BODY}>
          <div className="mb-5 flex flex-wrap items-center gap-x-5 gap-y-3">
            {state.kind === "running" ? (
              <StopButton gameId={game.id} onError={setStopError} />
            ) : (
              <PrimaryButton entry={entry} onClick={() => onPrimaryAction(entry)} />
            )}
            {children}
            {isInstalled(entry) && <ShortcutOptions gameId={game.id} inline />}
          </div>

          {state.kind === "failed" && (
            <Alert className="mb-5">{state.message}</Alert>
          )}
          {stopError && <Alert className="mb-5">{stopError}</Alert>}

          {game.comment?.trim() && <Note text={game.comment} />}

          {/* Side by side where there is room, as on the web interface; stacked when narrow. */}
          <div className="mb-5 flex flex-col gap-5 lg:flex-row lg:gap-8">
            {game.summary && (
              <Summary
                text={game.summary}
                className="flex-1 text-sm leading-relaxed text-foreground/75"
              />
            )}

            <dl className="grid shrink-0 grid-cols-[auto_1fr] gap-x-6 gap-y-2 text-sm lg:max-w-xs">
              {facts.map(([label, value]) => (
                <div key={label} className="contents">
                  <dt className="text-foreground/45">{label}</dt>
                  <dd className="text-foreground/80">{value}</dd>
                </div>
              ))}
            </dl>
          </div>

          <Tags game={game} onFilter={onClose} />

          {path && (
            <ExecutablePicker
              gameId={game.id}
              installDir={path}
              current={executable}
              className="max-w-2xl"
            />
          )}

          <GameSaves entry={entry} />

          <Media entry={entry} />
        </div>
      </div>
    </div>
  );
}

/** Ratings arrive on a 0 to 100 scale, sometimes with decimals. */
function score(rating: number): string {
  return `${Math.round(rating)} / 100`;
}

const HEADER_BUTTON =
  "flex h-7 w-7 items-center justify-center rounded-lg bg-black/40 text-white/80 backdrop-blur-xs transition-colors hover:bg-black/60 hover:text-white";

function Header({ entry, onClose }: { entry: LibraryEntry; onClose: () => void }) {
  const art = entry.headerUrl ?? entry.coverUrl ?? null;
  const artHash = entry.headerUrl ? entry.game.header?.blurhash : entry.game.cover?.blurhash;
  const navigate = useNavigate();

  return (
    // Without art the band takes the tile's gradient, shorter since there is nothing to show.
    <div
      className={`relative shrink-0 bg-default-200 ${art ? "h-52" : "h-32"}`}
      style={art ? blurhashBackground(artHash) : { background: titleGradient(entry.game.title) }}
    >
      {art && <img src={art} alt="" className="h-full w-full object-cover" />}
      <div className="absolute inset-0 bg-linear-to-t from-content1 via-content1/70 to-transparent" />

      <div className="absolute right-3 top-3 flex gap-1.5">
        {isInstalled(entry) && (
          <button
            type="button"
            aria-label="Game settings"
            title="Game settings"
            // The game's own options live on its Installed row, which opens unfolded for it.
            onClick={() => navigate(`/installed?game=${entry.game.id}`)}
            className={HEADER_BUTTON}
          >
            <Icon name="settings" className="h-3.5 w-3.5" />
          </button>
        )}
        <button type="button" aria-label="Close" onClick={onClose} className={HEADER_BUTTON}>
          <Icon name="close" className="h-3.5 w-3.5" />
        </button>
      </div>

      <h2 className="absolute bottom-3 left-6 right-6 truncate text-xl font-semibold text-foreground">
        {entry.game.title}
      </h2>
    </div>
  );
}

function PrimaryButton({
  entry,
  onClick,
}: {
  entry: LibraryEntry;
  onClick: () => void;
}) {
  const action = primaryAction(entry.state);

  return (
    <Button
      variant="primary"
      size="lg"
      icon={action.icon}
      iconFilled={action.icon === "play"}
      // Where a controller lands on opening the game: what the user came here to do.
      data-nav-entry
      onClick={onClick}
      disabled={action.disabled}
    >
      {action.label}
    </Button>
  );
}

/** As on the Installed row: a game that will not close would otherwise stay Running for good. */
function StopButton({
  gameId,
  onError,
}: {
  gameId: number;
  onError: (message: string | null) => void;
}) {
  const queryClient = useQueryClient();
  const [stopping, setStopping] = useState(false);

  async function stop() {
    setStopping(true);
    onError(null);
    try {
      await backend.stopGame(gameId);
      await queryClient.invalidateQueries({ queryKey: keys.entries });
    } catch (e) {
      onError(messageOf(e));
    } finally {
      setStopping(false);
    }
  }

  return (
    <Button
      variant="destructive"
      size="lg"
      icon="close"
      data-nav-entry
      disabled={stopping}
      onClick={() => void stop()}
    >
      {stopping ? "Stopping…" : "Stop"}
    </Button>
  );
}

/**
 * Series, genres, themes and features, each a filter: pressing one narrows the library to it,
 * the way the same tags do on the web interface.
 */
function Tags({ game, onFilter }: { game: LibraryEntry["game"]; onFilter: () => void }) {
  const { setFacet, setAdvanced } = useLibraryView();

  const groups: [FacetKey, string[]][] = [
    ["series", game.series],
    ["genre", game.genres],
    ["theme", game.themes],
    ["feature", game.features],
  ];
  const tags = groups.flatMap(([key, values]) =>
    values.map((value) => [key, value] as [FacetKey, string]),
  );
  if (tags.length === 0) return null;

  return (
    <div className="mb-5 flex flex-wrap gap-1.5">
      {tags.map(([key, value]) => (
        <button
          key={`${key}:${value}`}
          type="button"
          title={
            key === "series" ? "Show every game in this series" : `Show every game with this ${key}`
          }
          onClick={() => {
            setFacet(key, value);
            // The row the filter lands in, so the user can see and undo what just happened.
            setAdvanced(true);
            onFilter();
          }}
          className="rounded-full bg-default-100 px-2.5 py-0.5 text-[0.6875rem] text-foreground/65 transition-colors hover:bg-primary/15 hover:text-primary"
        >
          {value}
        </button>
      ))}
    </div>
  );
}

/** The admin's note on the game, often how to install it, shown above the summary as on the web. */
function Note({ text }: { text: string }) {
  return (
    <section
      aria-label="Information"
      className="mb-5 rounded-xl border border-default-200 bg-default-100/60 px-4 py-3"
    >
      <h3 className="mb-1.5 flex items-center gap-1.5 text-xs font-semibold text-foreground/80">
        <Icon name="info" className="h-3.5 w-3.5" />
        Information
      </h3>
      <Summary text={text} className="text-sm leading-relaxed text-foreground/75" />
    </section>
  );
}

/** Photos and videos under one heading, as the web interface groups them. */
function Media({ entry }: { entry: LibraryEntry }) {
  const videos = entry.videoUrls ?? [];
  const screenshots = entry.screenshotUrls ?? [];
  if (videos.length === 0 && screenshots.length === 0) return null;

  return (
    <section className="mt-6">
      <h3 className="mb-3 text-xs font-semibold uppercase tracking-wide text-foreground/45">
        Media
      </h3>
      <div className="flex flex-col gap-5">
        <Photos urls={screenshots} title={entry.game.title} />
        <Trailers urls={videos} title={entry.game.title} />
      </div>
    </section>
  );
}

function Photos({ urls, title }: { urls: string[]; title: string }) {
  const strip = useRef<HTMLDivElement>(null);
  const [lightbox, setLightbox] = useState<string | null>(null);

  if (urls.length === 0) return null;

  // Scroll by most of a viewport so the user keeps a visual anchor.
  const scrollBy = (direction: 1 | -1) => {
    const el = strip.current;
    if (!el) return;
    el.scrollBy({ left: direction * el.clientWidth * 0.8, behavior: "smooth" });
  };

  return (
    <section>
      <div className="mb-2 flex items-center justify-between">
        <h4 className="text-[0.6875rem] font-semibold uppercase tracking-wide text-foreground/40">
          Photos
          <span className="ml-2 font-normal normal-case tracking-normal text-foreground/30">
            {urls.length}
          </span>
        </h4>
        <div className="flex gap-1">
          <ScrollButton label="Scroll left" onClick={() => scrollBy(-1)} flip />
          <ScrollButton label="Scroll right" onClick={() => scrollBy(1)} />
        </div>
      </div>

      <div
        ref={strip}
        tabIndex={0}
        role="group"
        aria-label={`${title} photos`}
        onKeyDown={(e) => {
          if (e.key === "ArrowRight") scrollBy(1);
          if (e.key === "ArrowLeft") scrollBy(-1);
        }}
        className="flex gap-2 overflow-x-auto pb-2 focus:outline-hidden focus-visible:ring-2 focus-visible:ring-primary/40"
      >
        {urls.map((url) => (
          <button
            key={url}
            type="button"
            onClick={() => setLightbox(url)}
            className="shrink-0 overflow-hidden rounded-lg border border-default-200 transition-transform hover:scale-[1.02]"
          >
            <img
              src={url}
              alt={`${title} photo`}
              loading="lazy"
              className="h-44 w-auto object-cover"
            />
          </button>
        ))}
      </div>

      {lightbox && <Lightbox url={lightbox} onClose={() => setLightbox(null)} />}
    </section>
  );
}

/** One photo filling the window. On the dismiss stack, so B closes the photo and not the game. */
function Lightbox({ url, onClose }: { url: string; onClose: () => void }) {
  useDismissOnEscape(onClose);
  const scope = useRef<HTMLDivElement>(null);
  usePadScope(scope);

  return (
    <div
      ref={scope}
      data-nav-scope
      className="fixed inset-0 z-50 flex items-center justify-center bg-black/85 p-8"
      role="dialog"
      aria-modal="true"
      aria-label="Photo"
      onClick={onClose}
    >
      <img src={url} alt="" className="max-h-full max-w-full rounded-lg object-contain" />
    </div>
  );
}

function ScrollButton({
  label,
  onClick,
  flip,
}: {
  label: string;
  onClick: () => void;
  flip?: boolean;
}) {
  return (
    <button
      type="button"
      aria-label={label}
      onClick={onClick}
      className="flex h-6 w-6 items-center justify-center rounded-md border border-default-200 text-foreground/50 transition-colors hover:bg-default-100 hover:text-foreground"
    >
      <Icon name="chevron" className={`h-3.5 w-3.5 ${flip ? "rotate-180" : ""}`} />
    </button>
  );
}

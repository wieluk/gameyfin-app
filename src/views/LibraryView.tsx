import { useMemo, useRef, useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { ContinuePlaying } from "@/components/ContinuePlaying";
import { CollectionActions } from "@/components/CollectionActions";
import { ConfirmDialog } from "@/components/ConfirmDialog";
import { useCollections } from "@/lib/collections";
import { GameCard } from "@/components/GameCard";
import { GameDetail } from "@/components/GameDetail";
import { InstallDialog } from "@/components/InstallDialog";
import { usePreloaded } from "@/lib/usePreloaded";
import { Icon } from "@/components/Icon";
import { Button, IconButton, Select, Switch, TextInput, ViewHeader } from "@/components/ui";
import { isInstalled, isLocal, needsChooser, primaryAction } from "@/lib/actions";
import {
  FACET_KEYS,
  FACET_LABELS,
  FACET_VALUES,
  matchesFacets,
  ratingOf,
} from "@/lib/facets";
import { backend } from "@/lib/backend";
import { messageOf } from "@/lib/errors";
import { RootChooser, useLibraryRoots } from "@/components/RootChooser";
import {
  CARD_SIZES,
  useLibraryView,
  type CardSize,
  type FacetKey,
  type SortKey,
} from "@/state/libraryView";
import type { LibraryEntry } from "@/types";
import { useEntries, useStatus } from "@/lib/queries";
import { useStableCallback } from "@/lib/useStableCallback";
import { useCouch } from "@/state/couch";
import { useRescanOnOpen } from "@/lib/rescan";
import { SORT_KEYS, SORT_LABELS, directionLabel, sortEntries } from "@/lib/sort";
import { PANEL_BODY } from "@/lib/ui";


/** The grid's minimum column widths in styles.css. A column never reaches twice its minimum,
 * which bounds how large a cover is drawn. */
const CARD_MIN_WIDTH: Record<"desk" | "couch", Record<CardSize, number>> = {
  desk: { small: 118, medium: 160, large: 230 },
  couch: { small: 200, medium: 260, large: 330 },
};

export function LibraryView() {
  // In a store so the view survives switching tabs and restarting.
  const {
    search,
    sort,
    direction,
    libraryId,
    installedOnly,
    cardSize,
    setSearch,
    setSort,
    toggleDirection,
    setLibraryId,
    setInstalledOnly,
    setCardSize,
    advanced,
    toggleAdvanced,
    minRating,
    setMinRating,
    facets,
    setFacet,
    resetFilters,
  } = useLibraryView();
  const [selected, setSelected] = useState<LibraryEntry | null>(null);
  // Inspecting the download first, so the dialog opens complete.
  const install = usePreloaded((entry: LibraryEntry) => backend.installOptions(entry.game.id));
  const [actionError, setActionError] = useState<string | null>(null);
  // Set when a download needs a destination chosen; null the rest of the time.
  const [choosingRoot, setChoosingRoot] = useState<LibraryEntry | null>(null);
  const roots = useLibraryRoots();

  // As in Downloads and Installed: reflect changes made outside the app.
  useRescanOnOpen();

  const couch = useCouch((state) => state.couch);
  const coverSizes = `${2 * CARD_MIN_WIDTH[couch ? "couch" : "desk"][cardSize]}px`;

  const entries = useEntries();
  const collections = useCollections();
  const { ids, filter, setFilter } = collections;
  const [removing, setRemoving] = useState(false);
  const favorite = useStableCallback((entry: LibraryEntry) => void collections.toggle(entry));
  const offline = Boolean(useStatus().data?.offline);
  const libraries = useQuery({ queryKey: ["libraries"], queryFn: () => backend.listLibraries() });

  async function handlePrimaryAction(entry: LibraryEntry) {
    // Extracting and installing involve a choice; downloading and playing do not.
    if (needsChooser(entry.state)) {
      setActionError(null);
      try {
        await install.open(entry);
      } catch (e) {
        setActionError(messageOf(e));
      }
      return;
    }
    const action = primaryAction(entry.state);
    if (action.disabled) return;

    // Starting a download needs a destination, but only when there is more than one folder.
    if (entry.state.kind === "not-installed" && (roots.data?.length ?? 0) > 1) {
      setChoosingRoot(entry);
      return;
    }

    setActionError(null);
    try {
      await action.run(entry.game.id);
    } catch (e) {
      setActionError(messageOf(e));
    }
  }

  const onPrimaryAction = useStableCallback((entry: LibraryEntry) => void handlePrimaryAction(entry));

  async function downloadTo(entry: LibraryEntry, root: string) {
    setChoosingRoot(null);
    setActionError(null);
    try {
      await backend.startDownload(entry.game.id, root);
    } catch (e) {
      setActionError(messageOf(e));
    }
  }

  const visible = useMemo(() => {
    const all = entries.data ?? [];
    const needle = search.trim().toLowerCase();
    const filtered = all.filter((e) => {
      // The catalogue is served from the offline mirror while the server is unreachable,
      // so without this the list offers games that cannot be downloaded right now.
      if (ids && !ids.has(e.game.id)) return false;
      if (offline && !isLocal(e)) return false;
      if (libraryId !== null && e.game.libraryId !== libraryId) return false;
      if (installedOnly && !isInstalled(e)) return false;
      if (!matchesFacets(e, facets)) return false;
      if (minRating !== null && (ratingOf(e.game) ?? -1) < minRating) return false;
      if (!needle) return true;
      return (
        e.game.title.toLowerCase().includes(needle) ||
        e.game.genres.some((g) => g.toLowerCase().includes(needle))
      );
    });
    return sortEntries(filtered, sort, direction);
  }, [
    entries.data,
    ids,
    search,
    sort,
    direction,
    libraryId,
    installedOnly,
    facets,
    minRating,
    offline,
  ]);

  // Progress replaces entries without changing a game or where it lives, so the options key on those alone.
  const scope = useMemo(
    () => (entries.data ?? []).map((e) => `${e.game.id}:${isLocal(e) ? 1 : 0}${isInstalled(e) ? 1 : 0}`).join(),
    [entries.data],
  );
  const games = useSameItems((entries.data ?? []).map((e) => e.game));

  // Built from the current library, and narrowed by the other filters, so no option ever matches nothing.
  const options = useMemo(() => {
    const all = entries.data ?? [];
    const inScope = all.filter(
      (e) =>
        (!offline || isLocal(e)) &&
        (libraryId === null || e.game.libraryId === libraryId) &&
        (!installedOnly || isInstalled(e)),
    );
    // Each list ignores its own filter, so choosing a value never empties the box it
    // came from, and respects the others, so no option is offered that matches nothing.
    const collect = (key: FacetKey) => {
      const matching = inScope.filter((e) => matchesFacets(e, facets, key));
      return [...new Set(matching.flatMap((e) => FACET_VALUES[key](e.game)))].sort((a, b) =>
        a.localeCompare(b),
      );
    };
    return Object.fromEntries(FACET_KEYS.map((key) => [key, collect(key)])) as Record<
      FacetKey,
      string[]
    >;
    // `entries.data` is read through `scope` and `games`, which change whenever the options could.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [scope, games, libraryId, installedOnly, facets, offline]);

  const hiddenOffline = useMemo(
    () => (offline ? (entries.data ?? []).filter((e) => !isLocal(e)).length : 0),
    [entries.data, offline],
  );

  // Shown on the Filters button, so a closed row never narrows the list unannounced.
  const activeFacets =
    Object.values(facets).filter(Boolean).length + (minRating === null ? 0 : 1);
  const filterCount = activeFacets + Number(installedOnly) + Number(libraryId !== null);
  const filtered =
    search.trim() !== "" || libraryId !== null || installedOnly || activeFacets > 0;

  return (
    <div className="library-panel flex min-h-0 flex-1 flex-col">
      {/* Without it a failed list reads as an empty library. */}
      <ViewHeader help="library" error={entries.error ? messageOf(entries.error) : null}>
        <div className="library-toolbar flex w-full flex-wrap items-center gap-3" data-expanded={advanced}>
          <TextInput
            icon="search"
            value={search}
            onChange={(e) => setSearch(e.target.value)}
            placeholder="Search your library"
            className="flex-1"
          />

          <Button
            onClick={toggleAdvanced}
            // Lit while any of its filters apply; whether the row is open is aria-expanded's to say.
            pressed={advanced || filterCount > 0}
            aria-pressed={undefined}
            aria-expanded={advanced}
            title="Filter games and change the library view"
            icon="filter"
          >
            Filters
            {filterCount > 0 && <span className="tabular-nums">({filterCount})</span>}
          </Button>

          {/* Always there, so its place never shifts; greyed out while nothing is narrowed. */}
          <IconButton
            icon="reset"
            label="Reset filters"
            bordered
            onClick={() => {resetFilters(); setFilter("");}}
            disabled={!filtered && !filter}
          />

          {/* A pill rather than another boxed select, so ordering does not read as a filter. */}
          <div
            role="group"
            aria-label="Sort"
            className="flex shrink-0 items-center rounded-full border border-default-200 text-xs text-foreground/50"
          >
            <Icon name="sort" className="ml-3 h-3.5 w-3.5 shrink-0" />
            <span className="sort-caption pl-1.5">Sort</span>
            <select
              value={sort}
              onChange={(e) => setSort(e.target.value as SortKey)}
              aria-label="Sort by"
              className="cursor-pointer appearance-none bg-transparent py-1.5 pl-1.5 pr-2.5 text-xs font-medium text-foreground outline-hidden focus-visible:underline"
            >
              {SORT_KEYS.map((key) => (
                <option key={key} value={key}>
                  {SORT_LABELS[key]}
                </option>
              ))}
            </select>
            <button
              type="button"
              onClick={toggleDirection}
              title={`Reverse the order (${directionLabel(sort, direction)})`}
              aria-label={`Reverse the order (${directionLabel(sort, direction)})`}
              className="flex items-center gap-1 self-stretch rounded-r-full border-l border-default-200 pl-2 pr-3 font-medium text-foreground/70 transition-colors hover:bg-default-100"
            >
              <Icon
                name="chevron"
                className={`h-3.5 w-3.5 transition-transform ${
                  direction === "asc" ? "-rotate-90" : "rotate-90"
                }`}
              />
              {/* Spelled out, since "ascending" means something different for a title and a date. */}
              <span className="sort-caption whitespace-nowrap">{directionLabel(sort, direction)}</span>
            </button>
          </div>
          <div className="library-options">
            <Select
              aria-label="Library"
              active={libraryId !== null}
              className="max-w-40"
              value={libraryId ?? ""}
              onChange={(e) => setLibraryId(e.target.value === "" ? null : Number(e.target.value))}
            >
              <option value="">All libraries</option>
              {(libraries.data ?? []).map((l) => (
                <option key={l.id} value={l.id}>{l.name}</option>
              ))}
            </Select>

            <Switch label="Installed only" checked={installedOnly} onChange={setInstalledOnly} />

            <CardSizes value={cardSize} onChange={setCardSize} />
          </div>
        </div>
      </ViewHeader>

      {advanced && (
        <div className="flex max-h-[28vh] shrink-0 flex-wrap items-center gap-2 overflow-y-auto border-b-2 border-default-200 bg-content1/40 px-6 py-3 dark:border-default-200/60">
          {FACET_KEYS.map((key) => (
            <Facet
              key={key}
              label={FACET_LABELS[key]}
              value={facets[key]}
              options={options[key]}
              onChange={(value) => setFacet(key, value)}
            />
          ))}

          <Select
            aria-label="Rating"
            active={minRating !== null}
            value={minRating ?? ""}
            onChange={(e) => setMinRating(e.target.value === "" ? null : Number(e.target.value))}
          >
            <option value="">Any rating</option>
            {[90, 80, 70, 60, 50].map((score) => (
              <option key={score} value={score}>
                {score} or higher
              </option>
            ))}
          </Select>
        </div>
      )}

      <div className={PANEL_BODY}>
        {!filtered && !filter && <ContinuePlaying entries={visible} onPlay={onPrimaryAction} />}
        <div className="collection-bar mb-4 flex flex-wrap items-center gap-2">
          <Button pressed={!filter} onClick={() => setFilter("")}>All games</Button>
          <Button icon="heart" iconFilled={filter === "favorites"} pressed={filter === "favorites"}
            onClick={() => setFilter(filter === "favorites" ? "" : "favorites")}>Favorites</Button>
          <Select aria-label="Collection" className="max-w-56" active={!!collections.selected}
            value={collections.selected?.id ?? ""} onChange={e => setFilter(e.target.value)}>
            <option value="">Collections</option>
            {collections.lists.map(c => <option key={c.id} value={c.id}>{c.name}{c.kind === "LOCAL" ? " (this PC)" : ""}</option>)}
          </Select>
          {collections.selected?.kind === "LOCAL" && <Button variant="ghost" onClick={() => setRemoving(true)}>Delete collection</Button>}
          <span className="ml-auto text-xs text-foreground/65">{visible.length} {visible.length === 1 ? "game" : "games"}</span>
        </div>
        {removing && collections.selected && <ConfirmDialog title={`Delete ${collections.selected.name}?`}
          body="The games stay in your library." confirmLabel="Delete collection" onCancel={() => setRemoving(false)}
          onConfirm={() => { if (collections.selected) collections.removeLocal(collections.selected); setRemoving(false); }} />}
        {collections.action.error && !selected && <p role="alert" className="mb-3 text-xs text-danger">{collections.action.error}</p>}
        {entries.isLoading || (!!filter && collections.loading) ? (
          <SkeletonGrid />
        ) : collections.unavailable ? (
          <p className="py-8 text-center text-sm text-foreground/70">Reconnect to load this collection.</p>
        ) : filter && !visible.length ? (
          <p className="py-8 text-center text-sm text-foreground/70">{filter === "favorites" ? "Use the heart on a game to add it to Favorites." : "No matching games. Open a game and choose Collections to add it."}</p>
        ) : visible.length === 0 ? (
          <EmptyState search={search} hiddenOffline={hiddenOffline} />
        ) : (
          <div data-library-grid data-nav-entry data-card-size={cardSize} className="grid gap-5">
            {visible.map((entry) => (
              <GameCard
                key={entry.game.id}
                entry={entry}
                coverSizes={coverSizes}
                favorite={collections.favorites.has(entry.game.id)}
                onFavorite={favorite}
                onPrimaryAction={onPrimaryAction}
                onOpen={setSelected}
              />
            ))}
          </div>
        )}
      </div>

      {actionError && (
        <div className="pointer-events-none fixed inset-x-0 bottom-4 flex justify-center px-6">
          <p
            role="alert"
            className="pointer-events-auto max-w-xl rounded-lg border border-danger/30 bg-danger/95 px-4 py-2 text-xs text-white shadow-lg"
            onClick={() => setActionError(null)}
          >
            {actionError}
          </p>
        </div>
      )}

      {install.opened && (
        <InstallDialog
          entry={install.opened.target}
          plan={install.opened.data}
          onClose={install.close}
        />
      )}

      {choosingRoot && (
        <RootChooser
          title={choosingRoot.game.title}
          requiredBytes={choosingRoot.game.metadata.fileSize || undefined}
          onChoose={(root) => void downloadTo(choosingRoot, root)}
          onCancel={() => setChoosingRoot(null)}
        />
      )}

      {selected && (
        <GameDetail
          // Re-read from every entry, not the filtered list: installing a game from its
          // dialog changes its state, and the "not installed" filter would drop it here.
          entry={(entries.data ?? []).find((e) => e.game.id === selected.game.id) ?? selected}
          onClose={() => setSelected(null)}
          onPrimaryAction={handlePrimaryAction}
        >
          <CollectionActions entry={selected} library={collections} />
        </GameDetail>
      )}
    </div>
  );
}



/** How large the covers are, drawn as three squares: the tiles are art, not text. */
function CardSizes({
  value,
  onChange,
}: {
  value: CardSize;
  onChange: (size: CardSize) => void;
}) {
  const square: Record<CardSize, string> = {
    small: "h-2 w-2",
    medium: "h-3 w-3",
    large: "h-4 w-4",
  };
  const label: Record<CardSize, string> = {
    small: "Small covers",
    medium: "Medium covers",
    large: "Large covers",
  };

  return (
    <div
      role="group"
      aria-label="Cover size"
      className="ml-auto flex shrink-0 items-center gap-0.5 rounded-full border border-default-200 px-1.5 py-0.5"
    >
      {CARD_SIZES.map((size) => (
        <button
          key={size}
          type="button"
          onClick={() => onChange(size)}
          title={label[size]}
          aria-label={label[size]}
          aria-pressed={value === size}
          className={`flex h-6 w-6 items-center justify-center rounded-full transition-colors ${
            value === size ? "text-primary" : "text-foreground/40 hover:text-foreground"
          }`}
        >
          <span className={`${square[size]} rounded-[0.1875rem] border-2 border-current`} />
        </button>
      ))}
    </div>
  );
}

/** One of the value filters. Hidden when there is nothing to choose from. */
function Facet({
  label,
  value,
  options,
  onChange,
}: {
  label: string;
  value: string | null;
  options: string[];
  onChange: (value: string | null) => void;
}) {
  // The current selection is kept even if nothing matches, so it can always be undone.
  if (options.length === 0 && !value) return null;

  return (
    <Select
      value={value ?? ""}
      onChange={(e) => onChange(e.target.value === "" ? null : e.target.value)}
      aria-label={label}
      active={Boolean(value)}
      className="max-w-48"
    >
      <option value="">{label}</option>
      {value && !options.includes(value) && <option value={value}>{value}</option>}
      {options.map((option) => (
        <option key={option} value={option}>
          {option}
        </option>
      ))}
    </Select>
  );
}

function SkeletonGrid() {
  return (
    <div data-library-grid className="grid gap-5">
      {Array.from({ length: 12 }).map((_, i) => (
        <div key={i} className="flex flex-col gap-2">
          <div className="aspect-2/3 animate-pulse rounded-xl bg-default-200" />
          <div className="h-3 w-3/4 animate-pulse rounded-sm bg-default-200" />
        </div>
      ))}
    </div>
  );
}

function EmptyState({ search, hiddenOffline }: { search: string; hiddenOffline: number }) {
  // An empty library while offline is not an empty library, and saying so stops it looking
  // like the catalogue was lost.
  const offlineNote =
    hiddenOffline > 0
      ? search
        ? "Games only on your server are not searched while it is unreachable."
        : `${hiddenOffline} ${hiddenOffline === 1 ? "game is" : "games are"} on your server, which is unreachable right now.`
      : null;

  return (
    <div className="flex h-full flex-col items-center justify-center gap-2 text-center">
      <Icon name={hiddenOffline > 0 ? "offline" : "library"} className="h-10 w-10 text-foreground/25" />
      <p className="text-sm text-foreground/60">
        {search
          ? `Nothing matches "${search}"`
          : hiddenOffline > 0
            ? "Nothing is installed on this PC yet"
            : "This library is empty"}
      </p>
      {offlineNote && <p className="text-xs text-foreground/40">{offlineNote}</p>}
    </div>
  );
}

/** The previous array while every item is the same object, so a memo keyed on it outlives a progress patch. */
function useSameItems<T>(items: T[]): T[] {
  const previous = useRef(items);
  const same =
    previous.current.length === items.length && previous.current.every((item, i) => item === items[i]);
  if (!same) previous.current = items;
  return previous.current;
}

import { readStored, writeStored } from "@/lib/storage";
import { create } from "zustand";

/** How the library is being viewed. In a persisted store so it survives tab changes and restarts. */

export type SortKey =
  | "title"
  | "added"
  | "updated"
  | "release"
  | "rating"
  | "recent"
  | "playtime"
  | "size";
export type SortDirection = "asc" | "desc";
/** How large the covers in the grid are. */
export type CardSize = "small" | "medium" | "large";
export const CARD_SIZES: CardSize[] = ["small", "medium", "large"];

/** A filter on one of the game's list-valued fields. Null means "any". */
export interface FacetFilters {
  genre: string | null;
  series: string | null;
  developer: string | null;
  publisher: string | null;
  theme: string | null;
  feature: string | null;
  perspective: string | null;
  keyword: string | null;
  platform: string | null;
}

export type FacetKey = keyof FacetFilters;

export const NO_FACETS: FacetFilters = {
  genre: null,
  series: null,
  developer: null,
  publisher: null,
  theme: null,
  feature: null,
  perspective: null,
  keyword: null,
  platform: null,
};

/** What is remembered across restarts. */
interface SavedView {
  sort: SortKey;
  direction: SortDirection;
  libraryId: number | null;
  installedOnly: boolean;
  cardSize: CardSize;
  facets: FacetFilters;
  /** Whether the second row of filters is open. */
  advanced: boolean;
  /** Lowest score to show, out of 100. Null means any, including unrated. */
  minRating: number | null;
}

interface LibraryView extends SavedView {
  /** Not remembered: a library still filtered after a restart looks like games went missing. */
  search: string;
  setSearch: (search: string) => void;
  setInstalledOnly: (installedOnly: boolean) => void;
  setCardSize: (size: CardSize) => void;
  setSort: (sort: SortKey) => void;
  setDirection: (direction: SortDirection) => void;
  toggleDirection: () => void;
  setLibraryId: (libraryId: number | null) => void;
  setFacet: (facet: FacetKey, value: string | null) => void;
  /** Every filter back to showing the whole library. Sorting is left as it is. */
  resetFilters: () => void;
  toggleAdvanced: () => void;
  setAdvanced: (advanced: boolean) => void;
  setMinRating: (rating: number | null) => void;
}

const STORAGE_KEY = "gameyfin.library-view";

const DEFAULTS: SavedView = {
  sort: "title",
  direction: "asc",
  libraryId: null,
  installedOnly: false,
  cardSize: "medium",
  facets: NO_FACETS,
  advanced: false,
  minRating: null,
};

/** Just the remembered fields of a view, with the default for any that is missing. */
function savedPart(view: Partial<SavedView>): SavedView {
  const names = Object.keys(DEFAULTS) as Array<keyof SavedView>;
  return Object.fromEntries(names.map((name) => [name, view[name] ?? DEFAULTS[name]])) as unknown as SavedView;
}

function load(): SavedView {
  // The legacy `presence` filter: only its "installed" value maps onto the checkbox.
  const { presence, ...stored } = readStored<Partial<SavedView> & { presence?: string }>(STORAGE_KEY, {});
  return savedPart({
    installedOnly: presence === "installed",
    ...stored,
    facets: { ...NO_FACETS, ...stored.facets },
  });
}

export const useLibraryView = create<LibraryView>((set, get) => {
  /** Apply a change and remember the whole view, so a new field cannot be left unsaved. */
  function change(changed: Partial<SavedView>) {
    writeStored(STORAGE_KEY, savedPart({ ...get(), ...changed }));
    set(changed);
  }

  return {
    ...load(),
    search: "",

    setSearch: (search) => set({ search }),
    setInstalledOnly: (installedOnly) => change({ installedOnly }),
    setCardSize: (cardSize) => change({ cardSize }),
    setSort: (sort) => change({ sort }),
    setDirection: (direction) => change({ direction }),
    toggleDirection: () => change({ direction: get().direction === "asc" ? "desc" : "asc" }),
    setLibraryId: (libraryId) => change({ libraryId }),
    setFacet: (facet, value) => change({ facets: { ...get().facets, [facet]: value } }),
    resetFilters: () => {
      set({ search: "" });
      change({ libraryId: null, installedOnly: false, facets: NO_FACETS, minRating: null });
    },
    setMinRating: (minRating) => change({ minRating }),
    toggleAdvanced: () => change({ advanced: !get().advanced }),
    setAdvanced: (advanced) => change({ advanced }),
  };
});

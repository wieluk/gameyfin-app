import { beforeEach, describe, expect, it } from "vitest";

import { readLocalLists } from "./collections";
import type { Collection } from "@/bindings/Collection";

const KEY = "gameyfin.collections.0";
const OLD = `gameyfin.collections.${JSON.stringify(["http://lan", "sam"])}`;
const list = (id: number, gameIds: number[]): Collection => ({
  id, name: id ? `List ${id}` : "Favorites", gameIds, kind: id ? "LOCAL" : "FAVOURITES", ownerName: null, smartEnabled: false,
});
const read = () => readLocalLists(KEY, "http://lan", "sam");

describe("readLocalLists", () => {
  beforeEach(() => localStorage.clear());

  it("brings over the lists kept under the server's address", () => {
    localStorage.setItem(OLD, JSON.stringify([list(0, [1]), list(-5, [2])]));
    expect(read()).toEqual([list(0, [1]), list(-5, [2])]);
    expect(localStorage.getItem(OLD)).toBeNull();
    expect(read()).toHaveLength(2);
  });

  it("joins them with lists made since, without losing either", () => {
    localStorage.setItem(KEY, JSON.stringify([list(0, [3]), list(-9, [4])]));
    localStorage.setItem(OLD, JSON.stringify([list(0, [1, 3]), list(-5, [2])]));
    expect(read()).toEqual([list(0, [3, 1]), list(-9, [4]), list(-5, [2])]);
  });

  it("leaves another account's lists alone", () => {
    localStorage.setItem(OLD, JSON.stringify([list(-5, [2])]));
    expect(readLocalLists("gameyfin.collections.1", "http://lan", "alex")).toEqual([]);
    expect(localStorage.getItem(OLD)).not.toBeNull();
  });
});

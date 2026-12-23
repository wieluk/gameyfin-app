import { useEffect } from "react";

import { backend } from "./backend";

/** Adopts what is on disk when a view opens. The Rescan button reports failures. */
export function useRescanOnOpen() {
  useEffect(() => {
    void backend.rescanLibrary().catch(() => {});
    // Deliberately once per mount rather than on every render.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);
}

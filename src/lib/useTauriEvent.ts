/** Subscribe to a backend event while a component is mounted. */

import { useEffect, useRef } from "react";

import { isMockBackend } from "@/lib/backend";

export function useTauriEvent<T>(
  event: string,
  handler: (payload: T) => void,
  { enabled = true, onListening }: { enabled?: boolean; onListening?: () => void } = {},
): void {
  // Through a ref so a handler redefined on every render does not resubscribe.
  const latest = useRef({ handler, onListening });
  latest.current = { handler, onListening };

  useEffect(() => {
    if (isMockBackend || !enabled) return;
    let stop: (() => void) | undefined;
    let cancelled = false;

    void (async () => {
      const { listen } = await import("@tauri-apps/api/event");
      const unlisten = await listen<T>(event, (e) => latest.current.handler(e.payload));
      // Listening is async, so the component may be gone by now.
      if (cancelled) return unlisten();
      stop = unlisten;
      latest.current.onListening?.();
    })();

    return () => {
      cancelled = true;
      stop?.();
    };
  }, [event, enabled]);
}

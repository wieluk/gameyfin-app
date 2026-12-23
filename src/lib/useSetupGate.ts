import { useCallback, useEffect, useMemo, useState } from "react";

/** When the first-run wizard shows. Once started it stays until Finish. */
type Mode = "idle" | "open" | "dismissed";

export function useSetupGate(needsSetup: boolean) {
  const [mode, setMode] = useState<Mode>(needsSetup ? "open" : "idle");
  // Until a step is answered, a session that comes back takes the wizard away.
  const [engaged, setEngaged] = useState(false);

  useEffect(() => {
    setMode((current) => {
      if (needsSetup) return current === "dismissed" ? current : "open";
      if (current === "open" && engaged) return current;
      return "idle";
    });
  }, [needsSetup, engaged]);

  const engage = useCallback(() => setEngaged(true), []);
  const close = useCallback(() => {
    setEngaged(false);
    // Not "idle": the stale status would reopen the wizard as it closes.
    setMode("dismissed");
  }, []);

  return useMemo(
    () => ({ open: mode === "open", engage, close }),
    [mode, engage, close],
  );
}

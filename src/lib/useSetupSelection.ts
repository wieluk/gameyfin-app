import { useState } from "react";

import type { SetupProgram } from "@/bindings/SetupProgram";
import { arranged, defaultSelection, runOrder, toggled } from "./setups";

/** Which of a game's setup programs to run, in what order and how loudly. */
export function useSetupSelection(planned: SetupProgram[]) {
  // Both null until touched, so the plan's own order and recommendation stand.
  const [order, setOrder] = useState<string[] | null>(null);
  const [picked, setPicked] = useState<string[] | null>(null);
  // Off until asked for: a wizard shows what it installs and where.
  const [silent, setSilent] = useState(false);

  const setups = arranged(planned, order);
  const selected = picked ?? defaultSelection(setups);
  return {
    setups,
    selected,
    /** What to run, in order. */
    paths: runOrder(setups, selected),
    recognised: setups.filter((setup) => setup.matched).length,
    canBeSilent: setups.some((setup) => setup.silent),
    silent,
    setSilent,
    reset: () => setPicked(null),
    installLabel: selected.length > 1 ? `Install ${selected.length} setups` : "Install",
    /** For `SetupPicker`. */
    picker: {
      setups,
      selected,
      onToggle: (path: string, on: boolean) => setPicked(toggled(setups, selected, path, on)),
      onOrder: setOrder,
    },
  };
}

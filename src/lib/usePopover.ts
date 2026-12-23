import { useEffect, useRef } from "react";

import { useDismissOnEscape } from "./useDismiss";
import { usePadScope } from "./usePadScope";

/** A panel under its button: takes controller focus, and closes on Escape or a click elsewhere. */
export function usePopover(onClose: () => void) {
  const panel = useRef<HTMLDivElement>(null);
  usePadScope(panel);
  useDismissOnEscape(onClose);

  useEffect(() => {
    // The button shares the panel's parent, and toggles the panel itself.
    function outside(event: MouseEvent) {
      const holder = panel.current?.parentElement;
      if (holder && !holder.contains(event.target as Node)) onClose();
    }
    document.addEventListener("mousedown", outside);
    return () => document.removeEventListener("mousedown", outside);
  }, [onClose]);

  return panel;
}

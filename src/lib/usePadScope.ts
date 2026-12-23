/** A dialog's part in controller navigation: focus moves in as it opens and back out as it closes. */

import { useEffect, type RefObject } from "react";

import { enterScope, focusForPad, focusInto, padIsDriving } from "./gamepad";

/** Keeps directions in the dialog and moves focus to it, then back to its opener. */
export function usePadScope(ref: RefObject<HTMLElement | null>) {
  useEffect(() => {
    const root = ref.current;
    if (!root) return;
    const opener = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    const leave = enterScope(root);
    if (padIsDriving()) focusInto(root);

    return () => {
      leave();
      if (!padIsDriving() || !opener?.isConnected) return;
      // Only when the focus went with the dialog, not when something else has taken it.
      const active = document.activeElement;
      if (!active || active === document.body || root.contains(active)) focusForPad(opener);
    };
    // The element is fixed for the dialog's life.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);
}

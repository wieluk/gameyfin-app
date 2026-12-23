/** Binds controller events to the interface, once, so no view needs to know a controller exists. */

import { useEffect } from "react";
import { useLocation, useNavigate } from "react-router-dom";
import { useQueryClient } from "@tanstack/react-query";

import type { AxisEvent } from "@/bindings/AxisEvent";
import type { ButtonEvent } from "@/bindings/ButtonEvent";
import type { ConnectionEvent } from "@/bindings/ConnectionEvent";
import { backend } from "@/lib/backend";
import {
  activateFocused,
  cancelHold,
  clearPadFocus,
  completeHold,
  goBack,
  moveFocus,
  nextTab,
  scrollByStick,
  scrollPage,
  settleAfterNavigation,
  startHold,
} from "@/lib/gamepad";
import { useAppSettings } from "@/lib/queries";
import { useTauriEvent } from "@/lib/useTauriEvent";
import { useCouch } from "@/state/couch";

export function useGamepad() {
  const navigate = useNavigate();
  const { pathname } = useLocation();
  const queryClient = useQueryClient();
  const couchAuto = useAppSettings().data?.couchModeAuto ?? true;
  const { setConnected, setCouch, toggleHelp, closeHelp, setPicking } = useCouch();

  // The controller ring is an explicit flag, so the mouse has to take it back.
  useEffect(() => {
    document.addEventListener("pointerdown", clearPadFocus);
    return () => document.removeEventListener("pointerdown", clearPadFocus);
  }, []);

  useTauriEvent<ButtonEvent>("gamepad-button", handleButton);
  useTauriEvent<AxisEvent>("gamepad-axis", scrollByStick);
  useTauriEvent<ConnectionEvent>("gamepad-connection", applyConnection, {
    // A pad found at startup is announced before anyone listens: ask for it.
    onListening: () => void backend.gamepadConnection().then(applyConnection, () => {}),
  });

  function applyConnection({ connected, name }: ConnectionEvent) {
    const arriving = connected && !useCouch.getState().connected;
    setConnected(connected, name);
    // Only a pad arriving: switching to another would undo the user turning the layout off.
    if (arriving && couchAuto) setCouch(true);
  }

  /** Switch tabs, then put the focus somewhere on the new one once it has drawn. */
  function switchTab(step: 1 | -1) {
    cancelHold();
    navigate(nextTab(pathname, step));
    requestAnimationFrame(() => requestAnimationFrame(settleAfterNavigation));
  }

  function handleButton({ button, phase }: ButtonEvent) {
    // Only X reports holding and letting go; everything else acts on the press alone.
    if (button === "west") {
      if (phase === "press") startHold();
      else if (phase === "hold") completeHold();
      else cancelHold();
      return;
    }
    // Directions and triggers repeat while held.
    switch (button) {
      case "up":
      case "down":
      case "left":
      case "right":
        if (phase === "press" || phase === "repeat") moveFocus(button, phase === "repeat");
        return;
      case "left-trigger":
        return scrollPage(-1);
      case "right-trigger":
        return scrollPage(1);
    }

    // The rest must not: one press should not start a download or a game twice.
    if (phase !== "press") return;
    switch (button) {
      case "south": {
        const result = activateFocused();
        if (result instanceof HTMLSelectElement) setPicking(result);
        return;
      }
      case "east":
        // The overlay is the topmost thing when it is open, so B closes that first.
        if (useCouch.getState().helpOpen) closeHelp();
        else goBack();
        return;
      case "north":
        void queryClient.invalidateQueries();
        return;
      case "left-bumper":
        return switchTab(-1);
      case "right-bumper":
        return switchTab(1);
      case "start":
        return toggleHelp();
    }
  }
}

/**
 * Binding controller events to the interface, mounted once. What a button does is decided from
 * what is on screen, so no view needs to know a controller exists.
 */

import { useEffect, useRef } from "react";
import { useLocation, useNavigate } from "react-router-dom";
import { useQueryClient } from "@tanstack/react-query";

import type { AxisEvent } from "@/bindings/AxisEvent";
import type { ButtonEvent } from "@/bindings/ButtonEvent";
import type { ConnectionEvent } from "@/bindings/ConnectionEvent";
import { backend, isMockBackend } from "@/lib/backend";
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
import { useCouch } from "@/state/couch";

export function useGamepad() {
  const navigate = useNavigate();
  const location = useLocation();
  const queryClient = useQueryClient();
  const settings = useAppSettings();
  const { setConnected, setCouch, toggleHelp, closeHelp, setPicking } = useCouch();

  const couchAuto = settings.data?.couchModeAuto ?? true;

  // Read through a ref so listeners stay mounted; re-subscribing on nav would drop presses.
  const context = useRef({ pathname: location.pathname, couchAuto });
  context.current = { pathname: location.pathname, couchAuto };

  // The controller ring is drawn from an explicit flag, so something has to take it back
  // when the user reaches for the mouse.
  useEffect(() => {
    document.addEventListener("pointerdown", clearPadFocus);
    return () => document.removeEventListener("pointerdown", clearPadFocus);
  }, []);

  useEffect(() => {
    if (isMockBackend) return;
    let cancelled = false;
    const unlisteners: Array<() => void> = [];

    void (async () => {
      const { listen } = await import("@tauri-apps/api/event");

      const button = await listen<ButtonEvent>("gamepad-button", (event) => {
        handleButton(event.payload);
      });
      const axis = await listen<AxisEvent>("gamepad-axis", (event) => {
        scrollByStick(event.payload);
      });
      const connection = await listen<ConnectionEvent>("gamepad-connection", (event) => {
        applyConnection(event.payload);
      });

      if (cancelled) {
        button();
        axis();
        connection();
        return;
      }
      unlisteners.push(button, axis, connection);

      // A pad found at startup is announced before these listeners exist: ask for it.
      const current = await backend.gamepadConnection().catch(() => null);
      if (current && !cancelled) applyConnection(current);
    })();

    function applyConnection({ connected, name }: ConnectionEvent) {
      const arriving = connected && !useCouch.getState().connected;
      setConnected(connected, name);
      // The large layout follows a pad arriving, not a switch to another, which would undo
      // the user turning it off.
      if (arriving && context.current.couchAuto) setCouch(true);
    }

    /** Switch tabs, then put the focus somewhere on the new one once it has drawn. */
    function switchTab(step: 1 | -1) {
      cancelHold();
      navigate(nextTab(context.current.pathname, step));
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
      const fresh = phase === "press";

      switch (button) {
        case "up":
        case "down":
        case "left":
        case "right":
          if (fresh || phase === "repeat") moveFocus(button, phase === "repeat");
          return;

        case "south": {
          // A held A must not repeat: one press should not start a download or game twice.
          if (!fresh) return;
          const result = activateFocused();
          if (result instanceof HTMLSelectElement) setPicking(result);
          return;
        }

        case "east":
          if (fresh) {
            // The overlay is the topmost thing when it is open, so B closes that first.
            if (useCouch.getState().helpOpen) closeHelp();
            else goBack();
          }
          return;

        case "north":
          if (fresh) void queryClient.invalidateQueries();
          return;

        case "left-bumper":
          if (fresh) switchTab(-1);
          return;
        case "right-bumper":
          if (fresh) switchTab(1);
          return;

        case "left-trigger":
          scrollPage(-1);
          return;
        case "right-trigger":
          scrollPage(1);
          return;

        case "start":
          if (fresh) toggleHelp();
          return;

        // Select is deliberately unbound: nothing here it obviously means.
        case "select":
          return;
      }
    }

    return () => {
      cancelled = true;
      unlisteners.forEach((off) => off());
    };
    // Mounted once; changing values are read through `context` or the store.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);
}

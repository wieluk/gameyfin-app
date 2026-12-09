/**
 * What a controller's buttons mean. Everything moves real DOM focus rather than a selection
 * of its own, so keyboard users get the same behaviour and scrolling takes care of itself.
 * Movement between elements is geometric: see `spatial.ts`.
 */

import type { AxisEvent } from "@/bindings/AxisEvent";

import { pickFirst, pickInDirection, type Box, type Direction } from "./spatial";

/** Elements that can take focus, in document order. */
const FOCUSABLE = [
  "a[href]",
  "button:not([disabled])",
  "input:not([disabled]):not([type=hidden])",
  "select:not([disabled])",
  "textarea:not([disabled])",
  '[tabindex]:not([tabindex="-1"])',
].join(",");

/**
 * Whether an element can be reached now. A zero-sized rectangle catches what a CSS check
 * misses: a collapsed sidebar's labels, anything inside a hidden ancestor.
 */
function isReachable(element: Element): boolean {
  const rect = element.getBoundingClientRect();
  if (rect.width === 0 || rect.height === 0) return false;
  if (element.getAttribute("aria-hidden") === "true") return false;
  return !element.closest("[inert],[aria-hidden='true']");
}

/** Dialogs open now, newest last: the newest is the one in front, whatever the DOM order. */
const scopes: HTMLElement[] = [];

/** Confine controller focus to a dialog while it is open. Returns the undo. */
export function enterScope(element: HTMLElement): () => void {
  scopes.push(element);
  return () => {
    const at = scopes.lastIndexOf(element);
    if (at !== -1) scopes.splice(at, 1);
  };
}

/** The open dialog in front, or null when the page itself is in use. */
function currentScope(): HTMLElement | null {
  const live = scopes.filter((scope) => scope.isConnected);
  return live.at(-1) ?? document.querySelector<HTMLElement>("[data-nav-scope]");
}

function reachableIn(root: ParentNode): HTMLElement[] {
  return Array.from(root.querySelectorAll<HTMLElement>(FOCUSABLE)).filter(isReachable);
}

/**
 * What the user can move between. Confined to an open dialog, or a direction press would
 * focus the library behind it and activate something nobody can see.
 */
function navigableElements(): HTMLElement[] {
  return reachableIn(currentScope() ?? document);
}

/** The scrolling element around one, if any. */
function scrollParent(element: HTMLElement): HTMLElement | null {
  let node = element.parentElement;
  while (node && node !== document.body) {
    if (/auto|scroll/.test(getComputedStyle(node).overflowY)) return node;
    node = node.parentElement;
  }
  return null;
}

/** Whether any of an element shows, in the window and in the pane it scrolls with. */
function isOnScreen(element: HTMLElement): boolean {
  const rect = element.getBoundingClientRect();
  const pane = scrollParent(element)?.getBoundingClientRect();
  const top = Math.max(pane?.top ?? 0, 0);
  const bottom = Math.min(pane?.bottom ?? window.innerHeight, window.innerHeight);
  return rect.bottom > top && rect.top < bottom;
}

/**
 * Where a controller starts inside a dialog or view: the element marked `data-nav-entry`, or
 * the first control inside a marked container, so A on a game lands on Install, not Close.
 */
function entryPoint(root: ParentNode, elements: HTMLElement[]): HTMLElement | null {
  for (const marked of root.querySelectorAll<HTMLElement>("[data-nav-entry]")) {
    if (elements.includes(marked)) return marked;
    const inside = elements.find((element) => marked.contains(element) && isOnScreen(element));
    if (inside) return inside;
  }
  const inRoot = elements.filter((element) => root.contains(element));
  const pool = inRoot.length > 0 ? inRoot : elements;
  const first = pickFirst(pool.map(boxOf));
  return first === null ? null : pool[first];
}

/** The part of the window an element belongs to, for remembering where focus was in each. */
function regionOf(element: Element): HTMLElement | null {
  return element.closest<HTMLElement>("[data-nav-region]");
}

/** The last element focused in each region, so stepping back into one returns there. */
const lastInRegion = new WeakMap<HTMLElement, HTMLElement>();

/** Where focus should land on crossing into another region, rather than the nearest edge. */
function arrivalIn(region: HTMLElement, elements: HTMLElement[]): HTMLElement | null {
  // The sidebar opens on the current tab, as a TV menu does.
  const current = region.querySelector<HTMLElement>('[aria-current="page"]');
  if (current && elements.includes(current)) return current;
  const last = lastInRegion.get(region);
  if (last?.isConnected && elements.includes(last) && isOnScreen(last)) return last;
  return null;
}

function boxOf(element: HTMLElement): Box {
  const { left, top, right, bottom } = element.getBoundingClientRect();
  return { left, top, right, bottom };
}

/** Move focus one step in a direction. Returns whether anything moved. */
export function moveFocus(direction: Direction, repeat = false): boolean {
  const elements = navigableElements();
  if (elements.length === 0) return false;

  const active = document.activeElement;
  const current =
    active instanceof HTMLElement && elements.includes(active) ? active : null;

  if (!current) {
    // Nothing focused yet, so a direction press means "start here".
    const start = entryPoint(currentScope() ?? contentRegion() ?? document, elements);
    if (!start) return false;
    focusForPad(start, repeat);
    return true;
  }

  if (!isOnScreen(current)) {
    // Scrolled away with the stick or a trigger: carry on from what is on screen, not jump back.
    const pane = scrollParent(current);
    const visible = elements.filter(
      (element) => isOnScreen(element) && (!pane || pane.contains(element)),
    );
    const first = pickFirst(visible.map(boxOf));
    if (first !== null) {
      focusForPad(visible[first], repeat);
      return true;
    }
  }

  const from = regionOf(current);
  // Up and down stay out of the other region: past the last row is the end, not the sidebar.
  const vertical = direction === "up" || direction === "down";
  const candidates = vertical
    ? elements.filter((element) => {
        const region = regionOf(element);
        return !region || region === from;
      })
    : elements;
  const index = pickInDirection(boxOf(current), candidates.map(boxOf), direction);
  if (index === null) return false;
  let target = candidates[index];
  const to = regionOf(target);
  if (to && to !== from) target = arrivalIn(to, elements) ?? target;
  focusForPad(target, repeat);
  return true;
}

/** Focus an element and bring it into view. Nearest, not centred: centring makes a grid
 * lurch under the user even when the target was already on screen. A held direction scrolls
 * at once, since each repeat would cut the previous smooth scroll short and stutter. */
export function focusForPad(element: HTMLElement, repeat = false) {
  document.documentElement.dataset.padFocus = "true";
  element.focus({ preventScroll: true });
  element.scrollIntoView({
    block: "nearest",
    inline: "nearest",
    behavior: repeat ? "auto" : "smooth",
  });
  const region = regionOf(element);
  if (region) lastInRegion.set(region, element);
}

/** Whether a controller is what moved the focus last, rather than a mouse. */
export function padIsDriving(): boolean {
  return document.documentElement.dataset.padFocus === "true";
}

function contentRegion(): HTMLElement | null {
  return document.querySelector<HTMLElement>('[data-nav-region="content"]');
}

/** Move a controller's focus into a dialog that just opened, unless it focused something itself. */
export function focusInto(root: HTMLElement) {
  if (root.contains(document.activeElement)) return;
  const start = entryPoint(root, reachableIn(root));
  if (start) focusForPad(start);
}

/**
 * After a bumper switches tabs: the sidebar follows to the new tab, and focus lost with the
 * old view starts again at the new one's entry point.
 */
export function settleAfterNavigation() {
  const active = document.activeElement;
  const region = active instanceof HTMLElement ? regionOf(active) : null;
  if (region?.dataset.navRegion === "sidebar") {
    const tab = region.querySelector<HTMLElement>('[aria-current="page"]');
    if (tab) focusForPad(tab);
    return;
  }
  if (active instanceof HTMLElement && active !== document.body && active.isConnected) return;
  const content = contentRegion();
  if (!content) return;
  const start = entryPoint(content, reachableIn(content));
  if (start) focusForPad(start);
}

/** Drop the controller focus ring once a pointer is in use again. See `styles.css`. */
export function clearPadFocus() {
  delete document.documentElement.dataset.padFocus;
}

/**
 * Press the focused control. A `<select>` is returned instead: its native list cannot be
 * opened from script, so the caller shows a picker of its own.
 */
export function activateFocused(): HTMLSelectElement | boolean {
  const active = document.activeElement;
  if (!(active instanceof HTMLElement)) return false;
  if (active instanceof HTMLSelectElement) return active;

  // In a text field, leave focus where it is: there is no on-screen keyboard to offer.
  if (active instanceof HTMLInputElement || active instanceof HTMLTextAreaElement) {
    return false;
  }
  active.click();
  return true;
}

/** The tile whose action a held X is counting down to. */
let holding: HTMLElement | null = null;

/** The focused tile's action button, when it has one that can be pressed now. */
function holdAction(tile: HTMLElement): HTMLButtonElement | null {
  return tile.querySelector<HTMLButtonElement>("[data-pad-hold-action]:not(:disabled)");
}

/** X went down: start the countdown on the focused tile, shown as its button filling. */
export function startHold(): boolean {
  cancelHold();
  const tile = document.activeElement?.closest<HTMLElement>("[data-pad-hold]");
  if (!tile || !holdAction(tile)) return false;
  holding = tile;
  tile.dataset.padHolding = "true";
  return true;
}

/** X stayed down long enough: press the button, so a stray tap never starts a download. */
export function completeHold(): boolean {
  const tile = holding;
  cancelHold();
  const action = tile?.isConnected ? holdAction(tile) : null;
  if (!action) return false;
  action.click();
  return true;
}

export function cancelHold() {
  if (holding) delete holding.dataset.padHolding;
  holding = null;
}

/** Choose an option of a `<select>` the way a user would, so React's `onChange` sees it. */
export function chooseOption(select: HTMLSelectElement, value: string) {
  if (select.value === value) return;
  // Through the prototype's setter: React tracks the value it last set on the element itself.
  const setter = Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, "value")?.set;
  if (setter) setter.call(select, value);
  else select.value = value;
  select.dispatchEvent(new Event("change", { bubbles: true }));
}

/**
 * Back: close the topmost dialog, or leave the field being edited. Dispatched as Escape,
 * which every dialog already handles for keyboard users.
 */
export function goBack(): boolean {
  const active = document.activeElement;
  if (active instanceof HTMLInputElement || active instanceof HTMLTextAreaElement) {
    active.blur();
    return true;
  }
  document.dispatchEvent(
    new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }),
  );
  return true;
}

/** The scrollable element containing the focus, or the largest pane in front. */
function scrollContainer(): HTMLElement | null {
  const scope = currentScope();
  const active = document.activeElement as HTMLElement | null;
  // Focus left behind a dialog must not scroll the page under it.
  let node = active && (!scope || scope.contains(active)) ? active : null;
  while (node && node !== document.body) {
    const style = getComputedStyle(node);
    const scrolls = /auto|scroll/.test(style.overflowY);
    if (scrolls && node.scrollHeight > node.clientHeight) return node;
    node = node.parentElement;
  }
  // Panes scroll internally, so use one in the dialog or the view, not the document.
  const within = scope ?? contentRegion() ?? document;
  const panes = Array.from(within.querySelectorAll<HTMLElement>(".overflow-y-auto"));
  if (scope) panes.unshift(scope);
  return panes.find((pane) => pane.scrollHeight > pane.clientHeight) ?? null;
}

/** Scroll by a fraction of a page. Used by the right stick and the triggers. */
function scrollBy(amount: number) {
  const container = scrollContainer();
  if (!container) return;
  container.scrollBy({ top: amount, behavior: "auto" });
}

/** How fast the right stick scrolls, in pixels per poll at full push. */
const SCROLL_SPEED = 30;

/** Sub-pixel scrolling left over, so a gentle push still moves instead of rounding to nothing. */
let scrollCarry = 0;

export function scrollByStick(event: AxisEvent) {
  // The stick reports up as positive; scrolling down is a positive offset.
  scrollCarry += -event.rightY * SCROLL_SPEED;
  const whole = Math.trunc(scrollCarry);
  if (whole === 0) return;
  scrollCarry -= whole;
  scrollBy(whole);
}

/** One page, near enough, for the triggers. */
export function scrollPage(direction: 1 | -1) {
  const container = scrollContainer();
  const height = container?.clientHeight ?? window.innerHeight;
  scrollBy(direction * height * 0.9);
}

/** The tabs the bumpers cycle between, in order. */
export const TAB_ORDER = ["/", "/downloads", "/installed", "/saves", "/settings"] as const;

/** The route a bumper press should go to, given where we are. */
export function nextTab(current: string, step: 1 | -1): string {
  // An unknown route starts from the library rather than refusing to move.
  const index = TAB_ORDER.indexOf(current as (typeof TAB_ORDER)[number]);
  const from = index === -1 ? 0 : index;
  const next = (from + step + TAB_ORDER.length) % TAB_ORDER.length;
  return TAB_ORDER[next];
}

/** What each button is for, shown in the overlay. */
export const BUTTON_HELP: ReadonlyArray<{ keys: string; action: string }> = [
  { keys: "D-pad / Left stick", action: "Move between items" },
  { keys: "A", action: "Select" },
  { keys: "Hold X", action: "Download, install or play the game in focus" },
  { keys: "B", action: "Back, or close" },
  { keys: "Y", action: "Refresh" },
  { keys: "LB / RB", action: "Previous / next tab" },
  { keys: "LT / RT", action: "Page up / down" },
  { keys: "Right stick", action: "Scroll" },
  { keys: "Start", action: "Show these controls" },
];

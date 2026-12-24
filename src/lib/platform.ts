/** The desktop the webview runs on, from the user agent, as no command is needed. */

/** Windows runs its own programs; none of the compatibility machinery applies there. */
export const isWindows =
  typeof navigator !== "undefined" && /win/i.test(navigator.platform || navigator.userAgent);

/** A Mac runs only its own games: there is no compatibility layer for it yet. */
export const isMac =
  typeof navigator !== "undefined" && /mac/i.test(navigator.platform || navigator.userAgent);

/** Runs Windows games through Proton and Wine, with prefixes and all their settings. */
export const usesProton = !isWindows && !isMac;

/** A program's path as people know it: on a Mac the app, not the file inside that starts. */
export function programLabel(path: string): string {
  // An app chosen by hand is the install folder, so only its inside is left of the path.
  return path.replace(/(\.app)\/Contents\/MacOS\/[^/]+$/, "$1").replace(/^Contents\/MacOS\//, "");
}

/** The desktop the webview runs on, from the user agent, as no command is needed. */

/** Windows runs its own programs; none of the compatibility machinery applies there. */
export const isWindows =
  typeof navigator !== "undefined" && /win/i.test(navigator.platform || navigator.userAgent);

/** Widths the backend scales artwork to, so no full-size image is decoded for a small tile. */
const WIDTHS = [160, 320, 480, 640, 960, 1280, 1920];

export function scaledSrcSet(url: string): string {
  const separator = url.includes("?") ? "&" : "?";
  return WIDTHS.map((width) => `${url}${separator}w=${width} ${width}w`).join(", ");
}

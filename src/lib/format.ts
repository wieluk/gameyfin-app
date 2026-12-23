/** Formatting helpers shared across views. */

const UNITS = ["B", "KB", "MB", "GB", "TB"];

export function formatBytes(bytes: number, fractionDigits = 1): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return "0 B";
  const exponent = Math.min(Math.floor(Math.log(bytes) / Math.log(1024)), UNITS.length - 1);
  const value = bytes / 1024 ** exponent;
  // Whole bytes never want a decimal point.
  return `${value.toFixed(exponent === 0 ? 0 : fractionDigits)} ${UNITS[exponent]}`;
}

export function formatSpeed(bytesPerSecond: number): string {
  return `${formatBytes(bytesPerSecond)}/s`;
}

export function formatPlaytime(minutes: number): string {
  if (minutes <= 0) return "Never played";
  if (minutes < 60) return `${minutes} min`;
  const hours = Math.floor(minutes / 60);
  const rest = minutes % 60;
  return rest === 0 ? `${hours} h` : `${hours} h ${rest} min`;
}

type Transferred = { receivedBytes: number; totalBytes: number };

/** How much of a transfer is done, from 0 to 100. Undefined while its total is unknown. */
export function percentOf(progress?: Transferred | null): number | undefined {
  return progress && progress.totalBytes > 0
    ? (progress.receivedBytes / progress.totalBytes) * 100
    : undefined;
}

/** A percentage when the total is known, else bytes written. */
export function formatInstallProgress(progress?: Transferred): string {
  if (!progress) return "Working…";
  const percent = percentOf(progress);
  return percent === undefined
    ? `${formatBytes(progress.receivedBytes)} written`
    : `${Math.round(percent)}%`;
}

/** Remaining time for a transfer, or null when it cannot be estimated yet. */
export function formatEta(receivedBytes: number, totalBytes: number, bytesPerSecond: number): string | null {
  if (bytesPerSecond <= 0 || totalBytes <= receivedBytes) return null;
  const seconds = Math.round((totalBytes - receivedBytes) / bytesPerSecond);
  if (seconds < 60) return `${seconds}s left`;
  if (seconds < 3600) return `${Math.round(seconds / 60)} min left`;
  return `${(seconds / 3600).toFixed(1)} h left`;
}

/** "3 hours ago", for save timestamps. Absolute dates read poorly next to each other. */
export function formatRelative(iso?: string | null): string {
  if (!iso) return "never";
  const then = new Date(iso).getTime();
  if (!Number.isFinite(then)) return "never";

  const seconds = Math.round((Date.now() - then) / 1000);
  if (seconds < 60) return "just now";
  if (seconds < 3600) return plural(Math.floor(seconds / 60), "minute") + " ago";
  if (seconds < 86_400) return plural(Math.floor(seconds / 3600), "hour") + " ago";
  if (seconds < 2_592_000) return plural(Math.floor(seconds / 86_400), "day") + " ago";
  return new Date(iso).toLocaleDateString();
}

/** "1 game", "2 games". */
export function plural(count: number, unit: string): string {
  return `${count} ${unit}${count === 1 ? "" : "s"}`;
}

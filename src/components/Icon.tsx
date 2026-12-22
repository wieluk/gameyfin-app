/** Inline SVG icons, no icon-font dependency, and they inherit `currentColor`. */

const PATHS = {
  filter: "M3 6h4m4 0h10M3 12h10m4 0h4M3 18h3m4 0h11M7 4h4v4H7zm6 6h4v4h-4zM6 16h4v4H6z",
  drive: "M3 14l3-9h12l3 9 M3 14h18v5H3z M6 16.5h.2 M9 16.5h.2",
  heart: "M12 21L3.7 12.6C-2 6.7 6.3-1 12 5.5C17.7-1 26 6.7 20.3 12.6Z",
  library: "M4 4h5v16H4zM11 4h5v16h-5zM18 6l3 14",
  download: "M12 3v12m0 0l-4-4m4 4l4-4M4 21h16",
  installed: "M4 7l8-4 8 4v10l-8 4-8-4z M4 7l8 4 8-4 M12 11v10",
  settings: "M12 15a3 3 0 100-6 3 3 0 000 6z M19.4 15a1.65 1.65 0 00.33 1.82l.06.06a2 2 0 11-2.83 2.83l-.06-.06a1.65 1.65 0 00-1.82-.33 1.65 1.65 0 00-1 1.51V21a2 2 0 11-4 0v-.09A1.65 1.65 0 008 19.4a1.65 1.65 0 00-1.82.33l-.06.06a2 2 0 11-2.83-2.83l.06-.06A1.65 1.65 0 004.6 15a1.65 1.65 0 00-1.51-1H3a2 2 0 110-4h.09A1.65 1.65 0 004.6 9a1.65 1.65 0 00-.33-1.82l-.06-.06a2 2 0 112.83-2.83l.06.06A1.65 1.65 0 009 4.6a1.65 1.65 0 001-1.51V3a2 2 0 114 0v.09a1.65 1.65 0 001 1.51 1.65 1.65 0 001.82-.33l.06-.06a2 2 0 112.83 2.83l-.06.06A1.65 1.65 0 0019.4 9V9a1.65 1.65 0 001.51 1H21a2 2 0 110 4h-.09a1.65 1.65 0 00-1.51 1z",
  play: "M7 4l12 8-12 8z",
  close: "M6 6l12 12M18 6L6 18",
  more: "M5 12a1 1 0 102 0 1 1 0 10-2 0zM11 12a1 1 0 102 0 1 1 0 10-2 0zM17 12a1 1 0 102 0 1 1 0 10-2 0z",
  search: "M11 19a8 8 0 100-16 8 8 0 000 16zM21 21l-4.35-4.35",
  controller: "M6 12h4m-2-2v4m6 1h.01M17 10h.01M7 18a5 5 0 01-5-5l1-5a4 4 0 014-3h10a4 4 0 014 3l1 5a5 5 0 01-5 5c-2 0-2.5-2-5-2s-3 2-5 2z",
  chevron: "M9 6l6 6-6 6",
  check: "M5 12l5 5 9-10",
  sort: "M7 4v16 M3 8l4-4 4 4 M17 20V4 M13 16l4 4 4-4",
  reset: "M3 12a9 9 0 109-9 9.75 9.75 0 00-6.74 2.74L3 8 M3 3v5h5",
  folder: "M3 7a2 2 0 012-2h4l2 2h8a2 2 0 012 2v8a2 2 0 01-2 2H5a2 2 0 01-2-2z",
  offline: "M2 2l20 20 M8.5 16.4a5 5 0 016.9 0 M5 12.9a10 10 0 013.6-2.3 M19 12.9a10 10 0 00-5.5-2.7 M1.4 9.4a15 15 0 014.2-2.7 M22.6 9.4a15 15 0 00-11-3.6 M12 20h.01",
  cloud: "M7 18a4 4 0 010-8 6 6 0 0111.2-1.8A3.6 3.6 0 0118 18z",
  bell: "M18 8a6 6 0 10-12 0c0 7-3 9-3 9h18s-3-2-3-9 M13.73 21a2 2 0 01-3.46 0",
  grip: "M9 6h.01 M15 6h.01 M9 12h.01 M15 12h.01 M9 18h.01 M15 18h.01",
  help: "M12 21a9 9 0 100-18 9 9 0 000 18z M9.1 9a3 3 0 015.8 1c0 2-2.9 3-2.9 3 M12 17h.01",
  info: "M12 21a9 9 0 100-18 9 9 0 000 18z M12 11v5 M12 8h.01",
} as const;

export type IconName = keyof typeof PATHS;

export function Icon({
  name,
  className = "h-5 w-5",
  filled,
}: {
  name: IconName;
  className?: string;
  filled?: boolean;
}) {
  return (
    <svg
      className={className}
      viewBox="0 0 24 24"
      fill={filled ? "currentColor" : "none"}
      stroke="currentColor"
      strokeWidth={1.75}
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
    >
      {PATHS[name].split(" M").map((segment, i) => (
        <path key={i} d={i === 0 ? segment : `M${segment}`} />
      ))}
    </svg>
  );
}

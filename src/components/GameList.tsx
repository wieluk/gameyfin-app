import { memo, useId, type ReactNode } from "react";
import { Alert } from "./Alert";
import { CoverArt } from "./CoverArt";
import { HelpButton } from "./HelpButton";
import { Button, IconButton, TextInput } from "./ui";

type Page = "installed" | "downloads" | "saves";
export type Tone = "success" | "active" | "warning" | "error" | "muted";
const toneClass: Record<Tone, string> = {
  success: "text-success-600",
  active: "text-primary",
  warning: "text-warning-600",
  error: "text-danger-600",
  muted: "text-foreground/70",
};

export function GameListHeader({
  page, query, onSearch, actions, children, error,
}: {
  page: Page;
  query: string;
  onSearch?: (value: string) => void;
  actions: ReactNode;
  children?: ReactNode;
  error?: string | null;
}) {
  return (
    <div className="game-header shrink-0">
      <div className="flex items-center gap-2.5">
        <h2 className="w-36 shrink-0 text-xl font-semibold tracking-tight capitalize">{page}</h2>
        {onSearch && (
          <TextInput
            icon="search"
            placeholder="Search games"
            aria-label={page === "installed" ? "Search installed games" : `Search ${page}`}
            value={query}
            onChange={e => onSearch(e.target.value)}
            className="game-search max-w-92 flex-1"
          />
        )}
        <div className="ml-auto flex items-center gap-2">{actions}</div>
        <HelpButton topic={page} />
      </div>
      {children}
      {error && <Alert className="mt-2">{error}</Alert>}
    </div>
  );
}

export function ListFilters<T extends string>({
  label, total, counts, active, onChange, children,
}: {
  label: string;
  total: number;
  counts: { label: T; count: number }[];
  active: T | null;
  onChange: (value: T | null) => void;
  children?: ReactNode;
}) {
  return (
    <div className="game-filters mt-3 flex flex-wrap items-center gap-1">
      {total > 0 && (
        <div role="group" aria-label={label} className="flex flex-wrap gap-1">
          <Button variant="ghost" pressed={!active} onClick={() => onChange(null)}>
            All <span className="tabular-nums">{total}</span>
          </Button>
          {counts.map(({ label, count }) => count > 0 && (
            <Button key={label} variant="ghost" pressed={label === active}
              onClick={() => onChange(label === active ? null : label)}>
              {label} <span className="tabular-nums">{count}</span>
            </Button>
          ))}
        </div>
      )}
      <div className="ml-auto flex items-center gap-2">{children}</div>
    </div>
  );
}

export const GameThumb = memo(function GameThumb({ title, url }: { title: string; url?: string | null }) {
  return (
    <span className="block h-12 w-10 shrink-0 overflow-hidden rounded-md">
      <CoverArt title={title} url={url} sizes="40px" />
    </span>
  );
});

export function GameRow({
  title, url, summary, status, statusDetail, tone, action, expanded, onToggle, toggleLabel, children,
}: {
  title: string;
  url?: string | null;
  summary: ReactNode;
  status: string;
  /** A few words under the status, such as the time left. */
  statusDetail?: string | null;
  tone: Tone;
  action?: ReactNode;
  expanded: boolean;
  onToggle: () => void;
  toggleLabel: string;
  children?: ReactNode;
}) {
  const description = useId();
  return (
    <>
      <div className="game-line flex items-center">
        <button type="button" className="flex min-w-0 flex-1 items-center gap-3 rounded-lg text-left"
          aria-expanded={expanded} onClick={onToggle} aria-label={title} aria-describedby={description}>
          <GameThumb title={title} url={url} />
          <span className="min-w-0 flex-1">
            <span className="block truncate text-[0.94rem] font-semibold" title={title}>{title}</span>
            <span id={description} className="mt-0.5 block text-xs text-foreground/70 wrap-anywhere">{summary}</span>
          </span>
        </button>
        <span className={`game-status flex shrink-0 items-center gap-2 text-xs ${toneClass[tone]}`}>
          <span className="size-1.5 shrink-0 rounded-full bg-current" />
          <span>
            {status}
            {statusDetail && <span className="block text-foreground/70">{statusDetail}</span>}
          </span>
        </span>
        <div className="game-action flex shrink-0 items-center justify-center text-center text-xs">{action}</div>
        <IconButton icon="chevron" label={toggleLabel} aria-expanded={expanded} onClick={onToggle}
          iconClassName={`size-4 transition-transform ${expanded ? "rotate-90" : ""}`} />
      </div>
      {expanded && children}
    </>
  );
}

/** At most two lines, so one long message does not push the other games out of view. */
export function RowText({ full, error, children }: { full: boolean; error?: boolean; children: string }) {
  return (
    <span title={full ? undefined : children}
      className={`${full ? "block" : "line-clamp-2"} ${error ? "text-danger-600" : ""}`}>
      {children}
    </span>
  );
}

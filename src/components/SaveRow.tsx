import { GameRow, RowText, type Tone } from "@/components/GameList";
import { SaveVersionList } from "@/components/SaveVersionList";
import { Button } from "@/components/ui";
import { formatBytes, formatRelative } from "@/lib/format";
import { describe, platformLabel, saveFilter, type Outcome } from "@/lib/saveState";
import type { SaveOverviewRow } from "@/bindings/SaveOverviewRow";

const joined = (...parts: (string | false | null | undefined)[]) => parts.filter(Boolean).join(" • ");

function saveStatus(row: SaveOverviewRow): [string, Tone, string] {
  const { state } = row;
  const text = describe(state).text;
  switch (state.kind) {
    case "conflict": return ["Conflict", "warning", `This PC and ${state.remote.deviceName || "another device"} both have changes`];
    case "platform-mismatch": return ["Check folders", "warning",
      `Saved on ${platformLabel(state.remote)}. This PC plays it as ${platformLabel(state.local)}.`];
    case "unmatched": return ["Unmatched", "warning", text];
    case "nothing-to-back-up": return ["No files", "warning", text];
    case "failed": return ["Failed", "error", text];
    case "remote-newer": return ["Newer save", "active", joined(state.device || "Another device", state.remoteAt && formatRelative(state.remoteAt))];
    case "local-newer": return row.localOnly
      ? ["Local only", "muted", "Backed up on this PC. Your server no longer has this game."]
      : ["Local changes", "active", state.localAt ? text : "Waiting to upload"];
    case "never-synced": return ["Not backed up", "muted", "No backup from this PC yet"];
    case "in-sync": return ["In sync", "success", joined(row.newestDevice, state.lastSyncedAt && formatRelative(state.lastSyncedAt)) || "Backed up"];
    case "off":
    case "disabled": return ["Sync off", "muted", text];
    case "unsupported": return ["Unavailable", "muted", text];
  }
}

/** One game in the Saves tab: where its save stands, and what can be done about it. */
export function SaveRow({
  row,
  coverUrl,
  busy,
  onBackup,
  onRestore,
  onResolve,
  onIdentify,
  onEditPaths,
  outcome,
  expanded,
  onToggle,
  onOpenFolder,
}: {
  row: SaveOverviewRow;
  coverUrl?: string | null;
  busy: boolean;
  /** The result of the last button press, which the row state alone does not explain. */
  outcome?: Outcome;
  onBackup: () => void;
  /** The newest version, or the one named. */
  onRestore: (saveId?: string) => void;
  onResolve: () => void;
  onIdentify: () => void;
  onEditPaths: () => void;
  expanded: boolean;
  onToggle: () => void;
  onOpenFolder: () => void;
}) {
  const state = row.state;
  const [status, tone, summary] = saveStatus(row);
  const folders = state.kind === "platform-mismatch" || state.kind === "nothing-to-back-up";
  const review = saveFilter(row) === "Review";

  const button = (label: string, onClick: () => void, primary = false) => (
    <Button variant={primary ? "primary" : "secondary"} onClick={onClick} disabled={busy}>
      {busy ? "Working…" : label}
    </Button>
  );

  function mainAction() {
    if (state.kind === "conflict") return button("Resolve", onResolve, true);
    if (folders) return button("Set folders", onEditPaths, review);
    if (state.kind === "unmatched") return button("Choose game", onIdentify, review);
    if (!row.installed) return row.versions > 0 ? <span className="text-foreground/60">Install to restore</span> : null;
    switch (state.kind) {
      case "remote-newer": return button("Restore", () => onRestore(), true);
      case "failed": return button("Try again", onBackup, true);
      case "in-sync":
      case "local-newer":
      case "never-synced": return button("Back up", onBackup);
      default: return null;
    }
  }

  return (
    <article>
      <GameRow title={row.title} url={coverUrl} status={status} tone={tone}
        action={mainAction()} expanded={expanded} onToggle={onToggle}
        toggleLabel={`${expanded ? "Hide" : "Show"} ${row.title}'s saves`}
        summary={<>
          <RowText full={expanded} error={tone === "error"}>
            {(row.installed ? "" : "Not installed here • ") + summary}
          </RowText>
          {outcome && <span role="status" className={`block ${outcome.ok ? "text-success-600" : "text-danger-600"}`}>
            {outcome.text}
          </span>}
        </>}>
        <div className="flex flex-col gap-3 border-t border-default-200/60 p-4">
          <div>
            <p className="mb-1.5 text-xs text-foreground/70">
              Stored versions ({row.versions}){row.sizeBytes > 0 && ` • Newest version ${formatBytes(row.sizeBytes)}`}
            </p>
            <SaveVersionList gameId={row.gameId} busy={busy} canRestore={row.installed} onRestore={onRestore} />
          </div>

          {state.kind === "platform-mismatch" && (
            <p className="text-[0.6875rem] leading-relaxed text-warning-600">
              Saved on {platformLabel(state.remote)}, and this PC plays it as {platformLabel(state.local)},
              which keeps its saves elsewhere. To carry saves between the two, use Set folders on each PC
              to give the save folder the same stored name, then turn on Use saves from other systems.
              Registry settings are not carried.
            </p>
          )}

          {/* Whatever the state: a game syncing to the wrong place looks fine from the outside. */}
          <div className="flex flex-wrap gap-2">
            <Button icon="folder" onClick={onOpenFolder} disabled={busy}>
              Open folder
            </Button>
            {!folders && button("Set folders", onEditPaths)}
            {state.kind !== "unmatched" && button("Choose game", onIdentify)}
            {state.kind === "platform-mismatch" && row.installed && button("Back up", onBackup)}
          </div>
        </div>
      </GameRow>
    </article>
  );
}

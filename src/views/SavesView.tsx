import { useCallback, useMemo, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { Alert } from "@/components/Alert";
import { Empty } from "@/components/Empty";
import { GameListHeader, GameRow, ListFilters, RowText, type Tone } from "@/components/GameList";
import { Modal, ModalFooter, ModalHeader } from "@/components/Modal";
import { SaveConflictDialog } from "@/components/SaveConflictDialog";
import { SaveMatchDialog } from "@/components/SaveMatchDialog";
import { SavePathDialog, loadSavePaths } from "@/components/SavePathDialog";
import { usePreloaded } from "@/lib/usePreloaded";
import { SaveVersionList } from "@/components/SaveVersionList";
import { ScanThisPcDialog } from "@/components/ScanThisPcDialog";
import { OverflowMenu } from "@/components/OverflowMenu";
import { Button, Select } from "@/components/ui";
import { backend } from "@/lib/backend";
import { messageOf } from "@/lib/errors";
import { formatBytes, formatRelative } from "@/lib/format";
import {
  attentionSummary,
  saveFilter,
  type SaveFilter,
  backsUp,
  byAttention,
  describe,
  isRestoreReport,
  isSaveState,
  outcomeOf,
  platformLabel,
  restoredOutcome,
} from "@/lib/saveState";
import { keys, useAppSettings, useEntries, useInvalidate } from "@/lib/queries";
import { readStored, writeStored } from "@/lib/storage";
import { useAction } from "@/lib/useAction";
import { useTauriEvent } from "@/lib/useTauriEvent";
import type { ConflictChoice, SaveSyncState } from "@/types";
import type { SaveOverviewRow } from "@/bindings/SaveOverviewRow";
import type { SaveScope } from "@/bindings/SaveScope";

/** Every game's save status in one request, which never runs the backup helper. */
export function useSaveOverview(scope: SaveScope) {
  return useQuery({
    queryKey: keys.saveOverview(scope),
    queryFn: () => backend.saveOverview(scope),
  });
}

/** What an empty list says, which depends on what it was asked to show. */
const EMPTY: Record<SaveScope, { title: string; text: string }> = {
  installed: {
    title: "No installed games yet",
    text: "Saves are synced for games installed on this PC. Show With saves for games with stored saves, or All games for your whole library.",
  },
  "with-saves": {
    title: "No saves yet",
    text: "Nothing is installed here and no saves are stored. Show All games for your whole library.",
  },
  all: { title: "No games yet", text: "Games appear here once your library has some." },
};

const SCOPE_KEY = "gameyfin.saves.scope";
/** The two switches the scope used to be, read once so an existing choice carries over. */
const OLD_SCOPE_KEYS = ["gameyfin.saves.show-all", "gameyfin.saves.show-all-games"] as const;

const SCOPES: [SaveScope, string][] = [
  ["installed", "Installed"],
  ["with-saves", "With saves"],
  ["all", "All games"],
];

function storedScope(): SaveScope {
  const [allSaves, allGames] = OLD_SCOPE_KEYS.map((key) => readStored(key, false));
  return readStored<SaveScope>(
    SCOPE_KEY,
    allGames ? "all" : allSaves ? "with-saves" : "installed",
  );
}

const DESTINATION: Record<string, string> = {
  server: "the Gameyfin server",
  folder: "a local folder",
  webdav: "WebDAV",
};

export function SavesView() {
  const invalidate = useInvalidate();
  const settings = useAppSettings();
  const [scope, setScope] = useState<SaveScope>(storedScope);
  const [query, setQuery] = useState("");
  const overview = useSaveOverview(scope);
  const all = overview.data ?? [];
  const needle = query.trim().toLowerCase();
  const [filter, setFilter] = useState<SaveFilter | null>(null);
  const matches = needle ? all.filter(row => row.title.toLowerCase().includes(needle)) : all;
  const counts = attentionSummary(matches);
  // A successful restore can remove the last item in the selected group.
  const active = counts.some(group => group.label === filter) ? filter : null;
  const rows = byAttention(active ? matches.filter(row => saveFilter(row) === active) : matches);

  // A set, not one id: one game finishing must not re-enable every other row's buttons.
  const [busy, setBusy] = useState<ReadonlySet<number>>(new Set());
  const [conflictGameId, setConflictGameId] = useState<number | null>(null);
  const [identifyGameId, setIdentifyGameId] = useState<number | null>(null);
  // What is set is read first, so the dialog opens on it rather than filling in after.
  const paths = usePreloaded(loadSavePaths);
  // One at a time: two open version lists is two listings for no reason.
  const [expanded, setExpanded] = useState<number | null>(null);
  const [folderError, setFolderError] = useState<string | null>(null);
  const [scanning, setScanning] = useState(false);
  const [confirmDeleteAll, setConfirmDeleteAll] = useState(false);
  const [confirmBackupAll, setConfirmBackupAll] = useState(false);
  // Which game "Back up all" is on, shown in its dialog while it works through the list.
  const [backingUp, setBackingUp] = useState<{ done: number; total: number; title: string } | null>(
    null,
  );
  const [notice, setNotice] = useState<string | null>(null);
  const deleteAll = useAction();
  const queryClient = useQueryClient();

  async function deleteAllSaves() {
    const count = await deleteAll.run(() => backend.deleteAllSaves());
    if (count === undefined) return;
    setConfirmDeleteAll(false);
    setNotice(count === 1 ? "Deleted 1 save." : `Deleted ${count} saves.`);
    await queryClient.invalidateQueries({ queryKey: ["save-versions"] });
    await queryClient.invalidateQueries({ queryKey: keys.saveOverviewAll });
  }
  const entries = useEntries();
  const covers = useMemo(() => new Map(entries.data?.map(e => [e.game.id, e.coverUrl])), [entries.data]);
  const destination = settings.data && DESTINATION[settings.data.saveBackend];

  /** The saves folder itself, which is the same for every game on this PC. */
  async function openSavesFolder() {
    setFolderError(null);
    try {
      const where = await backend.saveLocations(rows[0]?.gameId ?? 0, false);
      if (where.savesRoot) await backend.openFolder(where.savesRoot);
      else setFolderError("Nothing has been backed up on this PC yet.");
    } catch (e) {
      setFolderError(messageOf(e));
    }
  }

  /** Where this game's saves actually are, which needs a scan to answer. */
  async function openGameSaves(gameId: number) {
    setFolderError(null);
    try {
      const where = await backend.saveLocations(gameId, true);
      const folder =
        where.detected[0] ?? where.prefixHome ?? where.staging ?? where.savesRoot ?? null;
      if (folder) await backend.openFolder(folder);
      else setFolderError("No save folder has been found for this game yet.");
    } catch (e) {
      setFolderError(messageOf(e));
    }
  }

  const refresh = useCallback(() => {
    void invalidate(keys.saveOverviewAll);
  }, [invalidate]);

  useTauriEvent("save-state", refresh);

  // What the last press did, per game: without it a success and a failure look the same.
  const [outcome, setOutcome] = useState<Record<number, { text: string; ok: boolean }>>({});

  async function run(
    gameId: number,
    action: () => Promise<SaveSyncState | unknown>,
  ): Promise<boolean> {
    setBusy((current) => new Set(current).add(gameId));
    setOutcome((current) => {
      const { [gameId]: _gone, ...rest } = current;
      return rest;
    });
    try {
      const next = await action();
      let result: { text: string; ok: boolean } | null = null;
      if (isRestoreReport(next)) result = restoredOutcome(next);
      else if (isSaveState(next)) result = outcomeOf(next);
      if (result) {
        const shown = result;
        setOutcome((current) => ({ ...current, [gameId]: shown }));
      }
      refresh();
      return result?.ok ?? true;
    } catch (error) {
      setOutcome((current) => ({
        ...current,
        [gameId]: { text: messageOf(error), ok: false },
      }));
      return false;
    } finally {
      setBusy((current) => {
        const next = new Set(current);
        next.delete(gameId);
        return next;
      });
    }
  }

  function chooseScope(next: SaveScope) {
    setFilter(null);
    setScope(next);
    writeStored(SCOPE_KEY, next);
  }

  // Every installed game, not only the rows a search leaves showing.
  const backupTargets = all.filter(backsUp);

  /** One game after another, as each backup runs the save helper over the whole game. */
  async function backupAll() {
    const failed: string[] = [];
    for (const [index, row] of backupTargets.entries()) {
      setBackingUp({ done: index, total: backupTargets.length, title: row.title });
      if (!(await run(row.gameId, () => backend.backupSaves(row.gameId, false)))) {
        failed.push(row.title);
      }
    }
    setBackingUp(null);
    setConfirmBackupAll(false);
    const done = backupTargets.length - failed.length;
    setNotice(
      `Backed up ${done} ${done === 1 ? "game" : "games"}.` +
        (failed.length === 0
          ? ""
          : ` Not finished: ${failed.join(", ")}. ${failed.length === 1 ? "Its row says" : "Their rows say"} why.`),
    );
  }

  const conflictRow = rows.find((row) => row.gameId === conflictGameId);
  const identifyRow = rows.find((row) => row.gameId === identifyGameId);
  const pathsRow = rows.find((row) => row.gameId === paths.opened?.target);

  return (
    <div className="flex min-h-0 flex-1 flex-col">
      <GameListHeader page="saves" query={query} onSearch={value => { setFilter(null); setQuery(value); }}
        actions={<>
          <Button icon="cloud" disabled={!backupTargets.length} onClick={() => {
            setNotice(null);
            setConfirmBackupAll(true);
          }}>Back up all</Button>
          <OverflowMenu label="More save actions" items={[
            { label: "Find saves on this PC", onSelect: () => setScanning(true) },
            { label: "Open backups folder", onSelect: () => void openSavesFolder() },
            { label: "Delete all saves…", destructive: true, onSelect: () => {
              setNotice(null);
              setConfirmDeleteAll(true);
            } },
          ]} />
        </>}>
        <ListFilters label="Filter by save status" total={matches.length} counts={counts}
          active={active} onChange={setFilter}>
          {settings.data && !settings.data.saveSyncEnabled && <span className="text-xs text-warning-600">Sync off</span>}
          <Select aria-label="Show saves for" value={scope} onChange={event => chooseScope(event.target.value as SaveScope)}>
            {SCOPES.map(([value, name]) => <option key={value} value={value}>{name}</option>)}
          </Select>
        </ListFilters>
      </GameListHeader>

      <div className="game-body flex flex-col">
        {notice && (
          <p role="status" className="mb-3 text-[0.6875rem] text-success-600">
            {notice}
          </p>
        )}

        {folderError && (
          <p role="alert" className="mb-3 text-[0.6875rem] text-warning-600">
            {folderError}
          </p>
        )}

        {overview.isLoading ? (
          <div className="flex flex-1 items-center justify-center">
            <div className="h-6 w-6 animate-spin rounded-full border-2 border-default-300 border-t-primary" />
          </div>
        ) : overview.error ? (
          <Alert>{messageOf(overview.error)}</Alert>
        ) : all.length === 0 ? (
          <Empty icon="cloud" title={EMPTY[scope].title}>
            {EMPTY[scope].text}
          </Empty>
        ) : rows.length === 0 ? (
          <Empty icon="search" title={`Nothing matches "${query.trim()}"`}>
            Only titles are searched.
            {scope !== "all" && " Show All games to search your whole library."}
          </Empty>
        ) : (
          <div className="game-list">
            {rows.map((row) => (
              <SaveRow
                key={row.gameId}
                row={row}
                coverUrl={covers.get(row.gameId)}
                busy={busy.has(row.gameId)}
                outcome={outcome[row.gameId]}
                onBackup={() => run(row.gameId, () => backend.backupSaves(row.gameId, false))}
                onRestore={() => run(row.gameId, () => backend.restoreSaves(row.gameId))}
                onResolve={() => setConflictGameId(row.gameId)}
                onIdentify={() => setIdentifyGameId(row.gameId)}
                onEditPaths={() => void paths.open(row.gameId)}
                expanded={expanded === row.gameId}
                onToggle={() =>
                  setExpanded((current) => (current === row.gameId ? null : row.gameId))
                }
                onRestoreVersion={(saveId) =>
                  run(row.gameId, () => backend.restoreSaves(row.gameId, saveId))
                }
                onOpenFolder={() => void openGameSaves(row.gameId)}
              />
            ))}
          </div>
        )}
      </div>

      {conflictRow && conflictRow.state.kind === "conflict" && (
        <SaveConflictDialog
          title={conflictRow.title}
          localAt={conflictRow.state.localAt}
          remote={conflictRow.state.remote}
          busy={busy.has(conflictRow.gameId)}
          onCancel={() => setConflictGameId(null)}
          onChoose={(choice: ConflictChoice) => {
            const gameId = conflictRow.gameId;
            setConflictGameId(null);
            void run(gameId, () => backend.resolveSaveConflict(gameId, choice));
          }}
        />
      )}

      {identifyRow && (
        <SaveMatchDialog
          gameId={identifyRow.gameId}
          gameTitle={identifyRow.title}
          candidates={
            identifyRow.state.kind === "unmatched" ? identifyRow.state.candidates : []
          }
          onClose={() => setIdentifyGameId(null)}
          onChosen={refresh}
        />
      )}

      {scanning && (
        <ScanThisPcDialog
          games={(entries.data ?? []).map((entry) => entry.game)}
          onClose={() => setScanning(false)}
          onDone={refresh}
        />
      )}

      {confirmBackupAll && (
        <Modal
          label="Back up all saves"
          role="alertdialog"
          size="sm"
          onDismiss={() => {
            if (!backingUp) setConfirmBackupAll(false);
          }}
        >
          <ModalHeader
            title={
              backingUp
                ? "Backing up saves"
                : `Back up ${backupTargets.length} ${backupTargets.length === 1 ? "game" : "games"}?`
            }
            description={
              backingUp
                ? `Backing up ${backingUp.title}, ${backingUp.done + 1} of ${backingUp.total}…`
                : <>Back up installed games to {destination ?? "your save location"}, including games hidden by filters.
                  Unchanged saves and newer versions elsewhere are skipped.
                  {backupTargets.some(row => row.localOnly) && " Games no longer on the server keep their backups on this PC."}</>
            }
          />
          <ModalFooter>
            <Button
              variant="ghost"
              disabled={backingUp !== null}
              onClick={() => setConfirmBackupAll(false)}
            >
              Cancel
            </Button>
            <Button
              variant="primary"
              icon="cloud"
              disabled={backingUp !== null}
              onClick={() => void backupAll()}
            >
              {backingUp ? "Backing up…" : "Back up all"}
            </Button>
          </ModalFooter>
        </Modal>
      )}

      {confirmDeleteAll && (
        <Modal
          label="Delete all saves"
          role="alertdialog"
          size="sm"
          onDismiss={() => {
            if (!deleteAll.busy) setConfirmDeleteAll(false);
          }}
        >
          <ModalHeader
            title="Delete all saves?"
            description="Every stored save goes, for every game, including games not installed here. They cannot be recovered. The save files on this PC stay where they are."
          />
          {deleteAll.error && (
            <div className="px-5 pb-2">
              <Alert>{deleteAll.error}</Alert>
            </div>
          )}
          <ModalFooter>
            <Button
              variant="ghost"
              disabled={deleteAll.busy}
              onClick={() => setConfirmDeleteAll(false)}
            >
              Cancel
            </Button>
            <Button
              variant="danger"
              icon="close"
              disabled={deleteAll.busy}
              onClick={() => void deleteAllSaves()}
            >
              {deleteAll.busy ? "Deleting…" : "Delete all saves"}
            </Button>
          </ModalFooter>
        </Modal>
      )}

      {pathsRow && paths.opened && (
        <SavePathDialog
          gameId={pathsRow.gameId}
          gameTitle={pathsRow.title}
          initial={paths.opened.data}
          onClose={paths.close}
          onSaved={refresh}
        />
      )}
    </div>
  );
}

function saveStatus(row: SaveOverviewRow): [string, Tone, string] {
  const { state } = row;
  const text = describe(state).text;
  switch (state.kind) {
    case "conflict": return ["Conflict", "warning", `This PC and ${state.remote.deviceName || "another device"} both have changes`];
    case "platform-mismatch": return ["Check folders", "warning",
      `Saved on ${platformLabel(state.remote) || state.remote}. This PC plays it as ${platformLabel(state.local) || state.local}.`];
    case "unmatched": return ["Unmatched", "warning", text];
    case "nothing-to-back-up": return ["No files", "warning", text];
    case "failed": return ["Failed", "error", text];
    case "remote-newer": return ["Newer save", "active", [state.device || "Another device", state.remoteAt && formatRelative(state.remoteAt)].filter(Boolean).join(" • ")];
    case "local-newer": return row.localOnly
      ? ["Local only", "muted", "Backed up on this PC. Your server no longer has this game."]
      : ["Local changes", "active", state.localAt ? text : "Waiting to upload"];
    case "never-synced": return ["Not backed up", "muted", "No backup from this PC yet"];
    case "in-sync": return ["In sync", "success", [row.newestDevice, state.lastSyncedAt && formatRelative(state.lastSyncedAt)].filter(Boolean).join(" • ") || "Backed up"];
    case "off":
    case "disabled": return ["Sync off", "muted", text];
    case "unsupported": return ["Unavailable", "muted", text];
  }
}

function SaveRow({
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
  onRestoreVersion,
  onOpenFolder,
}: {
  row: SaveOverviewRow;
  coverUrl?: string | null;
  busy: boolean;
  /** The result of the last button press, which the row state alone does not explain. */
  outcome?: { text: string; ok: boolean };
  onBackup: () => void;
  onRestore: () => void;
  onResolve: () => void;
  onIdentify: () => void;
  onEditPaths: () => void;
  expanded: boolean;
  onToggle: () => void;
  onRestoreVersion: (saveId: string) => void;
  onOpenFolder: () => void;
}) {
  const state = row.state;
  const [status, tone, summary] = saveStatus(row);
  const folders = state.kind === "platform-mismatch" || state.kind === "nothing-to-back-up";
  const review = saveFilter(row) === "Review";
  function mainAction() {
    if (state.kind === "conflict") return <Action label="Resolve" onClick={onResolve} busy={busy} primary />;
    if (folders) return <Action label="Set folders" onClick={onEditPaths} busy={busy} primary={review} />;
    if (state.kind === "unmatched") return <Action label="Choose game" onClick={onIdentify} busy={busy} primary={review} />;
    if (!row.installed) return row.versions > 0 ? <span className="text-foreground/60">Install to restore</span> : null;
    switch (state.kind) {
      case "remote-newer": return <Action label="Restore" onClick={onRestore} busy={busy} primary />;
      case "failed": return <Action label="Try again" onClick={onBackup} busy={busy} primary />;
      case "in-sync":
      case "local-newer":
      case "never-synced": return <Action label="Back up" onClick={onBackup} busy={busy} />;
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
            <SaveVersionList gameId={row.gameId} busy={busy} canRestore={row.installed}
              onRestore={onRestoreVersion} />
          </div>

          {state.kind === "platform-mismatch" && (
            <p className="text-[0.6875rem] leading-relaxed text-warning-600">
              Saved on {platformLabel(state.remote) || state.remote}, and this PC plays it as{" "}
              {platformLabel(state.local) || state.local}, which keeps its saves elsewhere. To
              carry saves between the two, use Set folders on each PC to give the save folder
              the same stored name, then turn on Use saves from other systems. Registry settings
              are not carried.
            </p>
          )}

          {/* Reachable whatever the state: a game syncing to the wrong place looks fine
              from the outside, and these two are how that gets fixed. */}
          <div className="flex flex-wrap gap-2">
            <Button icon="folder" onClick={onOpenFolder} disabled={busy}>
              Open folder
            </Button>
            {!folders && <Action label="Set folders" onClick={onEditPaths} busy={busy} />}
            {state.kind !== "unmatched" && <Action label="Choose game" onClick={onIdentify} busy={busy} />}
            {state.kind === "platform-mismatch" && row.installed && (
              <Action label="Back up" onClick={onBackup} busy={busy} />
            )}
          </div>
        </div>
      </GameRow>
    </article>
  );
}

function Action({
  label,
  onClick,
  busy,
  primary,
}: {
  label: string;
  onClick: () => void;
  busy: boolean;
  primary?: boolean;
}) {
  return (
    <Button variant={primary ? "primary" : "secondary"} onClick={onClick} disabled={busy}>
      {busy ? "Working…" : label}
    </Button>
  );
}

/** Games whose saves need the user to decide something, for the sidebar badge. */
export function countNeedingAttention(rows?: SaveOverviewRow[]): number {
  // The same games as the Review button, so the two never disagree.
  return (rows ?? []).filter((row) => saveFilter(row) === "Review").length;
}

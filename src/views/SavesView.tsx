import { useCallback, useMemo, useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { Alert } from "@/components/Alert";
import { Empty } from "@/components/Empty";
import { ConfirmDialog } from "@/components/ConfirmDialog";
import { GameListHeader, ListFilters } from "@/components/GameList";
import { SaveConflictDialog } from "@/components/SaveConflictDialog";
import { SaveMatchDialog } from "@/components/SaveMatchDialog";
import { SavePathDialog, loadSavePaths } from "@/components/SavePathDialog";
import { usePreloaded } from "@/lib/usePreloaded";
import { SaveRow } from "@/components/SaveRow";
import { ScanThisPcDialog } from "@/components/ScanThisPcDialog";
import { OverflowMenu } from "@/components/OverflowMenu";
import { Button, Select } from "@/components/ui";
import { backend } from "@/lib/backend";
import { messageOf } from "@/lib/errors";
import { plural } from "@/lib/format";
import {
  attentionSummary,
  saveFilter,
  type SaveFilter,
  backsUp,
  byAttention,
  outcomeFor,
  type Outcome,
} from "@/lib/saveState";
import { keys, useAppSettings, useEntries, useInvalidate } from "@/lib/queries";
import { readStored, writeStored } from "@/lib/storage";
import { useAction } from "@/lib/useAction";
import { useTauriEvent } from "@/lib/useTauriEvent";
import type { ConflictChoice } from "@/types";
import type { SaveLocations } from "@/bindings/SaveLocations";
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
  const folder = useAction();
  const [scanning, setScanning] = useState(false);
  const [confirmDeleteAll, setConfirmDeleteAll] = useState(false);
  const [confirmBackupAll, setConfirmBackupAll] = useState(false);
  // Which game "Back up all" is on, shown in its dialog while it works through the list.
  const [backingUp, setBackingUp] = useState<{ done: number; total: number; title: string } | null>(
    null,
  );
  const [notice, setNotice] = useState<string | null>(null);
  const deleteAll = useAction();

  async function deleteAllSaves() {
    const count = await deleteAll.run(() => backend.deleteAllSaves());
    if (count === undefined) return;
    setConfirmDeleteAll(false);
    setNotice(`Deleted ${plural(count, "save")}.`);
    await invalidate(keys.saveVersionsAll, keys.saveOverviewAll);
  }
  const entries = useEntries();
  const covers = useMemo(() => new Map(entries.data?.map(e => [e.game.id, e.coverUrl])), [entries.data]);
  const destination = settings.data && DESTINATION[settings.data.saveBackend];

  function openFolder(gameId: number, probe: boolean, pick: (where: SaveLocations) => string | null, none: string) {
    void folder.run(async () => {
      const path = pick(await backend.saveLocations(gameId, probe));
      if (path) await backend.openFolder(path);
      else folder.setError(none);
    });
  }

  /** The saves folder itself, which is the same for every game on this PC. */
  const openSavesFolder = () =>
    openFolder(rows[0]?.gameId ?? 0, false, (where) => where.savesRoot, "Nothing has been backed up on this PC yet.");

  /** Where this game's saves actually are, which needs a scan to answer. */
  const openGameSaves = (gameId: number) =>
    openFolder(
      gameId,
      true,
      (where) => where.detected[0] ?? where.prefixHome ?? where.staging ?? where.savesRoot,
      "No save folder has been found for this game yet.",
    );

  const refresh = useCallback(() => {
    void invalidate(keys.saveOverviewAll);
  }, [invalidate]);

  useTauriEvent("save-state", refresh);

  // What the last press did, per game: without it a success and a failure look the same.
  const [outcome, setOutcome] = useState<Record<number, Outcome | undefined>>({});

  /** Answers whether it did what was asked. */
  async function run(gameId: number, action: () => Promise<unknown>): Promise<boolean> {
    const show = (result?: Outcome) => setOutcome((current) => ({ ...current, [gameId]: result }));
    setBusy((current) => new Set(current).add(gameId));
    show();
    try {
      const result = outcomeFor(await action());
      if (result) show(result);
      refresh();
      return result?.ok ?? true;
    } catch (error) {
      show({ text: messageOf(error), ok: false });
      return false;
    } finally {
      setBusy((current) => new Set([...current].filter((id) => id !== gameId)));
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
      `Backed up ${plural(done, "game")}.` +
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
            { label: "Open backups folder", onSelect: () => openSavesFolder() },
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

        {folder.error && (
          <p role="alert" className="mb-3 text-[0.6875rem] text-warning-600">
            {folder.error}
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
                onRestore={(saveId) => run(row.gameId, () => backend.restoreSaves(row.gameId, saveId))}
                onResolve={() => setConflictGameId(row.gameId)}
                onIdentify={() => setIdentifyGameId(row.gameId)}
                onEditPaths={() => void paths.open(row.gameId)}
                expanded={expanded === row.gameId}
                onToggle={() =>
                  setExpanded((current) => (current === row.gameId ? null : row.gameId))
                }
                onOpenFolder={() => openGameSaves(row.gameId)}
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
        <ConfirmDialog
          title={backingUp ? "Backing up saves" : `Back up ${plural(backupTargets.length, "game")}?`}
          body={
            backingUp
              ? `Backing up ${backingUp.title}, ${backingUp.done + 1} of ${backingUp.total}…`
              : <>Back up installed games to {destination ?? "your save location"}, including games hidden by filters.
                Unchanged saves and newer versions elsewhere are skipped.
                {backupTargets.some(row => row.localOnly) && " Games no longer on the server keep their backups on this PC."}</>
          }
          variant="primary"
          icon="cloud"
          autoFocus={false}
          busy={backingUp !== null}
          confirmLabel={backingUp ? "Backing up…" : "Back up all"}
          onConfirm={() => void backupAll()}
          onCancel={() => setConfirmBackupAll(false)}
        />
      )}

      {confirmDeleteAll && (
        <ConfirmDialog
          title="Delete all saves?"
          body="Every stored save goes, for every game, including games not installed here. They cannot be recovered. The save files on this PC stay where they are."
          icon="close"
          autoFocus={false}
          busy={deleteAll.busy}
          error={deleteAll.error}
          confirmLabel={deleteAll.busy ? "Deleting…" : "Delete all saves"}
          onConfirm={() => void deleteAllSaves()}
          onCancel={() => setConfirmDeleteAll(false)}
        />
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

/** Games whose saves need the user to decide something, for the sidebar badge. */
export function countNeedingAttention(rows?: SaveOverviewRow[]): number {
  // The same games as the Review button, so the two never disagree.
  return (rows ?? []).filter((row) => saveFilter(row) === "Review").length;
}

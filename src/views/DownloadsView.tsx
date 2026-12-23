import { useMemo, useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { useNavigate } from "react-router-dom";
import { Alert } from "@/components/Alert";
import { ConfirmDialog } from "@/components/ConfirmDialog";
import { WaitingQueue } from "@/components/WaitingQueue";
import { DownloadProvider } from "@/components/DownloadProvider";
import { FolderActions } from "@/components/FolderActions";
import { InstallDialog } from "@/components/InstallDialog";
import { SpeedLimit, labelFor } from "@/components/SpeedLimit";
import { Modal, ModalFooter, ModalHeader } from "@/components/Modal";
import { UntrackedFolders } from "@/components/UntrackedFolders";
import { Button, Select } from "@/components/ui";
import { isInDownloads, isStopped, needsChooser, primaryAction } from "@/lib/actions";
import { backend } from "@/lib/backend";
import { formatBytes, formatEta, formatInstallProgress, formatSpeed } from "@/lib/format";
import { outOfSpace } from "@/lib/diskUsage";
import { messageOf } from "@/lib/errors";
import type { LibraryEntry } from "@/types";
import { Empty, NoMatch } from "@/components/Empty";
import { keys, useEntries, useAppSettings } from "@/lib/queries";
import { useRescanOnOpen } from "@/lib/rescan";
import { usePreloaded } from "@/lib/usePreloaded";
import { GameListHeader, GameRow, ListFilters, RowText, type Tone } from "@/components/GameList";

const FILTERS = ["Active", "Waiting", "Paused", "Ready", "Failed"] as const;
type Filter = typeof FILTERS[number];

function group({ state }: LibraryEntry): Filter {
  switch (state.kind) {
    case "queued": return "Waiting";
    case "paused": return "Paused";
    case "failed": return "Failed";
    case "downloaded":
    case "extracted": return "Ready";
    default: return "Active";
  }
}

/** Waiting jobs may already have a partial file, so these are estimates. */
function queueEstimate(rows: LibraryEntry[], paused: boolean) {
  let bytes = 0, speed = 0;
  for (const { game, state } of rows) {
    if (state.kind === "queued") {
      if (!game.metadata.fileSize) return null;
      bytes += game.metadata.fileSize;
    } else if (state.kind === "downloading") {
      if (!state.totalBytes) return null;
      bytes += Math.max(0, state.totalBytes - state.receivedBytes);
      speed += state.bytesPerSecond;
    }
  }
  if (!bytes) return null;
  const eta = paused ? null : formatEta(0, bytes, speed);
  return [`About ${formatBytes(bytes)}`, eta].filter(Boolean).join(", ");
}

/** How many games the "Remove stopped" dialog names before it counts the rest. */
const NAMED = 6;

/** Transfers in progress, and finished downloads awaiting the separate decision to install. */
export function DownloadsView() {
  const entries = useEntries();
  const settings = useAppSettings();
  const queue = (action: string, id?: number, limit?: number, anchorId?: number) => run(async () => {
    await backend.changeQueue(action, id, limit, anchorId);
    await Promise.all([settings.refetch(), entries.refetch()]);
  });
  // Inspecting the download first, so the dialog opens complete.
  const install = usePreloaded((entry: LibraryEntry) => backend.installOptions(entry.game.id));
  const [deleting, setDeleting] = useState<LibraryEntry | null>(null);
  const [cancelling, setCancelling] = useState<LibraryEntry | null>(null);
  const [clearing, setClearing] = useState<LibraryEntry[] | null>(null);
  const [removing, setRemoving] = useState(false);
  const [query, setQuery] = useState("");
  const [error, setError] = useState<string | null>(null);
  const queryClient = useQueryClient();

  useRescanOnOpen();

  async function confirmDelete() {
    const target = deleting;
    setDeleting(null);
    if (!target) return;
    try {
      await backend.deleteDownload(target.game.id);
      await queryClient.invalidateQueries({ queryKey: ["entries"] });
    } catch (e) {
      setError(messageOf(e));
    }
  }

  const rows = useMemo(
    () => (entries.data ?? []).filter(isInDownloads),
    [entries.data],
  );

  const waiting = rows.filter(e => e.state.kind === "queued").sort((a,b) =>
    (a.state.kind === "queued" ? a.state.position : 0) - (b.state.kind === "queued" ? b.state.position : 0));
  const [filter, setFilter] = useState<Filter | null>(null);
  const [transfers, setTransfers] = useState(false);
  const paused = settings.data?.queuePaused ?? false;
  const limit = settings.data?.downloadLimitKib ?? 0;
  const needle = rows.length ? query.trim().toLowerCase() : "";
  const matches = rows.filter(e => e.game.title.toLowerCase().includes(needle));
  const counts = FILTERS.map(label => ({ label, count: matches.filter(e => group(e) === label).length }));
  const active = counts.some(c => c.label === filter && c.count) ? filter : null;
  const shown = active ? matches.filter(e => group(e) === active) : matches;
  const current = shown.filter(e => e.state.kind !== "queued");
  const waitingCount = shown.length - current.length;
  const estimate = !active && !needle && queueEstimate(rows, paused);
  const stopped = shown.filter(e => isStopped(e) || (paused && e.state.kind === "queued"));
  const canPause = rows.some(e => ["downloading", "queued"].includes(e.state.kind));
  const canResume = paused || rows.some(e => e.state.kind === "paused");
  const header = (
    <GameListHeader page="downloads" query={query}
      onSearch={rows.length ? value => { setQuery(value); setFilter(null); } : undefined}
      error={error ?? (entries.error ? messageOf(entries.error) : null)}
      actions={<>
        {canResume && (paused || !canPause) ? (
          <Button variant="primary" onClick={() => void queue("resume")}>Resume all</Button>
        ) : canPause && <Button onClick={() => void queue("pause")}>Pause all</Button>}
        <FolderActions folder="downloads" needle={needle} onError={setError}
          items={[
            ...(canResume && !paused && canPause ? [
              { label: "Resume all", onSelect: () => void queue("resume") },
            ] : []),
            ...(stopped.length ? [{
              label: removing ? "Removing…" : "Remove stopped",
              disabled: removing, destructive: true, onSelect: () => setClearing(stopped),
            }] : []),
          ]} />
      </>}>
      <ListFilters label="Filter downloads" total={matches.length} counts={counts}
        active={active} onChange={setFilter}>
        <Button icon="filter" aria-label="Transfer settings" title="Transfer settings" onClick={() => setTransfers(true)}>
          <span className="transfer-label">Transfer settings</span>
          {limit > 0 && <span>{labelFor(limit)}</span>}
        </Button>
      </ListFilters>
      {transfers && (
        <Modal label="Transfer settings" onDismiss={() => setTransfers(false)}>
          <ModalHeader title="Transfer settings" description="Changes apply immediately. The speed limit applies to each download." />
          <div className="flex flex-col gap-4 px-5 pb-5 text-xs">
            <DownloadProvider onError={setError} />
            <SpeedLimit onError={setError} />
            <label className="flex items-center gap-2">Simultaneous downloads
              <Select value={settings.data?.parallelDownloads ?? 1}
                onChange={e => void queue("limit", undefined, Number(e.target.value))}>
                {[1,2,3,4].map(n => <option key={n}>{n}</option>)}
              </Select>
            </label>
            {error && <Alert inline>{error}</Alert>}
          </div>
          <ModalFooter><Button variant="primary" onClick={() => setTransfers(false)}>Done</Button></ModalFooter>
        </Modal>
      )}
    </GameListHeader>
  );

  if (entries.isLoading) {
    return (
      <>
        {header}
        <Empty icon="download" title="Loading…">Reading your library.</Empty>
      </>
    );
  }

  if (rows.length === 0) {
    return (
      <>
        {header}
        <Empty icon="download" title="No downloads">
          Downloads appear here and stay until you install them.
        </Empty>
        <div className="px-6 pb-5">
          <UntrackedFolders folder="downloads" />
        </div>
      </>
    );
  }

  // Awaited throughout: a dropped rejection leaves the click doing nothing, saying nothing
  // and logging nothing.
  async function run(work: () => Promise<unknown>) {
    setError(null);
    try {
      await work();
    } catch (e) {
      setError(messageOf(e));
    }
  }

  // The download folder specifically, even for a game installed elsewhere too.
  const openFolder = (gameId: number) => run(() => backend.openGameFolder(gameId, "downloads"));
  // Windows will not let this app elevate a program itself, so the retry goes back out
  // through the shell and Windows shows its own consent dialog.
  const runAsAdministrator = (gameId: number) =>
    run(async () => {
      await backend.runSetupElevated(gameId);
      await queryClient.invalidateQueries({ queryKey: keys.entries });
    });
  const pauseDownload = (entry: LibraryEntry) => run(() => backend.pauseDownload(entry.game.id));
  const resumeDownload = (entry: LibraryEntry) => run(() => backend.startDownload(entry.game.id));
  function confirmCancel() {
    const target = cancelling;
    setCancelling(null);
    if (target) void run(() => backend.cancelDownload(target.game.id));
  }
  async function removeStopped(targets: LibraryEntry[]) {
    setClearing(null);
    setRemoving(true);
    const failures: string[] = [];
    const attempt = async (entry: LibraryEntry, work: Promise<unknown>) => {
      try {
        await work;
      } catch (e) {
        failures.push(`${entry.game.title}: ${messageOf(e)}`);
      }
    };
    await run(async () => {
      for (const entry of targets.filter(e => e.state.kind === "queued")) {
        await attempt(entry, backend.changeQueue("remove", entry.game.id));
      }
      // Read again: one that left the queue can hold files, and another may have been resumed.
      const now = await entries.refetch({ throwOnError: true });
      const ids = new Set(targets.map(e => e.game.id));
      for (const entry of (now.data ?? []).filter(e => ids.has(e.game.id) && isStopped(e))) {
        const remove = entry.state.kind === "paused" ? backend.cancelDownload : backend.deleteDownload;
        await attempt(entry, remove(entry.game.id));
      }
      await entries.refetch();
    });
    if (failures.length > 0) setError(`Could not remove ${failures.join(" ")}`);
    setRemoving(false);
  }
  const stopInstall = (entry: LibraryEntry) => run(() => backend.stopGame(entry.game.id));

  return (
    <>
    {header}
    <div data-download-scroll className="game-body">
      {paused && <p role="status" className="mb-2 text-sm text-warning-600">Queue paused</p>}
      {current.length > 0 && <div className="game-list">
        {current.map(entry => (
          <DownloadRow
            key={entry.game.id}
            entry={entry}
            onInstall={(target) => void run(() => install.open(target))}
            opening={install.loading?.game.id === entry.game.id}
            onDelete={setDeleting}
            onPause={pauseDownload}
            onResume={resumeDownload}
            onCancel={setCancelling}
            onStopInstall={stopInstall}
            onOpenFolder={openFolder}
            onElevate={runAsAdministrator}
            onRun={(work) => void run(work)}
          />
        ))}
      </div>}
      {waitingCount > 0 && (
        <>
          <div className="my-3 flex items-center justify-between gap-2">
            <h3 className="text-sm font-semibold">Waiting ({waitingCount})</h3>
            {estimate && <span className="text-xs text-foreground/70" title="Estimated for active and waiting downloads at the current speed, excluding paused downloads">
              Active and waiting • {estimate}
            </span>}
          </div>
          <WaitingQueue key={needle ? "search" : "order"} entries={waiting} needle={needle}
            onChange={(action, id, anchor) => queue(action, id, undefined, anchor)} />
        </>
      )}
      {shown.length === 0 && <NoMatch>No download matches "{query.trim()}"</NoMatch>}
      <UntrackedFolders folder="downloads" needle={needle} />

      {install.opened && (
        <InstallDialog
          entry={install.opened.target}
          plan={install.opened.data}
          onClose={install.close}
        />
      )}

      {cancelling && (
        <ConfirmDialog
          title={`Cancel the download of ${cancelling.game.title}?`}
          body={<>What has arrived so far is deleted. Pause keeps it instead.</>}
          confirmLabel="Cancel download"
          onConfirm={confirmCancel}
          onCancel={() => setCancelling(null)}
        />
      )}

      {clearing && (
        <ConfirmDialog
          title={`Remove ${clearing.length} stopped ${clearing.length === 1 ? "download" : "downloads"}?`}
          body={<StoppedList entries={clearing} search={needle && query.trim()} filter={active} />}
          confirmLabel="Remove stopped"
          onConfirm={() => void removeStopped(clearing)}
          onCancel={() => setClearing(null)}
        />
      )}

      {deleting && (
        <ConfirmDialog
          title={`Delete the download for ${deleting.game.title}?`}
          body={
            <>
              The download folder goes, with the archive and anything unpacked from it.
              Installed games stay, and you can download again later.
            </>
          }
          confirmLabel="Delete download"
          onConfirm={() => void confirmDelete()}
          onCancel={() => setDeleting(null)}
        />
      )}
    </div>
    </>
  );
}

/** What "Remove stopped" is about to take away. */
function StoppedList({ entries, search, filter }: {
  entries: LibraryEntry[];
  search: string;
  filter: Filter | null;
}) {
  const waiting = entries.filter((e) => e.state.kind === "queued").length;
  const more = entries.length - NAMED;
  return (
    <>
      <ul className="my-2 text-foreground/80">
        {entries.slice(0, more > 1 ? NAMED : entries.length).map(({ game }) => (
          <li key={game.id} className="truncate">{game.title}</li>
        ))}
        {more > 1 && <li>{more} more</li>}
      </ul>
      {search && <p>Only downloads matching "{search}" are included.</p>}
      {filter && <p>Only downloads shown under {filter} are included.</p>}
      {waiting > 0 && (
        <p>
          {waiting === entries.length ? "They leave the queue" : `${waiting} of them ${waiting === 1 ? "leaves" : "leave"} the queue`}
          , which is paused.
        </p>
      )}
      <p>
        What has arrived so far is deleted. Finished downloads and installed games stay, and you
        can download these again later.
      </p>
    </>
  );
}

function DownloadRow({
  entry,
  onInstall,
  onDelete,
  onPause,
  onResume,
  onCancel,
  onStopInstall,
  onOpenFolder,
  onElevate,
  onRun,
  opening,
}: {
  entry: LibraryEntry;
  /** The install dialog is loading for this row. */
  opening: boolean;
  onInstall: (entry: LibraryEntry) => void;
  onDelete: (entry: LibraryEntry) => void;
  onPause: (entry: LibraryEntry) => void;
  onResume: (entry: LibraryEntry) => void;
  onCancel: (entry: LibraryEntry) => void;
  onStopInstall: (entry: LibraryEntry) => void;
  onOpenFolder: (gameId: number) => void;
  onElevate: (gameId: number) => void;
  onRun: (work: () => Promise<unknown>) => void;
}) {
  const { game, state } = entry;
  const action = primaryAction(state);
  const navigate = useNavigate();
  // A plain "Retry install" would fail in exactly the same way, so when Windows asked
  // for administrator rights that is the button offered instead.
  const needsElevation = state.kind === "failed" && Boolean(state.elevationRequired);

  const [expanded, setExpanded] = useState(false);
  const progress = state.kind === "installing" || state.kind === "preparing" ? state.progress : undefined;
  const transfer = state.kind === "downloading" || state.kind === "paused";
  const bar = transfer || state.kind === "extracting" || state.kind === "installing" || progress;
  const percent = progressPercent(entry);
  const ready = state.kind === "downloaded" || state.kind === "extracted";
  const tone: Tone = state.kind === "failed" ? "error" : ready ? "success"
    : state.kind === "paused" ? "muted" : "active";
  const status = ready ? "Ready" : state.kind === "downloading" ? "Downloading"
    : state.kind === "paused" ? "Paused" : statusText(entry);

  function details() {
    switch (state.kind) {
      case "downloading":
      case "paused":
        return [
          state.totalBytes ? statusText(entry) : formatBytes(state.receivedBytes),
          state.kind === "downloading" && formatSpeed(state.bytesPerSecond),
        ].filter(Boolean).join(" • ");
      case "extracting": return `${Math.round(state.percent)}%`;
      case "installing":
      case "preparing": return [
        state.kind === "installing" ? state.step : state.message,
        (progress || state.kind === "installing") && formatInstallProgress(progress),
        progress?.bytesPerSecond && formatSpeed(progress.bytesPerSecond),
      ].filter(Boolean).join(" • ");
      case "failed": return state.message;
      default: return statusText(entry);
    }
  }

  return (
    <article>
      <GameRow title={game.title} url={entry.coverUrl} status={status} tone={tone}
        statusDetail={state.kind === "downloading" ? formatEta(state.receivedBytes, state.totalBytes, state.bytesPerSecond) : null}
        expanded={expanded} onToggle={() => setExpanded(!expanded)}
        toggleLabel={`${expanded ? "Hide" : "Show"} ${game.title} download details`}
        summary={<>
          <RowText full={expanded} error={state.kind === "failed"}>{details()}</RowText>
          {bar && (
            <span className="mt-2 block h-1.5 max-w-2xl overflow-hidden rounded-full bg-default-200">
              <span className={`block h-full rounded-full ${state.kind === "paused" ? "bg-foreground/40" : "bg-primary"} ${percent === undefined ? "animate-pulse" : ""}`}
                style={{ width: `${Math.min(100, percent ?? 100)}%` }} />
            </span>
          )}
          {transfer && !state.resumable && (
            <span className="mt-1 block text-warning-600" title="This server cannot resume downloads.">
              {state.kind === "paused" ? "Resuming starts it over." : "Cannot be resumed if paused."}
            </span>
          )}
        </>}
        action={<>
          {state.kind === "downloading" && <Button onClick={() => onPause(entry)}
            title={state.resumable ? undefined : "This server cannot resume downloads, so it will start over."}>Pause</Button>}
          {state.kind === "paused" && <Button variant="primary" onClick={() => onResume(entry)}>Resume</Button>}
          {state.kind === "installing" && <Button variant="destructive" onClick={() => onStopInstall(entry)}>Stop</Button>}
          {needsElevation ? (
            <Button variant="primary" onClick={() => onElevate(game.id)}>Run as administrator</Button>
          ) : (ready || state.kind === "failed") && (
            <Button variant="primary" disabled={opening} onClick={() => {
              if (needsChooser(state)) onInstall(entry);
              else onRun(() => action.run(game.id));
            }}>{opening ? "Inspecting…" : state.kind === "failed" ? "Retry" : action.label}</Button>
          )}
        </>}>
        <div className="flex flex-wrap items-center gap-2 border-t border-default-200/60 p-3">
          {needsElevation && <p className="w-full text-xs">Windows will ask for permission to change the system.</p>}
          <Button icon="folder" onClick={() => onOpenFolder(game.id)}>Open folder</Button>
          {state.kind === "failed" && outOfSpace(state.message) && (
            <Button icon="drive" onClick={() => navigate("/settings?tab=storage")}>Free up space</Button>
          )}
          {transfer && <Button className="ml-auto" variant="destructive" onClick={() => onCancel(entry)}>Cancel</Button>}
          {(ready || state.kind === "failed") && (
            <Button variant="destructive" className="ml-auto" onClick={() => onDelete(entry)}>Delete</Button>
          )}
        </div>
      </GameRow>
    </article>
  );
}

/** Undefined when the total is unknown, so the bar pulses. */
function progressPercent(entry: LibraryEntry): number | undefined {
  const { state } = entry;
  if (state.kind === "downloading" || state.kind === "paused") {
    return state.totalBytes > 0 ? (state.receivedBytes / state.totalBytes) * 100 : undefined;
  }
  if (state.kind === "extracting") return state.percent;
  const progress = state.kind === "installing" || state.kind === "preparing" ? state.progress : undefined;
  return progress && progress.totalBytes > 0
    ? (progress.receivedBytes / progress.totalBytes) * 100
    : undefined;
}

function statusText(entry: LibraryEntry): string {
  const { state } = entry;
  switch (state.kind) {
    case "downloading":
    case "paused":
      return `${formatBytes(state.receivedBytes)} of ${formatBytes(state.totalBytes)}`;
    case "downloaded":
      return `Ready to ${state.extractable ? "extract" : "install"} (${formatBytes(state.bytes)})`;
    case "extracting":
      return "Extracting";
    case "extracted":
      return state.setupCandidates.length > 1
        ? `Unpacked, ${state.setupCandidates.length} setups found`
        : state.setupCandidates.length > 0
          ? "Unpacked, setup found"
          : "Unpacked";
    case "installing":
      return "Installing";
    case "preparing":
      return "Preparing";
    case "failed":
      switch (state.stage) {
        case "install":
          return "Install failed";
        case "extract":
          return "Extract failed";
        default:
          return "Download failed";
      }
    default:
      return "";
  }
}

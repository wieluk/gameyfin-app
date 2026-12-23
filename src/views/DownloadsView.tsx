import { useMemo, useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { useNavigate } from "react-router-dom";
import { Alert } from "@/components/Alert";
import { ConfirmDialog } from "@/components/ConfirmDialog";
import { WaitingQueue } from "@/components/WaitingQueue";
import { DownloadProvider } from "@/components/DownloadProvider";
import { FolderActions } from "@/components/FolderActions";
import { InstallDialog } from "@/components/InstallDialog";
import { SpeedLimit } from "@/components/SpeedLimit";
import { TransferProgress } from "@/components/TransferProgress";
import { UntrackedFolders } from "@/components/UntrackedFolders";
import { Button, Select, TextInput, ViewHeader } from "@/components/ui";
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
import { PANEL_BODY } from "@/lib/ui";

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
  const installing = rows.filter(e => e.state.kind === "installing" || e.state.kind === "extracting").length;
  const paused = settings.data?.queuePaused;
  // Without downloads there is no search field, so what was typed must not hide anything.
  const needle = rows.length > 0 ? query.trim().toLowerCase() : "";
  const shown = rows.filter(e => e.game.title.toLowerCase().includes(needle));
  // A paused queue holds the waiting games too, so they count as stopped.
  const stopped = shown.filter(e => isStopped(e) || (paused && e.state.kind === "queued"));
  const header = (
    <ViewHeader
      title="Downloads"
      help="downloads"
      error={error}
      actions={
        <>
          {rows.length > 0 && (
            <TextInput
              icon="search"
              placeholder="Search"
              aria-label="Search downloads"
              value={query}
              onChange={(e) => setQuery(e.target.value)}
              className="w-36 lg:w-44"
            />
          )}
          {paused && <Button variant="primary" onClick={() => void queue("resume")}>Resume all</Button>}
          <DownloadProvider onError={setError} />
          <SpeedLimit />
          <FolderActions folder="downloads" needle={needle} onError={setError} />
        </>
      }
    />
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
    <div data-download-scroll className={PANEL_BODY}>
      <div className="mb-4 flex flex-wrap items-center gap-x-3 gap-y-2 text-xs text-foreground/70">
        <h3 className="font-semibold text-foreground">{paused ? "Queue paused" : "Download queue"}</h3>
        <span>{rows.filter(e => e.state.kind === "downloading").length} active, {waiting.length} waiting{installing > 0 && `, ${installing} installing`}</span>
        <div className="ml-auto flex flex-wrap items-center justify-end gap-2">
          <label className="flex items-center gap-2">Simultaneous
            <Select aria-label="Simultaneous downloads" value={settings.data?.parallelDownloads ?? 1}
              onChange={(e) => void queue("limit", undefined, Number(e.target.value))}>
              {[1,2,3,4].map(n => <option key={n}>{n}</option>)}
            </Select>
          </label>
          {!paused && <Button onClick={() => void queue("pause")}>Pause all</Button>}
          {!paused && rows.some(e => e.state.kind === "paused") && <Button onClick={() => void queue("resume")}>Resume all</Button>}
          {stopped.length > 0 && (
            <Button variant="destructive" disabled={removing} onClick={() => setClearing(stopped)}>
              {removing ? "Removing…" : "Remove stopped"}
            </Button>
          )}
        </div>
      </div>
      <div className="flex flex-col gap-3">
        {shown.filter(e => e.state.kind !== "queued").map((entry) => (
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
        {shown.some(e => e.state.kind === "queued") && (
          <WaitingQueue
            // Started afresh, so typing cannot strand a row that is being dragged.
            key={needle ? "search" : "order"}
            entries={waiting}
            needle={needle}
            onChange={(action, id, anchor) => queue(action, id, undefined, anchor)}
          />
        )}
      </div>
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
          body={<StoppedList entries={clearing} search={needle && query.trim()} />}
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
function StoppedList({ entries, search }: { entries: LibraryEntry[]; search: string }) {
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

  return (
    <article className="rounded-xl border border-default-200 bg-content1 p-4">
      <div className="mb-2 flex items-baseline justify-between gap-4">
        <h3 className="truncate text-sm font-medium text-foreground">{game.title}</h3>
        <span className="shrink-0 text-xs text-foreground/65">{statusText(entry)}</span>
      </div>

      {(state.kind === "downloading" ||
        state.kind === "paused" ||
        state.kind === "extracting" ||
        state.kind === "installing") && (
        <>
          <div className="h-1.5 overflow-hidden rounded-full bg-default-200">
            <div
              className={`h-full rounded-full ${
                state.kind === "downloading"
                  ? "bg-primary"
                  : state.kind === "paused"
                    ? "bg-foreground/40"
                    : "bg-warning"
              } ${progressPercent(entry) === undefined ? "animate-pulse" : ""}`}
              style={{ width: `${progressPercent(entry) ?? 100}%` }}
            />
          </div>
          <div className="mt-2 flex items-center justify-between gap-3 text-[0.6875rem] text-foreground/65">
            <span className="min-w-0 truncate">
              {state.kind === "downloading"
                ? formatSpeed(state.bytesPerSecond)
                : state.kind === "paused"
                  ? state.resumable
                    ? "Paused"
                    : "Paused. What arrived cannot be continued, so Resume starts over."
                  : state.kind === "extracting"
                  ? `${Math.round(state.percent)}%`
                  : [state.step, formatInstallProgress(state.progress)].filter(Boolean).join(", ")}
            </span>
            <div className="flex items-center gap-3">
              <span>
                {state.kind === "downloading"
                  ? (formatEta(state.receivedBytes, state.totalBytes, state.bytesPerSecond) ?? "")
                  : state.kind === "installing" && state.progress?.bytesPerSecond
                    ? formatSpeed(state.progress.bytesPerSecond)
                    : ""}
              </span>
              {/* Extraction always finishes, so it cannot be stopped; an installer can wedge,
                  so it can, and "Retry install" starts it over. */}
              {state.kind === "downloading" && (
                <Button
                  size="sm"
                  onClick={() => onPause(entry)}
                  title={
                    state.resumable
                      ? undefined
                      : "This server cannot resume downloads, so it will start over."
                  }
                >
                  Pause
                </Button>
              )}
              {state.kind === "paused" && (
                <Button size="sm" variant="primary" icon="download" onClick={() => onResume(entry)}>
                  Resume
                </Button>
              )}
              {(state.kind === "downloading" || state.kind === "paused") && (
                <Button size="sm" variant="destructive" onClick={() => onCancel(entry)}>
                  Cancel
                </Button>
              )}
              {state.kind === "installing" && (
                <Button size="sm" variant="destructive" onClick={() => onStopInstall(entry)}>
                  Stop
                </Button>
              )}
            </div>
          </div>
        </>
      )}

      {state.kind === "preparing" && (
        <div className="rounded-lg border border-primary/30 bg-primary/10 px-3 py-2 text-xs text-foreground/70">
          <p>{state.message}</p>
          {state.progress && (
            <div className="mt-2">
              <TransferProgress {...state.progress} />
            </div>
          )}
        </div>
      )}

      {state.kind === "failed" && (
        <Alert>
          {state.message}
          {needsElevation && (
            <span className="mt-1 block text-foreground/60">
              Windows asks for permission before an installer may change the system.
              Choosing this shows Windows&rsquo; own confirmation.
            </span>
          )}
        </Alert>
      )}

      {(state.kind === "downloaded" ||
        state.kind === "extracted" ||
        state.kind === "failed") && (
        <div className="mt-3 flex gap-2">
          {needsElevation ? (
            <Button variant="primary" icon="installed" onClick={() => onElevate(game.id)}>
              Run as administrator
            </Button>
          ) : (
            <Button
              variant="primary"
              icon={action.icon}
              disabled={opening}
              onClick={() => {
                // Extracting and installing both involve a choice; retrying a download
                // does not.
                if (needsChooser(state)) onInstall(entry);
                else onRun(() => action.run(game.id));
              }}
            >
              {opening ? "Inspecting…" : action.label}
            </Button>
          )}
          <Button icon="folder" onClick={() => onOpenFolder(game.id)}>
            Open folder
          </Button>
          {state.kind === "failed" && outOfSpace(state.message) && (
            <Button icon="drive" onClick={() => navigate("/settings?tab=storage")}>
              Free up space
            </Button>
          )}
          <Button variant="destructive" className="ml-auto" onClick={() => onDelete(entry)}>
            Delete
          </Button>
        </div>
      )}
    </article>
  );
}

/** Undefined when the total is unknown, so the bar pulses. */
function progressPercent(entry: LibraryEntry): number | undefined {
  const { state } = entry;
  if (state.kind === "downloading" || state.kind === "paused") {
    return state.totalBytes > 0 ? (state.receivedBytes / state.totalBytes) * 100 : 0;
  }
  if (state.kind === "extracting") return state.percent;
  const progress = state.kind === "installing" ? state.progress : undefined;
  return progress && progress.totalBytes > 0
    ? (progress.receivedBytes / progress.totalBytes) * 100
    : undefined;
}

function statusText(entry: LibraryEntry): string {
  const { state } = entry;
  switch (state.kind) {
    case "downloading":
      return `${formatBytes(state.receivedBytes)} of ${formatBytes(state.totalBytes)}`;
    case "paused":
      return `Paused, ${formatBytes(state.receivedBytes)} of ${formatBytes(state.totalBytes)}`;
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

import { MoveGame } from "@/components/MoveGame";
import { memo, useEffect, useMemo, useRef, useState } from "react";
import { useSearchParams } from "react-router-dom";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { Alert } from "@/components/Alert";
import { ExecutablePicker } from "@/components/ExecutablePicker";
import { FolderActions } from "@/components/FolderActions";
import { LaunchOptions, SetupOptions } from "@/components/GameOptions";
import { PrefixOptions } from "@/components/PrefixOptions";
import { LaunchAtEndHint, SetupPicker } from "@/components/SetupList";
import { ShortcutOptions } from "@/components/ShortcutOptions";
import { TransferProgress } from "@/components/TransferProgress";
import { useUninstall } from "@/components/useUninstall";
import { AssignDialog, UntrackedFolders } from "@/components/UntrackedFolders";
import { Button, Switch, Select } from "@/components/ui";
import { installedFiles, isInstalled } from "@/lib/actions";
import { backend } from "@/lib/backend";
import { formatBytes, formatInstallProgress, formatPlaytime } from "@/lib/format";
import { messageOf } from "@/lib/errors";
import { arranged, defaultSelection, remaining, runOrder, toggled } from "@/lib/setups";
import type { LibraryEntry } from "@/types";
import { Empty, NoMatch } from "@/components/Empty";
import { keys, useEntries } from "@/lib/queries";
import { useRescanOnOpen } from "@/lib/rescan";
import { GameListHeader, GameRow, ListFilters, type Tone } from "@/components/GameList";
import { useLibraryRoots } from "@/components/RootChooser";
import { sortEntries, SORT_LABELS } from "@/lib/sort";

const FILTERS = ["Running", "Needs setup", "Local only"] as const;
const SORTS = ["title", "recent", "playtime", "size"] as const;
type Filter = typeof FILTERS[number];

/** A prefix being set up or an installer running, but not a failed attempt. */
const isWorking = ({ state }: LibraryEntry) =>
  state.kind === "installed" && !!state.busy && state.busy.kind !== "failed";

function matchesFilter(entry: LibraryEntry, filter: Filter) {
  switch (filter) {
    case "Running": return entry.state.kind === "running";
    case "Needs setup": return entry.state.kind !== "running" && !isWorking(entry) && !installedFiles(entry.state).executable;
    case "Local only": return !!entry.localOnly;
  }
}

/** Games actually present on this machine and ready to play. */
export function InstalledView() {
  const entries = useEntries();
  const [error, setError] = useState<string | null>(null);
  // Set by a game's settings button in Library, so that game's row opens unfolded.
  const [params] = useSearchParams();
  const focused = Number(params.get("game")) || null;
  const [query, setQuery] = useState("");

  useRescanOnOpen();

  const [sort, setSort] = useState<typeof SORTS[number]>("title");
  const [filter, setFilter] = useState<Filter | null>(null);
  const roots = useLibraryRoots();
  const disk = useQuery({ queryKey: keys.diskUsage, queryFn: backend.diskUsage, enabled: sort === "size" });
  const sizeOf = useMemo(() => {
    // Under the game's id too, since a running game does not say where it is installed.
    const sizes = new Map<string | number | null, number | null>((disk.data ?? []).filter(item => item.category === "Games")
      .flatMap(item => [[item.gameId, item.bytes], [item.path, item.bytes]] as const));
    return (e: LibraryEntry) => sizes.get(installedFiles(e.state).path ?? e.game.id) ?? null;
  }, [disk.data]);
  const installed = useMemo(() => {
    const games = (entries.data ?? []).filter(isInstalled);
    if (sort !== "size") return sortEntries(games, sort, "asc");
    const size = (e: LibraryEntry) => sizeOf(e) ?? -1;
    return games.sort((a, b) => size(b) - size(a) || a.game.title.localeCompare(b.game.title));
  }, [entries.data, sort, sizeOf]);
  const needle = installed.length ? query.trim().toLowerCase() : "";
  const matches = installed.filter(e => e.game.title.toLowerCase().includes(needle));
  const counts = FILTERS.map(label => ({ label, count: matches.filter(e => matchesFilter(e, label)).length }));
  const active = counts.some(c => c.label === filter && c.count) ? filter : null;
  const visible = new Set(active ? matches.filter(e => matchesFilter(e, active)) : matches);
  const listError = entries.error ?? (sort === "size" ? disk.error : null);
  const header = (
    <GameListHeader page="installed" query={query}
      onSearch={installed.length ? value => { setQuery(value); setFilter(null); } : undefined}
      error={error ?? (listError ? messageOf(listError) : null)}
      actions={<FolderActions folder="installations" needle={needle} onError={setError} />}>
      {installed.length > 0 && (
        <ListFilters label="Filter installed games" total={matches.length} counts={counts}
          active={active} onChange={setFilter}>
          {sort === "size" && disk.isFetching && <span className="text-xs">Measuring…</span>}
          <Select aria-label="Sort installed games" value={sort} onChange={e => setSort(e.target.value as typeof sort)}>
            {SORTS.map(key => <option key={key} value={key}>{SORT_LABELS[key]}</option>)}
          </Select>
        </ListFilters>
      )}
    </GameListHeader>
  );

  if (entries.isLoading) {
    return (
      <>
        {header}
        <Empty icon="installed" title="Loading…">Reading your library.</Empty>
      </>
    );
  }

  if (installed.length === 0) {
    return (
      <>
        {header}
        <Empty icon="installed" title="Nothing installed yet">
          Download a game and install it from the Downloads tab.
        </Empty>
        <div className="px-6 pb-5">
          <UntrackedFolders folder="installations" />
        </div>
      </>
    );
  }

  return (
    <>
    {header}
    <div className="game-body">
      <div className="game-list" hidden={!visible.size}>
        {/* Hidden, not removed, so a row keeps its open options and any error while searching. */}
        {installed.map((entry) => (
          <InstalledRow
            key={entry.game.id}
            entry={entry}
            focused={entry.game.id === focused}
            hidden={!visible.has(entry)}
            roots={roots.data}
            size={sort === "size" ? sizeOf(entry) : undefined}
          />
        ))}
      </div>
      {!visible.size && <NoMatch>No installed game matches "{query.trim()}"</NoMatch>}
      <UntrackedFolders folder="installations" needle={needle} />
    </div>
    </>
  );
}

// Memoized so a progress update to one game redraws only its row.
const InstalledRow = memo(function InstalledRow({
  entry,
  focused,
  hidden,
  roots,
  size,
}: {
  entry: LibraryEntry;
  focused: boolean;
  hidden: boolean;
  roots?: { path: string }[];
  size?: number | null;
}) {
  const [linking, setLinking] = useState(false);
  const [expanded, setExpanded] = useState(focused);
  const row = useRef<HTMLElement>(null);
  useEffect(() => {
    if (focused) row.current?.scrollIntoView({ block: "start", behavior: "smooth" });
  }, [focused]);
  const [error, setError] = useState<string | null>(null);
  const queryClient = useQueryClient();

  // Awaited, so a failure shows an error instead of looking like nothing happened.
  async function run(work: () => Promise<unknown>) {
    setError(null);
    try {
      await work();
    } catch (e) {
      setError(messageOf(e));
    }
  }

  const uninstall = useUninstall(run);
  const play = () => run(() => backend.launch(entry.game.id));
  const runSetup = (setup: string) => run(() => backend.installSetups(entry.game.id, [setup]));
  // Rerun through the shell so Windows shows its consent dialog: the setup it refused, or the game.
  const runAsAdministrator = (stage: string) =>
    run(async () => {
      if (stage === "launch") await backend.launchElevated(entry.game.id);
      else await backend.runSetupElevated(entry.game.id);
      await queryClient.invalidateQueries({ queryKey: keys.entries });
    });

  const stop = () =>
    run(async () => {
      await backend.stopGame(entry.game.id);
      await queryClient.invalidateQueries({ queryKey: keys.entries });
    });
  const running = entry.state.kind === "running";
  // While it runs, the row says what is running and what it is running through.
  const nowRunning = entry.state.kind === "running" ? entry.state : null;
  // Read through the helper, so a game that failed to start keeps its Play button and its
  // executable picker instead of greying out.
  const { path, executable, setupCandidates: setups, stagingSetups, stagingPresent } =
    installedFiles(entry.state);
  // Offered dismissably, not done: deleting the leftover archive silently would be presumptuous.
  const [dismissedCleanup, setDismissedCleanup] = useState(false);
  // A prefix being set up, an installer running, or the last attempt's failure.
  const busy = entry.state.kind === "installed" ? (entry.state.busy ?? null) : null;
  const working = isWorking(entry);
  const canReclaim =
    entry.state.kind === "installed" && (entry.archivePresent || stagingPresent) && !dismissedCleanup;
  // Nothing to play until setup has run.
  const needsSetup = setups.length > 0 && !executable;
  // Why the last start failed, which this row would otherwise leave to Library to say.
  const launchFailure =
    entry.state.kind === "failed" && entry.state.stage === "launch" ? entry.state.message : null;

  const root = roots?.find(r =>
    path?.replaceAll("\\", "/").startsWith(r.path.replaceAll("\\", "/").replace(/\/$/, "") + "/Gameyfin/")
  )?.path;
  const [status, tone]: [string, Tone] = running ? ["Running", "active"]
    : launchFailure || busy?.kind === "failed" ? ["Failed", "error"]
    : working ? [busy?.kind === "installing" ? "Installing" : "Preparing", "active"]
    : !executable ? ["Needs setup", "warning"]
    : entry.localOnly ? ["Local only", "muted"] : ["Ready", "success"];
  const sizeText = size === null ? "Size unknown" : size !== undefined && formatBytes(size);
  const unfinished = !running && !executable;
  const summary = (unfinished && !working ? [
    needsSetup ? "Run setup to finish installing" : "Choose a launch file", sizeText,
  ] : [
    !unfinished && formatPlaytime(entry.minutesPlayed), nowRunning?.runtime ?? root, sizeText,
    entry.localOnly && "No longer on server",
    canReclaim && "Download can be removed",
  ]).filter(Boolean).join(" • ");

  function setup() {
    setExpanded(true);
    requestAnimationFrame(() => row.current?.querySelector<HTMLElement>(
      needsSetup ? "[data-setup] button" : "select:not(:disabled), [data-browse]",
    )?.focus());
  }

  return (
    <article ref={row} hidden={hidden}>
      <GameRow title={entry.game.title} url={entry.coverUrl} status={status} tone={tone}
        summary={<span className="block truncate" title={summary}>{summary}</span>}
        expanded={expanded} onToggle={() => setExpanded(!expanded)}
        toggleLabel={expanded ? "Hide options" : "Show options"}
        action={running ? (
          <Button variant="destructive" onClick={() => void stop()}>Stop</Button>
        ) : entry.state.kind === "failed" && entry.state.elevationRequired ? (
          <Button variant="primary" onClick={() => void runAsAdministrator("launch")}>Run as administrator</Button>
        ) : !executable ? (
          // While it installs, the progress below says all there is to say.
          !working && <Button variant="primary" onClick={setup}>Set up</Button>
        ) : (
          <Button variant="primary" icon="play" iconFilled disabled={working} onClick={() => void play()}>Play</Button>
        )}
      />

      {launchFailure && (
        <p
          role="alert"
          className="whitespace-pre-line wrap-break-word border-t border-danger/30 bg-danger/10 px-3 py-2 text-xs text-danger"
        >
          {launchFailure}
        </p>
      )}

      {expanded && needsSetup && (
        <div data-setup className="flex flex-wrap items-center gap-2 border-t border-warning/30 bg-warning/10 px-3 py-2">
          <span className="text-xs text-warning-600">
            This download contained a setup program. Run it to finish installing.
          </span>
          {setups.map((setup) => (
            <Button key={setup} size="sm" variant="primary" onClick={() => void runSetup(setup)}>
              Run {setup}
            </Button>
          ))}
        </div>
      )}

      {expanded && canReclaim && (
        <div className="flex flex-wrap items-center gap-2 border-t border-default-200/60 bg-default-100/50 px-3 py-2">
          <span className="text-xs text-foreground/60">
            This game is installed, so its{" "}
            {stagingPresent ? "unpacked files are" : "download is"} no longer needed.
          </span>
          <Button
            size="sm"
            onClick={async () => {
              try {
                if (stagingPresent) await backend.deleteStaging(entry.game.id);
                if (entry.archivePresent) await backend.deleteDownload(entry.game.id);
                await queryClient.invalidateQueries({ queryKey: keys.entries });
                await queryClient.invalidateQueries({ queryKey: keys.diskUsage });
              } catch (e) {
                setError(messageOf(e));
              }
            }}
          >
            Free up space
          </Button>
          <Button size="sm" variant="ghost" onClick={() => setDismissedCleanup(true)}>
            Keep it
          </Button>
        </div>
      )}

      {busy && (
        <div
          className={`border-t px-3 py-2 text-xs ${
            busy.kind === "failed"
              ? "border-danger/30 bg-danger/10 text-danger"
              : "border-primary/30 bg-primary/10 text-foreground/70"
          }`}
        >
          <p className="whitespace-pre-line wrap-break-word">
            {busy.kind === "installing"
              ? busy.step
                ? `Installing ${busy.step}…`
                : "Running a setup program…"
              : busy.message}
          </p>
          {busy.kind === "failed" && busy.elevationRequired && (
            <Button
              className="mt-2"
              size="sm"
              variant="primary"
              onClick={() => void runAsAdministrator(busy.stage)}
            >
              Run as administrator
            </Button>
          )}
          {busy.kind === "preparing" && busy.progress && (
            <div className="mt-2">
              <TransferProgress {...busy.progress} />
            </div>
          )}
          {busy.kind === "installing" && busy.progress && (
            <div className="mt-2">
              <TransferProgress {...busy.progress} label={formatInstallProgress(busy.progress)} />
            </div>
          )}
        </div>
      )}

      {error && (
        <p
          role="alert"
          className="border-t border-danger/30 bg-danger/10 px-3 py-2 text-xs text-danger"
        >
          {error}
        </p>
      )}

      {expanded && entry.localOnly && path && <div className="px-3 pb-3">
        <Button size="sm" disabled={!!busy || running} onClick={() => setLinking(true)}>Link to a server game</Button>
        {linking && <AssignDialog relink folder={{ path, name: entry.game.title, folder: "installations", bytes: 0, gameId: entry.game.id }}
          onClose={() => setLinking(false)}
          onAssigned={() => { void queryClient.invalidateQueries({queryKey: keys.entries}); }} />}
      </div>}
      {expanded && running && <p className="px-4 pb-3 text-xs">{nowRunning?.executable && `Running ${nowRunning.executable}. `}Stop the game to change its settings.</p>}
      {expanded && !running && (
        <Options
          entry={entry}
          installDir={path}
          current={executable ?? null}
          setups={setups}
          stagingSetups={stagingSetups}
          onUninstall={() => uninstall.ask(entry)}
        />
      )}

      {uninstall.dialog}
    </article>
  );
});

function Options({
  entry,
  installDir,
  current,
  setups,
  stagingSetups,
  onUninstall,
}: {
  entry: LibraryEntry;
  installDir: string | null;
  current: string | null;
  setups: string[];
  stagingSetups: string[];
  onUninstall: () => void;
}) {
  const gameId = entry.game.id;
  const [advanced, setAdvanced] = useState(false);
  const [shortcuts, setShortcuts] = useState(false);
  // Installers from the leftover download and the game's folder. The same name can be in both.
  const extraSetups = [...new Set([...setups, ...stagingSetups])];
  // A leftover download can hold programs no name gave away, listed under the setups.
  const downloadLeft = installedFiles(entry.state).stagingPresent;
  // Its own error line: the page-level error is far from this expanded row.
  const [folderError, setFolderError] = useState<string | null>(null);

  return (
    <div className="flex flex-col gap-3 border-t border-default-200/60 px-3 py-3">
      <ExecutablePicker gameId={gameId} installDir={installDir} current={current} />

      {installDir && (
        <div>
          <div className="float-right"><MoveGame entry={entry} /></div>
          <p className="mb-1 text-xs text-foreground/55">Installed at</p>
          <code className="block break-all text-[0.6875rem] text-foreground/60">{installDir}</code>
        </div>
      )}

      <div className="flex flex-wrap gap-2">
        <Button aria-expanded={advanced} pressed={advanced} onClick={() => setAdvanced(!advanced)}>
          Advanced launch settings
        </Button>
        <Button aria-expanded={shortcuts} pressed={shortcuts} onClick={() => setShortcuts(!shortcuts)}>
          Shortcuts
        </Button>
      </div>
      {advanced && <>
        <LaunchOptions gameId={gameId} title={entry.game.title} />
        <PrefixOptions gameId={gameId} title={entry.game.title} />
      </>}
      {shortcuts && <ShortcutOptions gameId={gameId} />}

      {(extraSetups.length > 0 || downloadLeft) && <InstalledSetups gameId={gameId} />}

      {folderError && <Alert inline>{folderError}</Alert>}

      <div className="flex gap-2">
        <Button
          icon="folder"
          onClick={async () => {
            // Awaited, so a rejection surfaces instead of the click doing nothing silently.
            setFolderError(null);
            try {
              await backend.openGameFolder(gameId, "installations");
            } catch (e) {
              setFolderError(messageOf(e));
            }
          }}
        >
          Open folder
        </Button>
        <Button variant="destructive" className="ml-auto" onClick={onUninstall}>
          Uninstall
        </Button>
      </div>
    </div>
  );
}

/**
 * Folded away: once a game is installed, running a setup again is the DLC and patch case.
 * Loaded when the row opens, so the list is ready by the time it is unfolded.
 */
function InstalledSetups({ gameId }: { gameId: number }) {
  const queryClient = useQueryClient();
  const setups = useQuery({
    queryKey: keys.setups(gameId),
    queryFn: () => backend.listSetups(gameId),
  });
  const [picked, setPicked] = useState<string[] | null>(null);
  // Off until asked for: a wizard shows what it installs and where.
  const [silent, setSilent] = useState(false);
  const [error, setError] = useState<string | null>(null);

  // Null until rearranged, so the plan's order stands.
  const [order, setOrder] = useState<string[] | null>(null);
  const list = arranged(setups.data ?? [], order);
  const selected = picked ?? defaultSelection(list);
  const left = remaining(list).length;
  const recognised = list.filter((s) => s.matched);
  const toggle = (path: string, on: boolean) => setPicked(toggled(list, selected, path, on));

  async function install() {
    setError(null);
    try {
      await backend.installSetups(gameId, runOrder(list, selected), silent);
      setPicked(null);
      await queryClient.invalidateQueries({ queryKey: keys.entries });
      await queryClient.invalidateQueries({ queryKey: keys.setups(gameId) });
    } catch (e) {
      setError(messageOf(e));
    }
  }

  if (setups.isLoading || list.length === 0) return null;

  return (
    <details className="rounded-lg border border-default-200/60 px-2.5 py-1.5">
      <summary className="cursor-pointer text-[0.6875rem] text-foreground/65">
        Setup programs{recognised.length > 0 ? ` (${recognised.length})` : ""}
        {left > 0 ? `, ${left} not installed` : ""}
      </summary>
      <p className="mt-2 text-[0.6875rem] leading-relaxed text-foreground/65">
        Installers that came with this game, usually DLC or patches. They install into the same
        folder, in the order shown.
      </p>
      <div className="mt-2">
        <SetupPicker setups={list} selected={selected} onToggle={toggle} onOrder={setOrder} />
      </div>
      <div className="mt-2 flex flex-wrap items-center gap-3">
        <Switch
          label="Install silently"
          checked={silent}
          onChange={setSilent}
          disabled={!list.some((s) => s.silent)}
        />
        <Button
          size="sm"
          variant="primary"
          className="ml-auto"
          disabled={selected.length === 0}
          onClick={() => void install()}
        >
          {selected.length > 1 ? `Install ${selected.length} setups` : "Install"}
        </Button>
      </div>
      {!silent && (
        <div className="mt-2">
          <LaunchAtEndHint />
        </div>
      )}
      {error && (
        <Alert inline className="mt-2">
          {error}
        </Alert>
      )}
      <div className="mt-2">
        <SetupOptions gameId={gameId} hint="Flags for the setup programs above." />
      </div>
    </details>
  );
}

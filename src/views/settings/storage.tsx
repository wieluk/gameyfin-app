import { useMemo, useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { useNavigate } from "react-router-dom";

import { ConfirmDialog } from "@/components/ConfirmDialog";
import { Icon } from "@/components/Icon";
import { MoveGame } from "@/components/MoveGame";
import { useLibraryRoots } from "@/components/RootChooser";
import { useUninstall } from "@/components/useUninstall";
import { Button } from "@/components/ui";
import type { DiskItem } from "@/bindings/DiskItem";
import { isInstalled } from "@/lib/actions";
import { backend, type LibraryRoot } from "@/lib/backend";
import { canDeleteDownload, CATEGORIES, categoryLabel, isLeftover, sum, usageByGame, type GameUsage } from "@/lib/diskUsage";
import { messageOf } from "@/lib/errors";
import { formatBytes } from "@/lib/format";
import { keys, useEntries, useInvalidate } from "@/lib/queries";
import { useAction } from "@/lib/useAction";
import { HINT } from "@/lib/ui";
import { SaveError, Section } from "./controls";

const COLORS: Record<string, string> = {
  Games: "bg-primary",
  Downloads: "bg-amber-400",
  Prefixes: "bg-violet-400",
  Saves: "bg-emerald-400",
};

/** The games folders, what fills them, and what can go. */
export function StorageSection() {
  const roots = useLibraryRoots();
  const entries = useEntries();
  const scan = useQuery({ queryKey: keys.diskUsage, queryFn: backend.diskUsage });
  const invalidate = useInvalidate();
  const action = useAction();
  const [deleting, setDeleting] = useState<DiskItem[] | null>(null);
  const uninstall = useUninstall(action.run);

  const byId = useMemo(() => new Map(entries.data?.map((e) => [e.game.id, e])), [entries.data]);
  const items = scan.data ?? [];
  const entryOf = (item: DiskItem) => (item.gameId === null ? undefined : byId.get(item.gameId));
  // Without the games nothing says which prefix is still in use.
  const leftovers = entries.data ? items.filter((item) => isLeftover(item, entryOf(item))) : [];
  const games = useMemo(() => usageByGame(scan.data ?? [], byId), [scan.data, byId]);
  const titleOf = (item: DiskItem) => games.find((g) => g.items.includes(item))?.title ?? item.path;

  function remove(targets: DiskItem[]) {
    setDeleting(null);
    void action.run(async () => {
      const failed: string[] = [];
      for (const item of targets) {
        try {
          if (item.category === "Prefixes") await backend.deletePrefix(item.gameId!, item.path);
          else await backend.deleteDownload(item.gameId!, item.path);
        } catch (e) {
          failed.push(`${titleOf(item)}: ${messageOf(e)}`);
        }
      }
      await invalidate(keys.diskUsage, keys.libraryRoots, keys.entries, keys.prefixes);
      if (failed.length) throw new Error(failed.join("\n"));
    });
  }

  return (
    <>
      <RootsSection
        roots={roots.data}
        loading={roots.isLoading}
        items={scan.data}
        measuring={scan.isFetching}
        onMeasure={() => void invalidate(keys.diskUsage, keys.libraryRoots)}
      />
      <SaveError error={action.error ?? (scan.error ? messageOf(scan.error) : null)} />

      {leftovers.length > 0 && (
        <Section title="Can be deleted">
          <div className="flex items-center justify-between gap-3">
            <p className="text-xs text-foreground/70">
              <strong className="text-sm font-semibold text-foreground">{formatBytes(sum(leftovers))}</strong> that no
              installed game needs.
            </p>
            {leftovers.length > 1 && (
              <Button variant="destructive" disabled={action.busy} onClick={() => setDeleting(leftovers)}>
                Delete all…
              </Button>
            )}
          </div>
          <ul className="divide-y divide-default-200/60">
            {leftovers.map((item) => (
              <li key={item.path} className="flex items-center gap-3 py-2 text-xs">
                <span className="min-w-0 flex-1" title={item.path}>
                  <span className="block truncate font-medium text-foreground">{titleOf(item)}</span>
                  <span className="block text-foreground/55">
                    {item.category === "Prefixes" ? "Prefix of a game that is not installed" : "Download of an installed game"}
                  </span>
                </span>
                <Size bytes={item.bytes} />
                <Button size="sm" variant="destructive" disabled={action.busy}
                  aria-label={`Delete the ${item.category === "Prefixes" ? "prefix" : "download"} of ${titleOf(item)}`}
                  onClick={() => setDeleting([item])}>
                  Delete
                </Button>
              </li>
            ))}
          </ul>
        </Section>
      )}

      <Section title="Games by size">
        {games.length === 0 ? (
          <p className={HINT}>{scan.isFetching ? "Measuring…" : "Nothing in the games folders yet."}</p>
        ) : (
          <ul className="divide-y divide-default-200/60">
            {games.map((game) => (
              <GameRow
                key={game.key}
                game={game}
                largest={games[0].bytes}
                busy={action.busy}
                onOpen={(path) => void action.run(() => backend.openFolder(path))}
                onDelete={(item) => setDeleting([item])}
                onUninstall={uninstall.ask}
              />
            ))}
          </ul>
        )}
      </Section>

      {uninstall.dialog}
      {deleting && <DeleteDialog items={deleting} titleOf={titleOf}
        onCancel={() => setDeleting(null)} onConfirm={() => remove(deleting)} />}
    </>
  );
}

function Size({ bytes }: { bytes: number | null }) {
  return (
    <span className="shrink-0 text-right text-xs font-medium tabular-nums text-foreground">
      {bytes === null ? "Unreadable" : formatBytes(bytes)}
    </span>
  );
}

function DeleteDialog({ items, titleOf, onConfirm, onCancel }: {
  items: DiskItem[];
  titleOf: (item: DiskItem) => string;
  onConfirm: () => void;
  onCancel: () => void;
}) {
  const prefixes = items.some((item) => item.category === "Prefixes");
  const [only] = items;
  const kind = prefixes ? "prefix" : "download";
  return (
    <ConfirmDialog
      title={items.length > 1 ? `Delete ${items.length} leftovers?` : `Delete the ${kind} of ${titleOf(only)}?`}
      body={<>
        <p>This frees {formatBytes(sum(items))}. Installed games and their save backups are kept.</p>
        {prefixes && (
          <p className="mt-2">
            Anything a game saved <em>inside</em> its prefix goes too, which for some Windows games includes
            save files.
          </p>
        )}
        <ul className="mt-2 max-h-40 overflow-y-auto">
          {items.map((item) => <li key={item.path} className="break-all font-mono text-[0.6875rem]">{item.path}</li>)}
        </ul>
      </>}
      confirmLabel={items.length > 1 ? "Delete all" : `Delete the ${kind}`}
      onConfirm={onConfirm}
      onCancel={onCancel}
    />
  );
}

function GameRow({ game, largest, busy, onOpen, onDelete, onUninstall }: {
  game: GameUsage;
  largest: number;
  busy: boolean;
  onOpen: (path: string) => void;
  onDelete: (item: DiskItem) => void;
  onUninstall: (entry: NonNullable<GameUsage["entry"]>) => void;
}) {
  const [open, setOpen] = useState(false);
  const navigate = useNavigate();
  const { entry } = game;
  // Those pages list what no game claims, and can link it to one.
  const unlinked = entry ? undefined : game.items.find((item) => item.category === "Games" || item.category === "Downloads");
  const installed = entry?.state.kind === "installed" ? entry : undefined;
  const download = canDeleteDownload(entry) ? game.items.find((item) => item.category === "Downloads") : undefined;
  return (
    <li className="py-1">
      <button type="button" aria-expanded={open} onClick={() => setOpen(!open)}
        className="flex w-full items-center gap-3 rounded-lg px-2 py-1.5 text-left hover:bg-default-100">
        <Icon name="chevron" className={`h-3.5 w-3.5 shrink-0 text-foreground/45 ${open ? "rotate-90" : ""}`} />
        <span className="min-w-0 flex-1">
          <span className="flex items-baseline justify-between gap-3">
            <span className="truncate text-sm font-medium text-foreground">{game.title}</span>
            <span className="shrink-0 text-xs font-medium tabular-nums text-foreground">
              {game.partial && game.bytes === 0 ? "Unreadable" : `${game.partial ? "At least " : ""}${formatBytes(game.bytes)}`}
            </span>
          </span>
          <span className="mt-1.5 flex h-1.5 overflow-hidden rounded-full bg-default-200/60">
            {CATEGORIES.map((name) => (
              <span key={name} className={COLORS[name]}
                style={{ width: `${largest ? (100 * sum(game.items.filter((i) => i.category === name))) / largest : 0}%` }} />
            ))}
          </span>
        </span>
      </button>

      {open && (
        <div className="mt-1 mb-2 ml-8 mr-2 flex flex-col gap-2">
          <ul className="flex flex-col gap-1.5">
            {game.items.map((item) => (
              <li key={item.path} className="flex items-center gap-2 text-xs">
                <span className={`size-2 shrink-0 rounded-full ${COLORS[item.category]}`} />
                <span className="min-w-0 flex-1">
                  <span className="block text-foreground/80">{categoryLabel(item.category)}</span>
                  <span className="block truncate font-mono text-[0.6875rem] text-foreground/45" title={item.path}>{item.path}</span>
                </span>
                <Size bytes={item.bytes} />
                <Button size="sm" icon="folder" aria-label={`Open the folder of ${categoryLabel(item.category).toLowerCase()} of ${game.title}`}
                  // Packed saves are a file, so the folder holding them opens instead.
                  onClick={() => onOpen(item.path.replace(/[\\/][^\\/]+\.zip$/i, ""))}>
                  Open
                </Button>
              </li>
            ))}
          </ul>
          {unlinked && (
            <div className="flex flex-wrap items-center gap-2">
              <Button size="sm" onClick={() => navigate(unlinked.category === "Downloads" ? "/downloads" : "/installed")}>
                Assign or delete…
              </Button>
              <span className={HINT}>No game in your library uses this folder.</span>
            </div>
          )}
          {entry && isInstalled(entry) && !installed && <p className={HINT}>Close the game to move or uninstall it.</p>}
          {(installed || download) && (
            <div className="flex flex-wrap gap-2">
              {installed && <MoveGame entry={installed} />}
              {download && <Button size="sm" variant="destructive" disabled={busy} onClick={() => onDelete(download)}>Delete download</Button>}
              {installed && (
                <Button size="sm" variant="destructive" disabled={busy || !!(entry?.state.kind === "installed" && entry.state.busy)}
                  onClick={() => onUninstall(installed)}>
                  Uninstall…
                </Button>
              )}
            </div>
          )}
        </div>
      )}
    </li>
  );
}

/** Each games folder with how full its drive is, and which one is the default. */
function RootsSection({ roots, loading, items, measuring, onMeasure }: {
  roots?: LibraryRoot[];
  loading: boolean;
  items?: DiskItem[];
  measuring: boolean;
  onMeasure: () => void;
}) {
  const invalidate = useInvalidate();
  const action = useAction();
  const [removing, setRemoving] = useState<string | null>(null);

  function run(work: () => Promise<void>) {
    return action.run(async () => {
      await work();
      // The wizard and the status card both read the primary folder.
      await invalidate(keys.libraryRoots, keys.diskUsage, keys.status, keys.settings);
    });
  }

  async function add() {
    const chosen = await backend.pickFolder();
    if (chosen) await run(() => backend.addLibraryRoot(chosen));
  }

  const list = roots ?? [];
  return (
    <Section title="Games folders" help="gamesFolders">
      {list.length === 0 && !loading && (
        <p className={HINT}>No folder yet. Add one and downloads will go there.</p>
      )}
      {list.map((root) => (
        <div key={root.path} className="rounded-lg border border-default-200 bg-content2 p-3">
          <div className="flex flex-wrap items-center gap-2">
            <Icon name="drive" className="h-4 w-4 shrink-0 text-foreground/55" />
            <code className="min-w-40 flex-1 truncate font-mono text-xs text-foreground" title={root.path}>{root.path}</code>
            {root.isDefault && (
              <span className="shrink-0 rounded-sm bg-primary/15 px-1.5 py-0.5 text-[0.625rem] text-primary">Default</span>
            )}
            <div className="flex flex-wrap gap-1.5">
              {!root.isDefault && (
                <Button size="sm" onClick={() => void run(() => backend.setDefaultLibraryRoot(root.path))}>Make default</Button>
              )}
              {root.exists && (
                <Button size="sm" icon="folder" onClick={() => void backend.openLibraryFolder("installations", root.path)}>
                  Open folder
                </Button>
              )}
              {list.length > 1 && (
                <Button size="sm" variant="destructive" onClick={() => setRemoving(root.path)}>Remove</Button>
              )}
            </div>
          </div>
          {root.exists
            ? <DriveBar root={root} items={items?.filter((item) => item.root === root.path)} />
            : <p className="mt-2 text-xs text-warning-600">This folder is missing. Its games return once it is back.</p>}
        </div>
      ))}

      <div className="flex flex-wrap gap-2 pt-1">
        <Button onClick={() => void add()}>Add a folder…</Button>
        <Button variant="ghost" icon="reset" disabled={measuring} onClick={onMeasure}>
          {measuring ? "Measuring…" : "Measure again"}
        </Button>
      </div>
      <SaveError error={action.error} />
      <p className={HINT}>With more than one folder you are asked which to use when a download starts.</p>

      {removing && (
        <ConfirmDialog
          title={`Stop using ${removing}?`}
          body={
            <>
              Gameyfin will forget this folder and stop looking in it. <em>Nothing on
              disk is deleted</em>, and adding it back later finds the games again.
            </>
          }
          confirmLabel="Remove from the list"
          onConfirm={() => {
            const target = removing;
            setRemoving(null);
            void run(() => backend.removeLibraryRoot(target));
          }}
          onCancel={() => setRemoving(null)}
        />
      )}
    </Section>
  );
}

/** The whole drive: what Gameyfin keeps by kind, everything else on it, and what is free. */
function DriveBar({ root, items }: { root: LibraryRoot; items?: DiskItem[] }) {
  const { freeBytes, totalBytes } = root;
  const used = sum(items ?? []);
  const parts = CATEGORIES.map((name) => ({
    name: name as string,
    color: COLORS[name],
    bytes: sum((items ?? []).filter((item) => item.category === name)),
  }));
  if (items && totalBytes !== null && freeBytes !== null) {
    parts.push({ name: "Other files", color: "bg-foreground/25", bytes: Math.max(0, totalBytes - freeBytes - used) });
  }
  const whole = totalBytes ?? used;
  const low = freeBytes !== null && totalBytes !== null && freeBytes < totalBytes / 20;
  return (
    <div className="mt-2">
      <div className="flex flex-wrap items-baseline justify-between gap-x-3 text-xs">
        <span className="text-foreground/70">{items ? `${formatBytes(used)} used by Gameyfin` : "Measuring…"}</span>
        <span className={low ? "font-medium text-warning-600" : "text-foreground/70"}>
          {freeBytes === null ? "Free space unknown" : `${formatBytes(freeBytes)} free`}
          {totalBytes !== null && ` of ${formatBytes(totalBytes)}`}
        </span>
      </div>
      <div className="my-2 flex h-2.5 overflow-hidden rounded-full bg-default-200" role="presentation">
        {parts.map((part) => (
          <span key={part.name} className={part.color} style={{ width: `${whole ? (100 * part.bytes) / whole : 0}%` }} />
        ))}
      </div>
      <ul className="flex flex-wrap gap-x-4 gap-y-1 text-[0.6875rem] text-foreground/65">
        {parts.filter((part) => part.bytes > 0).map((part) => (
          <li key={part.name} className="flex items-center gap-1.5">
            <span className={`size-2 rounded-full ${part.color}`} />
            {part.name} {formatBytes(part.bytes)}
          </li>
        ))}
      </ul>
    </div>
  );
}

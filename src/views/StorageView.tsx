import { useMemo, useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { useNavigate } from "react-router-dom";
import { Button, Select, ViewHeader } from "@/components/ui";
import { Icon } from "@/components/Icon";
import { ConfirmDialog } from "@/components/ConfirmDialog";
import { useAction } from "@/lib/useAction";
import type { DiskItem } from "@/bindings/DiskItem";
import { MoveGame } from "@/components/MoveGame";
import { useLibraryRoots } from "@/components/RootChooser";
import { backend } from "@/lib/backend";
import { formatBytes } from "@/lib/format";
import { useEntries } from "@/lib/queries";
import { messageOf } from "@/lib/errors";
import { PANEL_BODY } from "@/lib/ui";

const colors = { Games: "bg-primary", Downloads: "bg-amber-400", Prefixes: "bg-violet-400", Saves: "bg-emerald-400" };
const categories = Object.entries(colors);

export function StorageView() {
  const roots = useLibraryRoots();
  const entries = useEntries();
  const scan = useQuery({ queryKey: ["disk-usage"], queryFn: backend.diskUsage, refetchOnWindowFocus: false });
  const navigate = useNavigate();
  const [filter, setFilter] = useState("");
  const [drive, setDrive] = useState("");
  const byId = useMemo(() => new Map(entries.data?.map(e => [e.game.id, e])), [entries.data]);
  const items = scan.data ?? [];
  const visible = items.filter(i => (!filter || i.category === filter) && (!drive || i.root === drive));
  const action = useAction();
  const [deleting, setDeleting] = useState<DiskItem | null>(null);
  const error = action.error ?? scan.error ?? roots.error;
  function clean(item: DiskItem) {
    setDeleting(null);
    void action.run(async () => {
      await backend.deleteDownload(item.gameId!, item.path);
      await Promise.all([scan.refetch(), roots.refetch(), entries.refetch()]);
    });
  }
  return <>
    <ViewHeader title="Storage" error={error ? messageOf(error) : null} actions={
      <Button icon="reset" disabled={scan.isFetching} onClick={() => { void scan.refetch(); void roots.refetch(); }}>
        {scan.isFetching ? "Measuring…" : "Refresh"}
      </Button>
    } />
    <div className={PANEL_BODY}>
      <div className="grid gap-3 xl:grid-cols-2">
        {roots.data?.map(r => {
          const files = items.filter(i => i.root === r.path);
          const total = files.reduce((s,i) => s + (i.bytes ?? 0), 0);
          const segments = categories.map(([name,color]) => ({ name, color,
            bytes: files.reduce((s,i) => s + (i.category === name ? i.bytes ?? 0 : 0), 0) }));
          return <section key={r.path} className="rounded-xl border border-default-200 bg-content1 p-4">
            <h3 className="flex items-center gap-2 text-sm font-medium">
              <Icon name="drive" className="h-4 w-4 shrink-0 text-foreground/65" />
              <span className="truncate" title={r.path}>{r.path}</span>
              {r.isDefault && <span className="rounded bg-primary/10 px-2 py-0.5 text-xs text-primary">Default</span>}
            </h3>
            <div className="mt-4 flex flex-wrap items-baseline justify-between gap-2">
              <strong className="text-xl font-semibold">{scan.data && r.exists ? formatBytes(total) : "—"} <span className="text-xs font-normal text-foreground/65">in Gameyfin</span></strong>
              <span className="text-xs text-foreground/70">{!r.exists ? "Drive unavailable" : r.freeBytes === null ? "Free space unknown" : formatBytes(r.freeBytes) + " free"}</span>
            </div>
            <div className="my-3 flex h-2.5 overflow-hidden rounded-full bg-default-200">
              {segments.map(s => <div key={s.name} className={s.color} style={{width: (total ? 100*s.bytes/total : 0) + "%"}} />)}
            </div>
            <div className="flex flex-wrap gap-x-4 gap-y-1">
              {segments.map(s => <button key={s.name} className="flex items-center gap-1.5 text-xs text-foreground/70 hover:text-foreground"
                onClick={() => {setDrive(r.path); setFilter(s.name);}}>
                <span className={`h-2 w-2 rounded-full ${s.color}`} />{s.name} {formatBytes(s.bytes)}
              </button>)}
            </div>
          </section>;
        })}
      </div>
      <div className="mt-6 mb-3 flex flex-wrap items-center gap-2">
        <h3 className="mr-auto text-sm font-semibold">Largest first</h3>
        <Select aria-label="Games folder" className="max-w-60" value={drive} onChange={e => setDrive(e.target.value)}>
          <option value="">All folders</option>
          {roots.data?.map(r => <option key={r.path}>{r.path}</option>)}
        </Select>
        <Select aria-label="File category" value={filter} onChange={e => setFilter(e.target.value)}>
          <option value="">All categories</option>
          {categories.map(([name]) => <option key={name}>{name}</option>)}
        </Select>
      </div>
      <div className="divide-y divide-default-200 rounded-xl border border-default-200 bg-content1">
        {!visible.length && <p className="p-5 text-sm text-foreground/65">{scan.isFetching ? "Checking folder sizes…" : "No files here."}</p>}
        {visible.map(i => {
          const entry = i.gameId !== null ? byId.get(i.gameId) : undefined;
          const installed = entry?.state.kind === "installed" && entry.state.path === i.path;
          const canDelete = i.category === "Downloads" && entry && (entry.state.kind === "downloaded" ||
            entry.state.kind === "extracted" || (entry.state.kind === "installed" && !entry.state.busy &&
              (entry.archivePresent || entry.state.stagingPresent)));
          const route = i.category === "Saves" ? "/saves" : installed || (i.category === "Prefixes" && entry?.state.kind === "installed")
            ? "/installed?game=" + i.gameId : i.category === "Downloads" && entry?.state.kind === "installed" ? "/installed?game=" + i.gameId
            : i.category === "Downloads" ? "/downloads" : i.category === "Prefixes" ? "/settings?tab=compatibility" : "/installed";
          return <article key={i.path} className="flex items-center gap-3 px-4 py-3">
            <div className="min-w-0 flex-1">
              <h4 className="truncate text-sm font-medium">{entry?.game.title ?? i.path.split(/[\\/]/).pop()}</h4>
              <p className="truncate text-xs text-foreground/60" title={i.path}>{i.path}</p>
            </div>
            <span className="w-20 text-xs text-foreground/65">{i.category}</span>
            <strong className="w-20 text-right text-xs font-medium tabular-nums">{i.bytes === null ? "Unreadable" : formatBytes(i.bytes)}</strong>
            <div className="flex w-38 justify-end gap-2">
              {entry && installed && <MoveGame entry={entry} />}
              {canDelete && <Button size="sm" variant="destructive" disabled={action.busy} onClick={() => setDeleting(i)}>Delete</Button>}
              <Button size="sm" onClick={() => navigate(route)}>Manage</Button>
            </div>
          </article>;
        })}
      </div>
    </div>
    {deleting && <ConfirmDialog title="Delete download?" body={<>
      Remove the archive and unpacked files in this folder{deleting.bytes === null ? "" : ` (${formatBytes(deleting.bytes)})`}?
      <p className="my-2 break-all">{deleting.path}</p>
      Installed games and saves are kept.
    </>} confirmLabel="Delete download" onCancel={() => setDeleting(null)} onConfirm={() => clean(deleting)} />}
  </>;
}

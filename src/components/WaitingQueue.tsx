import { useEffect, useLayoutEffect, useRef, useState, type PointerEvent } from "react";
import { formatBytes } from "@/lib/format";
import type { LibraryEntry } from "@/types";
import { Icon } from "./Icon";
import { GameThumb } from "./GameList";
import { Button, Select } from "./ui";

type Change = "up" | "down" | "remove" | "before" | "after";
/** `grab` is how far below the row's top edge it was picked up. */
type Drag = { id: number; pointer: number; x: number; y: number; grab: number; startY: number; free: boolean };

/** How close to an edge the list scrolls, and how far a row picked up there must go first. */
const EDGE = 44;
const PULL = 12;

export function WaitingQueue({ entries, needle = "", onChange }: {
  /** The whole queue, also while searching, so the positions shown are the real ones. */
  entries: LibraryEntry[];
  /** Lower case. Only titles containing it are shown, without the controls for neighbours. */
  needle?: string;
  onChange: (action: Change, id: number, anchor?: number) => Promise<unknown>;
}) {
  const list = useRef<HTMLDivElement>(null);
  const drag = useRef<Drag | null>(null);
  const [source, setSource] = useState<number | null>(null);
  const [gap, setGap] = useState<number | null>(null);
  const [shift, setShift] = useState(0);

  function cancel() {
    drag.current = null;
    setSource(null);
    setGap(null);
    setShift(0);
  }

  const from = entries.findIndex(e => e.game.id === source);

  // Offsets ignore the transforms, so the rows moving aside do not disturb the measuring.
  function measure(x: number, y: number) {
    const rows = Array.from(list.current?.children ?? []) as HTMLElement[];
    const box = list.current?.getBoundingClientRect();
    if (!box || !rows[from]) return null;
    const at = rows.findIndex(row => y - box.top < row.offsetTop + row.offsetHeight / 2);
    // Overshooting the ends still means first or last; only leaving sideways calls it off.
    const slot = x < box.left || x > box.right ? null : at < 0 ? rows.length : at;
    return { rows, box, slot };
  }

  function follow() {
    const point = drag.current;
    const at = point && measure(point.x, point.y);
    if (!at) return;
    const row = at.rows[from];
    const end = at.rows[at.rows.length - 1];
    const top = point.y - at.box.top - point.grab;
    const last = end.offsetTop + end.offsetHeight - row.offsetHeight;
    setShift(Math.max(0, Math.min(top, last)) - row.offsetTop);
    setGap(at.slot);
  }

  useEffect(() => {
    if (source === null) return;
    if (from < 0) return cancel();
    const viewport = list.current?.closest("[data-download-scroll]");
    let frame = 0;
    function scroll() {
      const point = drag.current;
      if (!point || !viewport) return;
      const box = viewport.getBoundingClientRect();
      const distance = point.y < box.top + EDGE ? -9 : point.y > box.bottom - EDGE ? 9 : 0;
      // A row picked up at the edge scrolls nothing until it is pulled towards it.
      if (!distance || (point.y - point.startY) * Math.sign(distance) >= PULL) point.free = true;
      if (distance && point.free && point.x >= box.left && point.x <= box.right) {
        viewport.scrollTop += distance;
        follow();
      }
      frame = requestAnimationFrame(scroll);
    }
    const escape = (e: KeyboardEvent) => { if (e.key === "Escape") cancel(); };
    frame = requestAnimationFrame(scroll);
    window.addEventListener("keydown", escape);
    window.addEventListener("blur", cancel);
    return () => {
      cancelAnimationFrame(frame);
      window.removeEventListener("keydown", escape);
      window.removeEventListener("blur", cancel);
    };
  }, [source, from]);

  // A dropped row waits in its new place until the list itself has the new order.
  const order = entries.map(e => e.game.id).join();
  useLayoutEffect(() => { if (!drag.current) cancel(); }, [order]);

  function drop(e: PointerEvent) {
    const point = drag.current;
    if (!point || e.pointerId !== point.pointer) return;
    const at = measure(e.clientX, e.clientY);
    const slot = at?.slot ?? null;
    if (!at || slot === null || slot === from || slot === from + 1) return cancel();
    const down = slot > from;
    const anchor = down ? slot - 1 : slot;
    drag.current = null;
    setGap(slot);
    setShift(at.rows[anchor].offsetTop - at.rows[from].offsetTop);
    // Also when the change was refused: then the row goes back to where it was.
    void onChange(down ? "after" : "before", point.id, entries[anchor].game.id)
      .finally(() => { if (!drag.current) cancel(); });
  }

  /** How many places a row moves while the drag lasts. */
  function moved(index: number) {
    if (gap === null || from < 0) return 0;
    if (index === from) return (gap > from ? gap - 1 : gap) - from;
    if (index > from && index < gap) return -1;
    return index < from && index >= gap ? 1 : 0;
  }

  return (
    <div ref={list} className="relative flex flex-col gap-1" role="group" aria-label="Waiting downloads">
      {entries.map(({ game, coverUrl }, index) => {
        if (!game.title.toLowerCase().includes(needle)) return null;
        const held = source === game.id;
        const places = moved(index);
        return (
          <article key={game.id}
            style={held ? { transform: `translateY(${shift}px)` }
              : places ? { transform: `translateY(calc((100% + 0.25rem) * ${places}))` } : undefined}
            className={`relative flex items-center gap-2 rounded-xl border bg-content1 px-3 py-2 ${held
              ? "z-10 border-primary shadow-lg" : `border-default-200 ${source === null ? "" : "transition-transform duration-150"}`}`}>
            {entries.length > 1 && !needle && (
              <span data-queue-grip title={`Drag to reorder ${game.title}`}
                className="flex size-9 shrink-0 cursor-grab touch-none items-center justify-center rounded-lg text-foreground/60 hover:bg-default-100 hover:text-foreground active:cursor-grabbing"
                onPointerDown={e => {
                  if (!e.isPrimary || e.button !== 0 || drag.current) return;
                  e.preventDefault();
                  e.currentTarget.setPointerCapture(e.pointerId);
                  const grab = e.clientY - e.currentTarget.closest("article")!.getBoundingClientRect().top;
                  drag.current = { id: game.id, pointer: e.pointerId, x: e.clientX, y: e.clientY, grab, startY: e.clientY, free: false };
                  setGap(null);
                  setShift(0);
                  setSource(game.id);
                }}
                onPointerMove={e => {
                  if (drag.current?.pointer !== e.pointerId) return;
                  drag.current.x = e.clientX;
                  drag.current.y = e.clientY;
                  follow();
                }}
                onPointerUp={drop}
                onPointerCancel={cancel}
                onLostPointerCapture={() => { if (drag.current) cancel(); }}>
                <Icon name="grip" className="size-6 [&_path]:stroke-[3]" />
              </span>
            )}
            <span className="text-xs tabular-nums text-foreground/65">#{index + 1 + places}</span>
            <GameThumb title={game.title} url={coverUrl} />
            <h3 title={game.title} className="min-w-0 flex-1 truncate text-sm font-medium">{game.title}</h3>
            <span className="mr-2 text-xs text-foreground/65">{formatBytes(game.metadata.fileSize)}</span>
            {needle ? (
              <Button size="sm" disabled={!index} aria-label={`Move ${game.title} to the front`} onClick={() => void onChange("before", game.id, entries[0].game.id)}>Move to front</Button>
            ) : (
              <Select aria-label={`Move ${game.title}`} disabled={entries.length < 2}
                value="" onChange={event => {
                  const value = event.target.value;
                  if (value === "first") void onChange("before", game.id, entries[0].game.id);
                  if (value === "last") void onChange("after", game.id, entries[entries.length - 1].game.id);
                  if (value === "up" || value === "down") void onChange(value, game.id);
                }}>
                <option value="" disabled>Move</option>
                <option value="up" disabled={!index}>Up</option>
                <option value="down" disabled={index === entries.length - 1}>Down</option>
                <option value="first" disabled={!index}>To front</option>
                <option value="last" disabled={index === entries.length - 1}>To end</option>
              </Select>
            )}
            <Button size="sm" variant="destructive" onClick={() => void onChange("remove", game.id)}>Remove</Button>
          </article>
        );
      })}
    </div>
  );
}

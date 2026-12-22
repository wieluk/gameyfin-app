import { useEffect, useRef, useState, type PointerEvent } from "react";
import { formatBytes } from "@/lib/format";
import type { LibraryEntry } from "@/types";
import { Icon } from "./Icon";
import { Button } from "./ui";

type Change = "up" | "down" | "remove" | "before" | "after";
type Drag = { id: number; pointer: number; x: number; y: number };

export function WaitingQueue({ entries, onChange }: {
  entries: LibraryEntry[];
  onChange: (action: Change, id: number, anchor?: number) => void;
}) {
  const list = useRef<HTMLDivElement>(null);
  const drag = useRef<Drag | null>(null);
  const [source, setSource] = useState<number | null>(null);
  const [gap, setGap] = useState<number | null>(null);

  function cancel() {
    drag.current = null;
    setSource(null);
    setGap(null);
  }

  // The actual rows stay in place until the backend accepts the new order.
  function gapAt(x: number, y: number) {
    const group = list.current;
    if (!group) return null;
    const rect = group.getBoundingClientRect();
    if (x < rect.left || x > rect.right || y < rect.top - 12 || y > rect.bottom + 12) return null;
    const rows = Array.from(group.children);
    const at = rows.findIndex(row => {
      const box = row.getBoundingClientRect();
      return y < box.top + box.height / 2;
    });
    return at < 0 ? rows.length : at;
  }

  const from = entries.findIndex(e => e.game.id === source);
  useEffect(() => {
    if (source === null) return;
    if (from < 0) return cancel();
    const viewport = list.current?.closest("[data-download-scroll]");
    let frame = 0;
    function scroll() {
      const point = drag.current;
      if (!point || !viewport) return;
      const box = viewport.getBoundingClientRect();
      const distance = point.y < box.top + 44 ? -9 : point.y > box.bottom - 44 ? 9 : 0;
      if (distance && point.x >= box.left && point.x <= box.right) {
        viewport.scrollTop += distance;
        setGap(gapAt(point.x, point.y));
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

  function drop(e: PointerEvent) {
    const point = drag.current;
    if (!point || e.pointerId !== point.pointer) return;
    const slot = gapAt(e.clientX, e.clientY);
    cancel();
    if (slot === null || from < 0 || slot === from || slot === from + 1) return;
    const down = slot > from;
    onChange(down ? "after" : "before", point.id, entries[down ? slot - 1 : slot].game.id);
  }

  const line = gap === from || gap === from + 1 ? null : gap;
  return (
    <div ref={list} className="flex flex-col gap-3" role="group" aria-label="Waiting downloads">
      {entries.map(({ game }, index) => (
        <article key={game.id}
          className={`relative flex items-center gap-2 rounded-xl border bg-content1 px-3 py-2 ${source === game.id
            ? "border-primary/60 bg-primary/10 opacity-60" : "border-default-200"}`}>
          {line === index && <div className="absolute -top-2 inset-x-0 h-1 rounded-full bg-primary" />}
          {line === entries.length && index === entries.length - 1 &&
            <div className="absolute -bottom-2 inset-x-0 h-1 rounded-full bg-primary" />}
          {entries.length > 1 && (
            <span data-queue-grip title={`Drag to reorder ${game.title}`}
              className="flex size-9 shrink-0 cursor-grab touch-none items-center justify-center rounded-lg text-foreground/60 hover:bg-default-100 hover:text-foreground active:cursor-grabbing"
              onPointerDown={e => {
                if (!e.isPrimary || e.button !== 0 || drag.current) return;
                e.preventDefault();
                e.currentTarget.setPointerCapture(e.pointerId);
                drag.current = { id: game.id, pointer: e.pointerId, x: e.clientX, y: e.clientY };
                setSource(game.id);
              }}
              onPointerMove={e => {
                if (drag.current?.pointer !== e.pointerId) return;
                drag.current.x = e.clientX;
                drag.current.y = e.clientY;
                setGap(gapAt(e.clientX, e.clientY));
              }}
              onPointerUp={drop}
              onPointerCancel={cancel}
              onLostPointerCapture={cancel}>
              <Icon name="grip" className="size-6 [&_path]:stroke-[3]" />
            </span>
          )}
          <span className="text-xs tabular-nums text-foreground/65">#{index + 1}</span>
          <h3 title={game.title} className="min-w-0 flex-1 truncate text-sm font-medium">{game.title}</h3>
          <span className="mr-2 text-xs text-foreground/65">{formatBytes(game.metadata.fileSize)}</span>
          <Button size="sm" disabled={!index} aria-label={`Move ${game.title} up`} onClick={() => onChange("up", game.id)}>Up</Button>
          <Button size="sm" disabled={index === entries.length - 1} aria-label={`Move ${game.title} down`} onClick={() => onChange("down", game.id)}>Down</Button>
          <Button size="sm" variant="destructive" onClick={() => onChange("remove", game.id)}>Remove</Button>
        </article>
      ))}
    </div>
  );
}

import { formatBytes } from "@/lib/format";
import { useUpdateState } from "@/state/update";

/** How far along an install is: a bar, plus whatever the format could count. */
export function UpdateProgressBar({ wide = false }: { wide?: boolean }) {
  const progress = useUpdateState((state) => state.progress);
  const total = progress?.totalBytes ?? 0;
  const share =
    progress?.percent ?? (total > 0 ? ((progress?.receivedBytes ?? 0) / total) * 100 : null);
  const done = share === null ? null : Math.round(share);

  return (
    <span className={`flex gap-x-2 gap-y-1.5 ${wide ? "w-full flex-col" : "items-center"}`}>
      <span
        role="progressbar"
        aria-label="Update"
        aria-valuenow={done ?? undefined}
        className={`h-1.5 overflow-hidden rounded-full bg-default-200 ${wide ? "w-full" : "w-24"}`}
      >
        <span
          className={`block h-full rounded-full bg-primary ${done === null ? "progress-unknown" : ""}`}
          style={done === null ? undefined : { width: `${done}%` }}
        />
      </span>
      <span className="text-foreground/70 tabular-nums">
        {progress?.phase ?? "Starting…"}
        {done !== null && ` ${done}%`}
        {total > 0 && ` (${formatBytes(progress?.receivedBytes ?? 0)} of ${formatBytes(total)})`}
      </span>
    </span>
  );
}

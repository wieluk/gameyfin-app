import { formatBytes, formatSpeed, percentOf } from "@/lib/format";

/** The bar every download and install shares: percentage, speed and totals. */
export function TransferProgress({
  percent,
  receivedBytes = 0,
  totalBytes = 0,
  bytesPerSecond = 0,
  label,
}: {
  percent?: number;
  receivedBytes?: number;
  totalBytes?: number;
  bytesPerSecond?: number;
  label?: string;
}) {
  const done = percent ?? percentOf({ receivedBytes, totalBytes });
  const amount = totalBytes > 0
    ? `${formatBytes(receivedBytes)} of ${formatBytes(totalBytes)}`
    : receivedBytes > 0 && formatBytes(receivedBytes);

  return (
    <div>
      <div className="h-1.5 overflow-hidden rounded-full bg-default-200">
        <div
          className={`h-full rounded-full bg-primary ${done === undefined ? "progress-unknown" : ""}`}
          style={done === undefined ? undefined : { width: `${done}%` }}
        />
      </div>
      <div className="mt-1 flex justify-between text-[0.6875rem] text-foreground/65">
        <span>{label ?? (done === undefined ? "Working…" : `${Math.round(done)}%`)}</span>
        <span>
          {[bytesPerSecond > 0 && formatSpeed(bytesPerSecond), amount].filter(Boolean).join(", ")}
        </span>
      </div>
    </div>
  );
}

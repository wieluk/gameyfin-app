import { useState } from "react";
import { useQuery } from "@tanstack/react-query";

import { Alert } from "@/components/Alert";
import { TransferProgress } from "@/components/TransferProgress";
import { Button, FormField, Select, SwitchField } from "@/components/ui";
import { backend } from "@/lib/backend";
import { formatBytes, formatRelative } from "@/lib/format";
import { keys, useAppSettings, useInvalidate, useProtonStatus } from "@/lib/queries";
import { useAction } from "@/lib/useAction";
import { useTauriEvent } from "@/lib/useTauriEvent";
import { HINT } from "@/lib/ui";
import type { InstalledProton } from "@/bindings/InstalledProton";
import type { InstallerMemoryLimit } from "@/bindings/InstallerMemoryLimit";
import type { ProtonFamily } from "@/bindings/ProtonFamily";
import type { ProtonRelease } from "@/bindings/ProtonRelease";
import type { TransferProgress as Transfer } from "@/bindings/TransferProgress";
import { ActionError, Facts, Row, Section, useSettingSaver } from "./controls";

/** Proton, which runs Windows games, and the 32-bit support installers need. */
export function ProtonSection() {
  const invalidate = useInvalidate();
  const action = useAction();
  const [busy, setBusy] = useState<ProtonFamily | "i386" | null>(null);
  const [progress, setProgress] = useState<Transfer | null>(null);
  // Kept until the user leaves the page, since it asks for a restart.
  const [i386Result, setI386Result] = useState<string | null>(null);

  const status = useProtonStatus();
  const proton = status.data;
  const downloading = busy !== null && busy !== "i386";
  useTauriEvent<Transfer>("proton-progress", setProgress, downloading);

  async function run(key: ProtonFamily | "i386", work: () => Promise<unknown>) {
    setBusy(key);
    setProgress(null);
    await action.run(async () => {
      await work();
      await status.refetch();
      // The per-game picker lists the builds too.
      await invalidate(keys.gameOptionsAll, keys.installPlans);
    });
    setBusy(null);
    setProgress(null);
  }

  const installedOf = (family: ProtonFamily) =>
    proton?.installed.find((build) => build.family === family);

  return (
    <Section title="Proton" help="windowsGames">
      {proton?.launcherProblem && (
        <Alert inline>
          {proton.launcherProblem} Windows games run on Wine until this is fixed.
        </Alert>
      )}
      <div className="flex flex-col gap-1.5">
        <BuildRow
          label="UMU-Proton"
          hint="What every game runs on, unless it picks another build. Downloads on the first launch."
          installed={installedOf("umu-proton")}
          latest={proton?.latestUmu}
          loading={!proton}
          download={busy === "umu-proton" ? { progress } : undefined}
          disabled={busy !== null}
          onDownload={() => void run("umu-proton", () => backend.installProton("umu-proton"))}
        />
        <BuildRow
          label="GE-Proton"
          hint="Optional. Adds media codecs some cutscenes need."
          installed={installedOf("ge-proton")}
          latest={proton?.latestGe}
          loading={!proton}
          download={busy === "ge-proton" ? { progress } : undefined}
          disabled={busy !== null}
          onDownload={() => void run("ge-proton", () => backend.installProton("ge-proton"))}
          onRemove={(name) => void run("ge-proton", () => backend.removeProton(name))}
        />
        <BuildRow
          label="Proton-CachyOS"
          hint="Optional. Often the first to carry a fix for a new game."
          installed={installedOf("proton-cachyos")}
          latest={proton?.latestCachyos}
          loading={!proton}
          download={busy === "proton-cachyos" ? { progress } : undefined}
          disabled={busy !== null}
          onDownload={() =>
            void run("proton-cachyos", () => backend.installProton("proton-cachyos"))
          }
          onRemove={(name) => void run("proton-cachyos", () => backend.removeProton(name))}
        />
      </div>
      <Row
        label="32-bit programs"
        value={
          status.isLoading
            ? "…"
            : !proton?.supports32bit
              ? "Not supported"
              : proton.supports32bitGraphics
                ? "Supported"
                : "No 32-bit graphics driver"
        }
        tone={
          proton ? (proton.supports32bit && proton.supports32bitGraphics ? "good" : "bad") : undefined
        }
      />
      {proton?.missingI386Extension && (
        <div className="flex flex-col gap-1.5">
          <p className={HINT}>
            Flathub&rsquo;s 32-bit libraries and graphics drivers let installers and older games
            run in Proton. Without the libraries they run on Gameyfin&rsquo;s own Wine, and
            without the drivers a 32-bit program that draws with OpenGL cannot open its window.
          </p>
          <div>
            <Button
              disabled={busy !== null}
              onClick={() =>
                void run("i386", async () => setI386Result(await backend.install32bitSupport()))
              }
            >
              {busy === "i386" ? "Installing…" : "Install 32-bit support"}
            </Button>
          </div>
        </div>
      )}
      {i386Result && <p className="text-[0.6875rem] text-success-600">{i386Result}</p>}
      <ActionError error={action.error} />
      <p className={HINT}>
        Windows games run in Valve&rsquo;s Steam Runtime with Proton, the way Steam runs them.
        A newer build replaces the old one.
      </p>
    </Section>
  );
}

/** One Proton family: what is installed, and the download or update on offer. */
function BuildRow({
  label,
  hint,
  installed,
  latest,
  loading,
  download,
  disabled,
  onDownload,
  onRemove,
}: {
  label: string;
  hint: string;
  installed: InstalledProton | undefined;
  /** Null when the release feed could not be read, which is not "up to date". */
  latest: ProtonRelease | null | undefined;
  loading: boolean;
  /** Set while this family downloads, with no progress until the first report. */
  download?: { progress: Transfer | null };
  disabled: boolean;
  onDownload: () => void;
  onRemove?: (name: string) => void;
}) {
  // A build's folder can carry a prefix or an architecture suffix its tag lacks.
  const outdated = Boolean(installed && latest && !installed.name.includes(latest.tag));
  const state = loading
    ? "Checking…"
    : `${installed?.name ?? "Not installed"}, ${
        !latest ? "could not check for a newer build" : outdated ? "update available" : installed ? "up to date" : ""
      }`.replace(/, $/, "");
  return (
    <div className="rounded-lg border border-default-200 bg-content2 px-3 py-2">
      <div className="flex items-center justify-between gap-3">
        <div className="min-w-0">
          <p className="text-xs">
            <span className="font-medium text-foreground">{label}</span>
            <span className={`ml-2 ${outdated ? "text-primary" : installed ? "text-success" : "text-foreground/65"}`}>
              {state}
            </span>
          </p>
          <p className={HINT}>{hint}</p>
        </div>
        <div className="flex shrink-0 gap-1.5">
          {latest && (!installed || outdated) && (
            <Button size="sm" disabled={disabled} onClick={onDownload}>
              {installed ? "Update" : "Download"} ({formatBytes(latest.sizeBytes)})
            </Button>
          )}
          {installed && onRemove && (
            <Button
              size="sm"
              variant="destructive"
              disabled={disabled}
              onClick={() => onRemove(installed.name)}
            >
              Remove
            </Button>
          )}
        </div>
      </div>
      {download && (
        <div className="mt-2">
          <TransferProgress
            receivedBytes={download.progress?.receivedBytes}
            totalBytes={download.progress?.totalBytes}
            bytesPerSecond={download.progress?.bytesPerSecond}
            label={download.progress ? undefined : "Starting download…"}
          />
        </div>
      )}
    </div>
  );
}

/** Per-title Proton fixes. */
export function UmuSection() {
  const settings = useAppSettings();
  const save = useSettingSaver();
  const action = useAction();
  const status = useQuery({ queryKey: keys.umu, queryFn: () => backend.umuStatus() });
  const age = status.data?.ageSeconds;

  function refresh() {
    return action.run(async () => {
      await backend.refreshUmuDatabase();
      await status.refetch();
    });
  }

  return (
    <Section title="Game fixes" help="windowsGames">
      <Facts>
        <Row
          label="Known games"
          value={
            status.isLoading
              ? "…"
              : status.data?.entries
                ? `${status.data.entries.toLocaleString()} titles`
                : "Not downloaded yet"
          }
        />
        <Row
          label="Updated"
          value={
            status.isLoading
              ? "…"
              : age == null
                ? "Never"
                : formatRelative(new Date(Date.now() - age * 1000).toISOString())
          }
        />
      </Facts>
      <SwitchField
        label="Apply per-title Proton fixes"
        hint="Passes each game's id to Proton so per-title workarounds apply. Matched by Steam AppID where your server knows one, by title otherwise."
        checked={settings.data?.umuFixes ?? true}
        onChange={(next) => save({ umuFixes: next })}
      />
      <SwitchField
        label="Keep the list up to date automatically"
        hint="Fetches a fresh copy once a day, at startup and while Gameyfin keeps running."
        checked={settings.data?.umuAutoUpdate ?? true}
        onChange={(next) => save({ umuAutoUpdate: next })}
      />
      <div>
        <Button disabled={action.busy} onClick={() => void refresh()}>
          {action.busy ? "Downloading…" : "Update now"}
        </Button>
      </div>
      <ActionError error={action.error} />
      <p className={HINT}>
        A game not in the list runs as it would with fixes off. Its options under Installed can
        name a fix by hand.
      </p>
    </Section>
  );
}

/** Enough steps to find a working limit by bisection. */
const MEMORY_LIMITS = [1024, 1536, 2048, 3072, 4096, 6144, 8192, 12288, 16384, 24576, 32768];

function gigabytes(mib: number): string {
  return `${Number((mib / 1024).toFixed(1))} GB`;
}

export function CompatibilitySection() {
  const settings = useAppSettings();
  const save = useSettingSaver();
  const memory = useQuery({
    queryKey: keys.memory,
    queryFn: () => backend.memoryInfo(),
    staleTime: Infinity,
  });
  const [limit, setLimit] = useState<InstallerMemoryLimit | null>(null);
  const current = limit ?? settings.data?.installerMemoryLimit ?? "auto";
  const automatic = memory.data?.automaticMib;

  async function change(value: string) {
    const next: InstallerMemoryLimit = value === "auto" || value === "off" ? value : Number(value);
    setLimit(next);
    // Dropped once saved, so a refused value does not linger as if it had been kept.
    await save({ installerMemoryLimit: next });
    setLimit(null);
  }

  return (
    <Section title="Installers" help="windowsGames">
      <FormField
        label="Installer memory limit"
        htmlFor="installer-memory"
        hint="Repack installers take all the RAM they find, which can hang the whole machine. Automatic caps them at half your RAM, never below 4 GB. If one still gets stuck, try 3 GB."
      >
        <Select
          id="installer-memory"
          value={String(current)}
          onChange={(e) => void change(e.target.value)}
        >
          <option value="auto">
            Automatic{automatic ? `, ${gigabytes(automatic)} here` : ""} (default)
          </option>
          {MEMORY_LIMITS.map((mb) => (
            <option key={mb} value={mb}>
              {mb / 1024} GB
            </option>
          ))}
          <option value="off">No limit</option>
        </Select>
      </FormField>
    </Section>
  );
}

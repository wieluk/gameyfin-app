import { createContext, useContext } from "react";

import { Alert } from "@/components/Alert";
import { HelpButton } from "@/components/HelpButton";
import { Button } from "@/components/ui";
import { backend } from "@/lib/backend";
import { messageOf } from "@/lib/errors";
import { useSettingsUpdate } from "@/lib/queries";
import type { HelpTopic } from "@/lib/help";
import type { SettingsPatch } from "@/types";

/** Shows a refused save, or clears it. Settings keeps it in sight wherever the pane is scrolled. */
export const ReportSaveError = createContext<(error: string | null) => void>(() => {});

/** Saves a settings change, reporting a refusal. Answers whether it was kept. */
export function useSettingSaver() {
  const update = useSettingsUpdate();
  const report = useContext(ReportSaveError);
  return async (patch: SettingsPatch) => {
    try {
      await update(patch);
      report(null);
      return true;
    } catch (e) {
      report(messageOf(e));
      return false;
    }
  };
}

/** The error line for an action of a section, such as a download or a connection test. */
export function ActionError({ error }: { error: string | null }) {
  return error ? <Alert inline>{error}</Alert> : null;
}

export function Section({
  title,
  help,
  children,
}: {
  title: string;
  /** The docs section explaining these settings. */
  help?: HelpTopic;
  children: React.ReactNode;
}) {
  return (
    <section className="rounded-xl border border-default-200 bg-content1 p-4">
      {/* One height with or without the help button, so every heading sits alike. */}
      <h2 className="mb-2 flex min-h-7 items-center gap-2 text-xs font-semibold uppercase tracking-wide text-foreground/65">
        {title}
        {help && (
          <span className="ml-auto normal-case">
            <HelpButton topic={help} size="sm" />
          </span>
        )}
      </h2>
      <div className="flex flex-col gap-4">{children}</div>
    </section>
  );
}

/** A few `Row`s that belong together, closer than separate settings. */
export function Facts({ children }: { children: React.ReactNode }) {
  return <div className="flex flex-col gap-1.5">{children}</div>;
}

type Tone = "good" | "bad" | "new";

const TONES: Record<Tone, string> = { good: "text-success", bad: "text-danger", new: "text-primary" };

export function Row({
  label,
  value,
  tone,
}: {
  label: string;
  value: string;
  /** `new` is for something to fetch, which is no problem. */
  tone?: Tone;
}) {
  return (
    <div className="flex items-baseline justify-between gap-4 text-xs">
      <span className="shrink-0 text-foreground/65">{label}</span>
      <span className={`min-w-0 text-right wrap-anywhere ${tone ? TONES[tone] : "text-foreground"}`}>
        {value}
      </span>
    </div>
  );
}

/** A filesystem path with an Open button, and optionally a destructive action. */
export function PathRow({
  label,
  hint,
  path,
  action,
}: {
  label: string;
  hint: string;
  path: string | undefined;
  action?: { label: string; danger?: boolean; onClick: () => void | Promise<void> };
}) {
  return (
    <div>
      <p className="text-xs text-foreground/85">{label}</p>
      <div className="mt-1 flex items-start gap-2">
        <code className="min-w-0 flex-1 break-all rounded-lg border border-default-200 bg-content2 px-3 py-1.5 font-mono text-[0.6875rem] text-foreground/70">
          {path ?? "…"}
        </code>
        <Button icon="folder" disabled={!path} onClick={() => path && void backend.openFolder(path)}>
          Open folder
        </Button>
        {action && (
          <Button
            variant={action.danger ? "destructive" : "secondary"}
            onClick={() => void action.onClick()}
          >
            {action.label}
          </Button>
        )}
      </div>
      <p className="mt-1 text-[0.6875rem] text-foreground/65">{hint}</p>
    </div>
  );
}

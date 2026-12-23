import { useEffect, useRef, useState, type KeyboardEvent } from "react";
import { useSearchParams } from "react-router-dom";
import { isWindows } from "@/lib/platform";
import { readStored, writeStored } from "@/lib/storage";
import { PANEL_BODY } from "@/lib/ui";
import { IconButton } from "@/components/ui";
import { AccountSection } from "./settings/AccountSection";
import { AboutSection } from "./settings/AboutSection";
import {
  CompatibilitySection,
  ProtonSection,
  UmuSection,
} from "./settings/compatibility";
import { ReportSaveError } from "./settings/controls";
import { DiagnosticsSection } from "./settings/diagnostics";
import { AppearanceSection, GamepadSection, NotificationSection, WindowSection } from "./settings/interface";
import { AutomationSection } from "./settings/library";
import { MigrationSection, SaveToolSection, SavesSection } from "./settings/saves";
import { StorageSection } from "./settings/storage";

/** Which pane of Settings is showing. */
type TabId =
  | "account"
  | "library"
  | "storage"
  | "interface"
  | "compatibility"
  | "saves"
  | "diagnostics"
  | "about";

const TAB_KEY = "gameyfin.settings.tab";

/** The panes, in order; a list so adding one is a single entry plus a branch below. */
const TABS: Array<{ id: TabId; label: string; hideOnWindows?: boolean }> = [
  { id: "account", label: "Account" },
  { id: "library", label: "Library" },
  { id: "storage", label: "Storage" },
  { id: "interface", label: "Interface" },
  // Nothing to configure here on Windows, which runs its own programs.
  { id: "compatibility", label: "Compatibility", hideOnWindows: true },
  { id: "saves", label: "Saves" },
  { id: "diagnostics", label: "Diagnostics" },
  { id: "about", label: "About" },
];

export function SettingsView({ onSignedOut }: { onSignedOut: () => void }) {
  const tabs = TABS.filter((tab) => !(isWindows && tab.hideOnWindows));

  // A link such as a notification's can name the pane, so it opens on it rather than switching after.
  const [params, setParams] = useSearchParams();
  const asked = params.get("tab");
  const [tab, setTab] = useState<TabId>(() => {
    if (tabs.some((t) => t.id === asked)) return asked as TabId;
    const stored = readStored<TabId>(TAB_KEY, "account");
    // A stale or platform-hidden pane must not leave the view blank.
    return tabs.some((t) => t.id === stored) ? stored : "account";
  });

  const [saveError, setSaveError] = useState<string | null>(null);
  const strip = useRef<HTMLDivElement>(null);

  function select(next: TabId) {
    setTab(next);
    setSaveError(null);
    writeStored(TAB_KEY, next);
  }

  // Also while already on Settings; the parameter is cleared so it does not pin the pane.
  useEffect(() => {
    if (!asked) return;
    if (tabs.some((t) => t.id === asked)) select(asked as TabId);
    setParams({}, { replace: true });
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [asked]);

  // On the narrowest windows the strip scrolls, so the chosen tab is brought into it.
  useEffect(() => {
    strip.current?.querySelector('[aria-selected="true"]')?.scrollIntoView?.({ block: "nearest", inline: "nearest" });
  }, [tab]);

  function onKeyDown(event: KeyboardEvent) {
    const at = tabs.findIndex((t) => t.id === tab);
    const to = { ArrowRight: at + 1, ArrowLeft: at - 1, Home: 0, End: tabs.length - 1 }[event.key];
    if (to === undefined) return;
    event.preventDefault();
    const index = (to + tabs.length) % tabs.length;
    select(tabs[index].id);
    strip.current?.querySelectorAll<HTMLElement>('[role="tab"]')[index]?.focus();
  }

  return (
    <div className="@container flex min-h-0 flex-1 flex-col">
      <div
        ref={strip}
        role="tablist"
        aria-label="Settings"
        onKeyDown={onKeyDown}
        className="flex shrink-0 items-center overflow-x-auto px-3 shadow-[inset_0_-2px_rgb(var(--gf-default-200)/.8)] [scrollbar-width:none] @2xl:gap-1 @2xl:px-6"
      >
        {tabs.map((item) => (
          <button
            key={item.id}
            type="button"
            role="tab"
            id={`settings-tab-${item.id}`}
            aria-selected={tab === item.id}
            aria-controls="settings-pane"
            onClick={() => select(item.id)}
            className={`shrink-0 whitespace-nowrap border-b-2 px-2 py-2.5 text-xs font-medium @2xl:px-3 transition-colors ${
              tab === item.id
                ? "border-primary text-primary"
                : "border-transparent text-foreground/65 hover:text-foreground"
            }`}
          >
            {item.label}
          </button>
        ))}
      </div>

      {/* Keyed so each pane opens at the top instead of keeping the last pane's scroll. */}
      <div key={tab} id="settings-pane" role="tabpanel" aria-labelledby={`settings-tab-${tab}`} className={PANEL_BODY}>
        <ReportSaveError value={setSaveError}>
          <div className="mx-auto flex max-w-3xl flex-col gap-5">
            {tab === "account" && <AccountSection onSignedOut={onSignedOut} />}
            {tab === "library" && <AutomationSection />}
            {tab === "storage" && <StorageSection />}
            {tab === "interface" && (
              <>
                <AppearanceSection />
                <NotificationSection />
                <WindowSection />
                <GamepadSection />
              </>
            )}
            {tab === "compatibility" && (
              <>
                <ProtonSection />
                <UmuSection />
                <CompatibilitySection />
              </>
            )}
            {tab === "saves" && (
              <>
                <SavesSection />
                <MigrationSection />
                <SaveToolSection />
              </>
            )}
            {tab === "diagnostics" && <DiagnosticsSection />}
            {tab === "about" && <AboutSection />}
          </div>
        </ReportSaveError>
      </div>
      {/* Below the pane, so it shows wherever that is scrolled and nothing moves under the pointer. */}
      {saveError && (
        <div role="alert" className="flex shrink-0 items-center gap-3 border-t border-danger/30 bg-danger/10 px-6 py-2 text-xs text-danger">
          <span className="min-w-0 flex-1 wrap-anywhere">That change was not saved. {saveError}</span>
          <IconButton icon="close" label="Dismiss" size="sm" onClick={() => setSaveError(null)} />
        </div>
      )}
    </div>
  );
}

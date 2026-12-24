import { useState } from "react";
import { useQuery } from "@tanstack/react-query";

import { Alert } from "@/components/Alert";
import { describeFix, FixPickerDialog } from "@/components/FixPickerDialog";
import { Button, DraftArea, DraftInput, FormField, Select, SwitchField } from "@/components/ui";
import { backend } from "@/lib/backend";
import { isMac, usesProton } from "@/lib/platform";
import { keys } from "@/lib/queries";
import { useAction } from "@/lib/useAction";
import { useFlash } from "@/lib/useFlash";
import type { GameOptionsPatch } from "@/bindings/GameOptionsPatch";
import type { LaunchToggles } from "@/bindings/LaunchToggles";

const NO_TOGGLES: LaunchToggles = { wayland: false, wow64: false };

/** The stored options, saves that leave the fields they are not given alone, and how the last went. */
function useGameOptions(gameId: number) {
  const options = useQuery({
    queryKey: keys.gameOptions(gameId),
    queryFn: () => backend.gameOptions(gameId),
  });
  const [saved, flashSaved] = useFlash();
  const { run, error } = useAction();

  async function save(change: GameOptionsPatch) {
    await backend.setGameOptions(gameId, change);
    await options.refetch();
    flashSaved();
    return true;
  }

  return {
    data: options.data,
    save,
    /** `save`, with a failure shown in `status`. Answers whether it was kept. */
    apply: async (change: GameOptionsPatch) => (await run(() => save(change))) ?? false,
    status: (
      <>
        {error && <Alert inline>{error}</Alert>}
        {saved && <p className="text-[0.6875rem] text-success-600">Saved</p>}
      </>
    ),
  };
}

/** Everything that applies to running the game: flags, environment and Proton settings. */
export function LaunchOptions({ gameId, title }: { gameId: number; title: string }) {
  const { data, save, apply, status } = useGameOptions(gameId);
  const [pickingFix, setPickingFix] = useState(false);
  // Shown at once, since these save on change, and dropped once that settled either way.
  const [pending, setPending] = useState<Pick<GameOptionsPatch, "protonBuild" | "launchToggles">>({});
  const toggles = pending.launchToggles ?? data?.launchToggles ?? NO_TOGGLES;

  async function change(next: typeof pending) {
    setPending((current) => ({ ...current, ...next }));
    await apply(next);
    setPending({});
  }

  return (
    <div className="flex flex-col gap-2">
      <FormField
        label="Launch options"
        htmlFor={`launch-args-${gameId}`}
        hint={
          data?.defaultArguments
            ? "GOG starts this game with the options shown. Anything typed here replaces them."
            : undefined
        }
      >
        <DraftInput
          id={`launch-args-${gameId}`}
          mono
          stored={data?.launchArguments ?? ""}
          onCommit={(launchArguments) => apply({ launchArguments })}
          placeholder={data?.defaultArguments || "-windowed -nolauncher"}
        />
      </FormField>

      <FormField
        label="Environment variables"
        htmlFor={`launch-env-${gameId}`}
        hint={
          usesProton
            ? "One KEY=value per line, set when the game starts. This is where a fix copied from ProtonDB goes."
            : "One KEY=value per line, set when the game starts."
        }
      >
        <DraftArea
          id={`launch-env-${gameId}`}
          mono
          rows={3}
          stored={data?.launchEnvironment ?? ""}
          onCommit={(launchEnvironment) => apply({ launchEnvironment })}
          placeholder={usesProton ? "DXVK_HUD=fps" : "KEY=value"}
        />
      </FormField>

      {usesProton && (data?.protonBuilds.length ?? 0) > 1 && (
        <FormField label="Proton build" htmlFor={`proton-build-${gameId}`}>
          <Select
            id={`proton-build-${gameId}`}
            value={pending.protonBuild ?? data?.protonBuild ?? ""}
            // Empty clears the pin.
            onChange={(e) => void change({ protonBuild: e.target.value })}
          >
            <option value="">UMU-Proton (default)</option>
            {data?.protonBuilds
              .filter((build) => build.family !== "umu-proton")
              .map((build) => (
                <option key={build.name} value={build.name}>
                  {build.name}
                </option>
              ))}
          </Select>
        </FormField>
      )}

      {usesProton && data?.automaticFix && (
        <FormField
          label="Proton fix"
          hint="The per-title workaround Proton applies. Automatic looks the game up in the list under Settings, Compatibility."
        >
          <div className="flex items-center gap-2">
            <p className="min-w-0 flex-1 truncate rounded-lg border border-default-200 bg-content2 px-3 py-1.5 font-mono text-xs text-foreground">
              {data.gameFix
                ? describeFix(data.gameFix)
                : `Automatic: ${describeFix(data.automaticFix)}`}
            </p>
            <Button onClick={() => setPickingFix(true)}>Choose…</Button>
            {data.gameFix && (
              // An empty id clears the choice.
              <Button variant="ghost" onClick={() => void apply({ gameFix: { id: "", store: "" } })}>
                Automatic
              </Button>
            )}
          </div>
          {data.fixCheck && (
            <p
              className={`text-[0.6875rem] leading-relaxed ${data.fixCheck.shipped ? "text-success-600" : "text-warning-600"}`}
            >
              {data.fixCheck.shipped
                ? `${data.fixCheck.build} ships this fix.`
                : `${data.fixCheck.build} has no file for this fix, so the game runs without one. Try a newer build.`}
            </p>
          )}
        </FormField>
      )}

      {usesProton && (
        <div className="flex flex-col gap-2 pt-1">
          <SwitchField
            label="Wayland"
            hint="Draws the game without XWayland."
            checked={toggles.wayland}
            onChange={(wayland) => change({ launchToggles: { ...toggles, wayland } })}
          />
          <SwitchField
            label="WOW64"
            hint="Runs 32-bit games without 32-bit system libraries. Can break anti-cheat."
            checked={toggles.wow64}
            onChange={(wow64) => change({ launchToggles: { ...toggles, wow64 } })}
          />
        </div>
      )}

      {status}

      {pickingFix && (
        <FixPickerDialog
          gameTitle={title}
          steamFix={data?.steamFix ?? null}
          onChoose={(gameFix) => save({ gameFix })}
          onClose={() => setPickingFix(false)}
        />
      )}
    </div>
  );
}

/** Flags for the game's setup program, for an install that has yet to run. */
export function SetupOptions({ gameId, hint }: { gameId: number; hint?: string }) {
  const { data, apply, status } = useGameOptions(gameId);
  // No setup program runs on a Mac.
  if (isMac) return null;
  return (
    <div className="flex flex-col gap-1">
      <FormField label="Setup options" htmlFor={`installer-args-${gameId}`} hint={hint}>
        <DraftInput
          id={`installer-args-${gameId}`}
          mono
          stored={data?.installerArguments ?? ""}
          onCommit={(installerArguments) => apply({ installerArguments })}
          placeholder="/VERYSILENT"
        />
      </FormField>
      {status}
    </div>
  );
}

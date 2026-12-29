import { DraftArea, DraftInput, FormField, SwitchField } from "@/components/ui";
import { isMac, usesProton } from "@/lib/platform";
import { useAppSettings } from "@/lib/queries";
import { Section, useSettingSaver } from "./controls";

export function AutomationSection() {
  const settings = useAppSettings();
  const save = useSettingSaver();
  const autoInstall = settings.data?.autoInstall ?? false;

  return (
    <Section title="Automation" help="downloads">
      <SwitchField
        label="Extract automatically"
        hint="Unpack archives as soon as they download."
        checked={settings.data?.autoExtract ?? true}
        onChange={(next) => save({ autoExtract: next })}
      />
      {/* Not under the switch above: these two apply when you extract by hand as well. */}
      <SwitchField
        label="Delete the archive after extracting"
        hint="Remove the archive once its files are unpacked, also when you extract it yourself. Turn it off to keep every archive, which needs space for both."
        checked={settings.data?.deleteArchiveAfterExtract ?? true}
        onChange={(next) => save({ deleteArchiveAfterExtract: next })}
      />
      <FormField
        label="Archive password"
        htmlFor="extraction-password"
        hint="Tried on encrypted archives and kept in your settings file."
      >
        {/* Nothing stored to compare with, so emptying the box clears the password. */}
        <DraftInput
          id="extraction-password"
          type="password"
          mono
          stored={undefined}
          onCommit={(extractionPassword) => save({ extractionPassword })}
          placeholder={settings.data?.hasExtractionPassword ? "Saved, type to replace" : "None"}
        />
      </FormField>

      <SwitchField
        label="Install automatically when a download finishes"
        hint={
          isMac
            ? "Install games when their download finishes."
            : "Install games when their download finishes, running Inno Setup and NSIS installers silently."
        }
        checked={autoInstall}
        onChange={(next) => save({ autoInstall: next })}
      />
      {/* Wine's sound is switched off for the installer alone; Windows has no such switch. */}
      {usesProton && (
        <SwitchField
          label="Mute installers"
          hint="Run Windows installers without sound, so a repack's music stays quiet. The game keeps its sound."
          checked={settings.data?.muteInstallers ?? false}
          onChange={(next) => save({ muteInstallers: next })}
        />
      )}

      <SwitchField
        label="Delete the download after installing"
        hint="Remove the download once the game is installed."
        checked={settings.data?.deleteDownloadAfterInstall ?? false}
        onChange={(next) => save({ deleteDownloadAfterInstall: next })}
      />
      {!isMac && (
        <>
          <FormField
            label="Inno Setup options"
            htmlFor="inno-setup-arguments"
            hint="Silent install switches for Inno Setup, used by automatic installs and by Install silently. Empty for the default."
          >
            <DraftInput
              id="inno-setup-arguments"
              mono
              stored={settings.data?.innoSetupArguments}
              onCommit={(innoSetupArguments) => save({ innoSetupArguments })}
            />
          </FormField>
          <FormField
            label="NSIS options"
            htmlFor="nsis-arguments"
            hint="Silent install switches for NSIS, used by automatic installs and by Install silently. Empty for the default."
          >
            <DraftInput
              id="nsis-arguments"
              mono
              stored={settings.data?.nsisArguments}
              onCommit={(nsisArguments) => save({ nsisArguments })}
            />
          </FormField>
        </>
      )}
      <FormField
        label="Never offer these executables"
        htmlFor="ignored-executables"
        hint="File names never picked as the game, one per line."
      >
        <DraftArea
          id="ignored-executables"
          rows={6}
          mono
          stored={(settings.data?.ignoredExecutables ?? []).join("\n")}
          onCommit={(names) => save({ ignoredExecutables: names.split("\n") })}
        />
      </FormField>
    </Section>
  );
}

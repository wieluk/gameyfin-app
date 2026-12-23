import { useState } from "react";

import { FormField, SwitchField, TextArea, TextInput } from "@/components/ui";
import { isWindows } from "@/lib/platform";
import { useAppSettings } from "@/lib/queries";
import { SaveError, Section, useSettingSaver } from "./controls";

export function AutomationSection() {
  const settings = useAppSettings();
  const { save, error } = useSettingSaver();
  const [password, setPassword] = useState<string | null>(null);
  const [ignored, setIgnored] = useState<string | null>(null);

  const savedIgnored = (settings.data?.ignoredExecutables ?? []).join("\n");
  const autoInstall = settings.data?.autoInstall ?? false;

  // Saved when the field is left, not per keystroke. The draft is then dropped so the
  // field shows what the backend kept, with blank lines and stray spaces trimmed.
  function commit(patch: Parameters<typeof save>[0], clearDraft: () => void) {
    void save(patch).then(clearDraft);
  }

  return (
    <Section title="Automation" help="downloads">
      <SwitchField
        label="Extract automatically"
        hint="Unpack archives as soon as they download."
        checked={settings.data?.autoExtract ?? true}
        onChange={(next) => save({ autoExtract: next })}
      >
        <SwitchField
          label="Delete the archive after extracting"
          hint="Remove the archive once its files are unpacked."
          checked={settings.data?.deleteArchiveAfterExtract ?? true}
          onChange={(next) => save({ deleteArchiveAfterExtract: next })}
        />
        <FormField
          label="Archive password"
          htmlFor="extraction-password"
          hint="Tried on encrypted archives and kept in your settings file."
        >
          <TextInput
            id="extraction-password"
            type="password"
            mono
            value={password ?? ""}
            onChange={(e) => setPassword(e.target.value)}
            onBlur={() => {
              if (password !== null) commit({ extractionPassword: password }, () => setPassword(null));
            }}
            onKeyDown={(e) => e.key === "Enter" && e.currentTarget.blur()}
            spellCheck={false}
            placeholder={settings.data?.hasExtractionPassword ? "Saved, type to replace" : "None"}
          />
        </FormField>
      </SwitchField>

      <div className="flex flex-col gap-2 pt-2">
        <SwitchField
          label="Install automatically when a download finishes"
          hint="Install games when their download finishes, running Inno Setup and NSIS installers silently."
          checked={autoInstall}
          onChange={(next) => save({ autoInstall: next })}
        />
        {/* Wine's sound is switched off for the installer alone; Windows has no such switch. */}
        {!isWindows && (
          <SwitchField
            label="Mute installers"
            hint="Run Windows installers without sound, so a repack's music stays quiet. The game keeps its sound."
            checked={settings.data?.muteInstallers ?? false}
            onChange={(next) => save({ muteInstallers: next })}
          />
        )}
      </div>

      {/* Not under the switch above: these apply to an install started by hand as well. */}
      <SwitchField
        label="Delete the download after installing"
        hint="Remove the download once the game is installed."
        checked={settings.data?.deleteDownloadAfterInstall ?? false}
        onChange={(next) => save({ deleteDownloadAfterInstall: next })}
      />
      <SetupSwitches
        id="inno-setup-arguments"
        label="Inno Setup options"
        hint="Silent install switches for Inno Setup, used by automatic installs and by Install silently. Empty for the default."
        saved={settings.data?.innoSetupArguments}
        onCommit={(value, clearDraft) => commit({ innoSetupArguments: value }, clearDraft)}
      />
      <SetupSwitches
        id="nsis-arguments"
        label="NSIS options"
        hint="Silent install switches for NSIS, used by automatic installs and by Install silently. Empty for the default."
        saved={settings.data?.nsisArguments}
        onCommit={(value, clearDraft) => commit({ nsisArguments: value }, clearDraft)}
      />
      <FormField
        label="Never offer these executables"
        htmlFor="ignored-executables"
        hint="File names never picked as the game, one per line."
      >
        <TextArea
          id="ignored-executables"
          rows={6}
          mono
          value={ignored ?? savedIgnored}
          onChange={(e) => setIgnored(e.target.value)}
          onBlur={() => {
            if (ignored !== null && ignored !== savedIgnored) {
              commit({ ignoredExecutables: ignored.split("\n") }, () => setIgnored(null));
            }
          }}
          spellCheck={false}
        />
      </FormField>

      <SaveError error={error} />
    </Section>
  );
}

function SetupSwitches({
  id,
  label,
  hint,
  saved,
  onCommit,
}: {
  id: string;
  label: string;
  hint: string;
  saved: string | undefined;
  onCommit: (value: string, clearDraft: () => void) => void;
}) {
  const [draft, setDraft] = useState<string | null>(null);
  return (
    <FormField label={label} htmlFor={id} hint={hint}>
      <TextInput
        id={id}
        mono
        value={draft ?? saved ?? ""}
        onChange={(e) => setDraft(e.target.value)}
        onBlur={() => {
          if (draft !== null && draft !== saved) onCommit(draft, () => setDraft(null));
        }}
        onKeyDown={(e) => e.key === "Enter" && e.currentTarget.blur()}
        spellCheck={false}
      />
    </FormField>
  );
}

import { useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { Alert } from "@/components/Alert";
import { Button, FormField, Select } from "@/components/ui";
import { backend } from "@/lib/backend";
import { programLabel } from "@/lib/platform";
import { keys, useInvalidate } from "@/lib/queries";
import { useAction } from "@/lib/useAction";

/** Which file Play starts: one the scan found, or any other in the game's folder. */
export function ExecutablePicker({
  gameId,
  installDir,
  current,
  className,
}: {
  gameId: number;
  installDir: string | null;
  current: string | null;
  className?: string;
}) {
  const invalidate = useInvalidate();
  const { run, error } = useAction();
  // Shown until the catalogue answers with it, or the select would snap back to the old one.
  const [picked, setPicked] = useState<string | null>(null);
  const executables = useQuery({
    queryKey: keys.executables(gameId),
    queryFn: () => backend.listExecutables(gameId),
  });

  const chosen = picked ?? current;
  const listed = executables.data ?? [];
  // The list holds only files that are there, so this one was deleted or moved.
  const missing = Boolean(chosen) && listed.length > 0 && !listed.includes(chosen as string);

  async function choose(file: string) {
    setPicked(file);
    await run(async () => {
      await backend.setExecutable(gameId, file);
      await invalidate(keys.entries, keys.executables(gameId));
    });
    // The stored value counts again: a browsed file is stored relative to the game's folder.
    setPicked(null);
  }

  /** Any file in the game's folder, for a launcher the scan did not think was one. */
  async function browse() {
    const file = await run(() => backend.pickFile(installDir ?? undefined));
    if (file) await choose(file);
  }

  return (
    <FormField label="Launch executable" htmlFor={`executable-${gameId}`} className={className}>
      <div className="flex gap-2">
        <Select
          id={`executable-${gameId}`}
          mono
          value={chosen ?? ""}
          onChange={(e) => void choose(e.target.value)}
          disabled={executables.isLoading}
          className="flex-1"
        >
          <option value="" disabled>
            {executables.isLoading ? "Scanning…" : "Choose an executable…"}
          </option>
          {/* Kept in the list so the box is not blank about a file that is gone. */}
          {missing && <option value={chosen as string}>{programLabel(chosen as string)} (missing)</option>}
          {listed.map((exe) => (
            <option key={exe} value={exe}>
              {programLabel(exe)}
            </option>
          ))}
        </Select>
        <Button data-browse onClick={() => void browse()} title="Pick any file in this game's folder">
          Browse…
        </Button>
      </div>
      {missing ? (
        <p className="text-[0.6875rem] text-warning-600">
          That file is no longer in the game's folder. Choose another, or browse for it.
        </p>
      ) : (
        !executables.isLoading &&
        listed.length === 0 && (
          <p className="text-[0.6875rem] text-foreground/65">
            Nothing launchable was found here. Browse to point at the file yourself.
          </p>
        )
      )}
      {error && <Alert inline>{error}</Alert>}
    </FormField>
  );
}

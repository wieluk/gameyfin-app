import { useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { Alert } from "@/components/Alert";
import { Button, FormField, Select } from "@/components/ui";
import { backend } from "@/lib/backend";
import { messageOf } from "@/lib/errors";
import { keys } from "@/lib/queries";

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
  const queryClient = useQueryClient();
  const [error, setError] = useState<string | null>(null);
  // What the user just picked, until the catalogue answers with it: the select is
  // controlled by the stored value and would otherwise snap back to the old one.
  const [picked, setPicked] = useState<string | null>(null);
  const executables = useQuery({
    queryKey: ["executables", gameId],
    queryFn: () => backend.listExecutables(gameId),
  });

  const chosen = picked ?? current;
  const listed = executables.data ?? [];
  // The list holds only files that are there, so a choice missing from it is a file that
  // has been deleted or moved since it was chosen.
  const missing = Boolean(chosen) && listed.length > 0 && !listed.includes(chosen as string);

  async function choose(file: string) {
    setError(null);
    setPicked(file);
    try {
      await backend.setExecutable(gameId, file);
      await queryClient.invalidateQueries({ queryKey: keys.entries });
      await queryClient.invalidateQueries({ queryKey: ["executables", gameId] });
    } catch (e) {
      setError(messageOf(e));
    } finally {
      // The stored value is authoritative again: a browsed file was picked by its full
      // path and is stored relative to the game's folder.
      setPicked(null);
    }
  }

  /** Any file in the game's folder, for a launcher the scan did not think was one. */
  async function browse() {
    setError(null);
    try {
      const file = await backend.pickFile(installDir ?? undefined);
      if (file) await choose(file);
    } catch (e) {
      setError(messageOf(e));
    }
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
          {missing && <option value={chosen as string}>{chosen} (missing)</option>}
          {listed.map((exe) => (
            <option key={exe} value={exe}>
              {exe}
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

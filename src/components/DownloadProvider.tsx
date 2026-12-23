import { useQuery } from "@tanstack/react-query";

import { Select } from "@/components/ui";
import { backend } from "@/lib/backend";
import type { Run } from "@/lib/useAction";

/** Which of the server's providers a download comes from. Hidden when there is only one. */
export function DownloadProvider({ run }: { run: Run }) {
  const providers = useQuery({
    queryKey: ["download-providers"],
    queryFn: () => backend.downloadProviders(),
    // Plugins are enabled server-side, rarely and by an admin.
    staleTime: 5 * 60 * 1000,
    retry: false,
  });

  const options = providers.data ?? [];
  if (options.length < 2) return null;

  const selected = options.find((p) => p.selected) ?? options[0];

  const change = (key: string) =>
    run(async () => {
      await backend.setDownloadProvider(key);
      await providers.refetch();
    });

  return (
    <div className="flex items-center gap-2">
      <label className="text-xs text-foreground/45" htmlFor="download-provider">
        From
      </label>
      <Select
        id="download-provider"
        value={selected.key}
        title={selected.description}
        onChange={(e) => void change(e.target.value)}
      >
        {options.map((provider) => (
          <option key={provider.key} value={provider.key}>
            {provider.name}
          </option>
        ))}
      </Select>
      {selected.needsTorrentClient && (
        <span className="text-[0.6875rem] text-warning-600">
          Gives a .torrent, which Gameyfin cannot download from yet.
        </span>
      )}
    </div>
  );
}

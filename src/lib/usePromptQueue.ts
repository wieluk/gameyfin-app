import { useState } from "react";

import { useTauriEvent } from "./useTauriEvent";

/** Questions from the backend, one at a time: two games can each be waiting on an answer. */
export function usePromptQueue<T extends { gameId: number }>(event: string) {
  const [queue, setQueue] = useState<T[]>([]);
  useTauriEvent<T>(event, (next) =>
    setQueue((current) =>
      current.some((prompt) => prompt.gameId === next.gameId) ? current : [...current, next],
    ),
  );
  return { prompt: queue.at(0), next: () => setQueue((current) => current.slice(1)) };
}

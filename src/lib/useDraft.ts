import { useState } from "react";

/** A text box that saves when left. What was typed stays if `save` answers false. */
export function useDraft(stored: string | undefined, save: (value: string) => unknown) {
  const [draft, setDraft] = useState<string | null>(null);

  async function commit() {
    if (draft === null || draft === stored) return;
    if ((await save(draft)) === false) return;
    // Unless typing went on meanwhile, the box shows what the backend kept.
    setDraft((current) => (current === draft ? null : current));
  }

  return {
    value: draft ?? stored ?? "",
    onChange: (event: { target: { value: string } }) => setDraft(event.target.value),
    onBlur: () => void commit(),
  };
}

import { Alert } from "@/components/Alert";
import { HelpButton } from "@/components/HelpButton";
import type { HelpTopic } from "@/lib/help";

/** The toolbar across the top of Library. The game lists have their own, `GameListHeader`. */
export function ViewHeader({
  error,
  help,
  children,
}: {
  /** Travels with the header, since its actions can fail while the list is empty. */
  error?: string | null;
  /** The docs section about this tab, opened by a help button at the end of the bar. */
  help?: HelpTopic;
  children?: React.ReactNode;
}) {
  return (
    <>
      <div className="flex shrink-0 items-start gap-3 border-b-2 border-default-200 px-6 py-3 dark:border-default-200/60">
        <div className="flex min-w-0 flex-1 flex-wrap items-center justify-between gap-3">
          {children}
        </div>
        {/* Outside the wrapping row, or a full toolbar pushes it onto a line of its own. */}
        {help && <HelpButton topic={help} />}
      </div>
      {error && <Alert className="mx-6 mt-3">{error}</Alert>}
    </>
  );
}

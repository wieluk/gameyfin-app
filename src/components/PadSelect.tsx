import { useEffect, useState } from "react";

import { Modal, ModalHeader } from "@/components/Modal";
import { Icon } from "@/components/Icon";
import { chooseOption } from "@/lib/gamepad";
import { useCouch } from "@/state/couch";

/** A dropdown's options as a list a controller can move through, opened by A on a `<select>`. */
export function PadSelect() {
  const picking = useCouch((state) => state.picking);
  if (!picking) return null;
  return <Picker select={picking} />;
}

function Picker({ select }: { select: HTMLSelectElement }) {
  const setPicking = useCouch((state) => state.setPicking);
  const close = () => setPicking(null);
  const [options] = useState(() =>
    Array.from(select.options)
      .filter((option) => !option.disabled)
      .map((option) => ({ value: option.value, label: option.text })),
  );

  // The select's view can go while the list is open, by a bumper press for instance.
  useEffect(() => {
    if (!select.isConnected) close();
  });

  const title =
    select.getAttribute("aria-label") ?? select.labels?.[0]?.textContent?.trim() ?? "Choose";

  return (
    <Modal label={title} size="sm" layer={70} fitted onDismiss={close}>
      <ModalHeader title={title} />
      <ul className="flex min-h-0 flex-col gap-0.5 overflow-y-auto px-2 pt-1.5 pb-3">
        {options.map((option) => {
          const current = option.value === select.value;
          return (
            <li key={option.value}>
              <button
                type="button"
                // The current choice, so A straight away changes nothing.
                data-nav-entry={current || undefined}
                onClick={() => {
                  chooseOption(select, option.value);
                  close();
                }}
                className={`flex w-full items-center gap-2 rounded-lg px-3 py-2 text-left text-sm transition-colors hover:bg-default-100 ${
                  current ? "font-medium text-primary" : "text-foreground"
                }`}
              >
                <span className="flex-1 truncate">{option.label}</span>
                {current && <Icon name="check" className="h-3.5 w-3.5 shrink-0" />}
              </button>
            </li>
          );
        })}
      </ul>
    </Modal>
  );
}

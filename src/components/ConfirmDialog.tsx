import type { ComponentProps, ReactNode } from "react";

import { Button } from "@/components/ui";
import { Alert } from "./Alert";
import { Modal, ModalFooter } from "./Modal";

/** Confirmation for what should not happen on one stray click, such as deleting files. */
export function ConfirmDialog({
  title,
  body,
  confirmLabel,
  variant = "danger",
  icon,
  autoFocus = true,
  busy = false,
  error,
  onConfirm,
  onCancel,
}: {
  title: string;
  body: ReactNode;
  confirmLabel: string;
  variant?: ComponentProps<typeof Button>["variant"];
  icon?: ComponentProps<typeof Button>["icon"];
  /** Off where a stray Enter would do too much. */
  autoFocus?: boolean;
  /** Under way: the dialog stays, with nothing to press. */
  busy?: boolean;
  error?: string | null;
  onConfirm: () => void;
  onCancel: () => void;
}) {
  return (
    <Modal label={title} role="alertdialog" size="sm" onDismiss={() => !busy && onCancel()}>
      <div className="px-5 py-4">
        <h2 className="mb-1 text-sm font-semibold text-foreground">{title}</h2>
        <div className="text-xs leading-relaxed text-foreground/60">{body}</div>
        {error && <Alert className="mt-3">{error}</Alert>}
      </div>
      <ModalFooter>
        <Button variant="ghost" disabled={busy} onClick={onCancel}>
          Cancel
        </Button>
        <Button variant={variant} icon={icon} autoFocus={autoFocus} disabled={busy} onClick={onConfirm}>
          {confirmLabel}
        </Button>
      </ModalFooter>
    </Modal>
  );
}

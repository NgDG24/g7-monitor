import type { ReactNode } from "react";
import { Button } from "@openuidev/react-ui";
import { Modal } from "@openuidev/react-ui/Modal";
import { useModalGuard } from "./widgets";

type Props = {
  open: boolean;
  title: string;
  body: ReactNode;
  confirmLabel?: string;
  cancelLabel?: string;
  danger?: boolean;
  busy?: boolean;
  disabled?: boolean;
  onConfirm: () => void;
  onCancel: () => void;
};

export default function ConfirmDialog({
  open,
  title,
  body,
  confirmLabel = "Confirm",
  cancelLabel = "Cancel",
  danger = false,
  busy = false,
  disabled = false,
  onConfirm,
  onCancel,
}: Props) {
  useModalGuard(open);
  return (
    <Modal title={title} open={open} onOpenChange={(o: boolean) => (o ? undefined : onCancel())} size="sm">
      <div className="confirm-body">
        <div className="small muted">{body}</div>
        <div className="confirm-actions">
          <Button variant="secondary" size="small" onClick={onCancel} disabled={busy}>
            {cancelLabel}
          </Button>
          <Button
            buttonType={danger ? "destructive" : "normal"}
            size="small"
            onClick={onConfirm}
            disabled={busy || disabled}
          >
            {busy ? "Running…" : confirmLabel}
          </Button>
        </div>
      </div>
    </Modal>
  );
}

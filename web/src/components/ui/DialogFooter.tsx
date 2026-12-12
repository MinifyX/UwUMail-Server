import { useState, type ReactNode } from "react";
import { createPortal } from "react-dom";

/**
 * For dialogs whose buttons live in a form component below the Dialog: hand `footer` to the
 * Dialog's fixed footer and `slot` to the form, which renders its buttons with <DialogFooter>.
 * Submit buttons there sit outside the <form>, so they name it with `form={id}`.
 */
export function useDialogFooter() {
  const [slot, setSlot] = useState<HTMLDivElement | null>(null);
  // `contents` keeps the buttons direct flex items of the Dialog's footer.
  const footer = <div ref={setSlot} className="contents phone:[&>a]:flex-auto phone:[&>button]:flex-auto" />;
  return { footer, slot };
}

export function DialogFooter({ slot, children }: { slot: HTMLElement | null; children: ReactNode }) {
  return slot ? createPortal(children, slot) : null;
}

import { Dialog } from "@base-ui/react/dialog";
import { RadioTower, X } from "lucide-react";
import { lazy, Suspense, useState } from "react";
import type { SourceStatusDeskProps } from "../status/source-status-desk";
import "./feeds-dialog.css";

const loadSourceStatusDesk = () => import("../status/source-status-desk");
const SourceStatusDesk = lazy(async () => {
  const module = await loadSourceStatusDesk();
  return { default: module.SourceStatusDesk };
});

/** Opens safe source status and manual refresh without exposing private locations. */
export function FeedsDialog(props: SourceStatusDeskProps) {
  const [open, setOpen] = useState(false);
  return (
    <Dialog.Root open={open} onOpenChange={setOpen}>
      <Dialog.Trigger
        className="feeds-trigger"
        onMouseEnter={loadSourceStatusDesk}
        onFocus={loadSourceStatusDesk}
      >
        <RadioTower aria-hidden="true" />
        Sources
      </Dialog.Trigger>
      <Dialog.Portal>
        <Dialog.Backdrop className="feeds-dialog__backdrop" />
        <Dialog.Popup className="feeds-dialog__popup">
          <header className="feeds-dialog__header">
            <div>
              <Dialog.Title>Sources</Dialog.Title>
              <Dialog.Description>
                The sources are set on the server. You can check and refresh them here.
              </Dialog.Description>
            </div>
            <Dialog.Close
              className="feeds-dialog__close"
              aria-label="Close sources"
            >
              <X aria-hidden="true" />
            </Dialog.Close>
          </header>
          <div className="feeds-dialog__content">
            <Suspense
              fallback={
                <p className="feeds-dialog__loading" role="status">
                  Opening sources…
                </p>
              }
            >
              <SourceStatusDesk {...props} />
            </Suspense>
          </div>
        </Dialog.Popup>
      </Dialog.Portal>
    </Dialog.Root>
  );
}

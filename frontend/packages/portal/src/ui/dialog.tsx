"use client";

// From shadcn/ui on Base UI (both MIT), see licences/.
import { Dialog } from "@base-ui/react/dialog";
import type { ComponentProps } from "react";
import { cn } from "./cn";

const LAYER = "fixed inset-0 z-40 bg-black/35 backdrop-blur-[2px] transition-opacity duration-150 data-ending-style:opacity-0 data-starting-style:opacity-0 dark:bg-black/60";

/** In the middle of the screen. */
export function DialogPopup({ className, ...props }: ComponentProps<typeof Dialog.Popup>) {
  return (
    <Dialog.Portal>
      <Dialog.Backdrop className={LAYER} />
      <Dialog.Popup
        data-slot="dialog"
        className={cn(
          "fixed top-1/2 left-1/2 z-50 max-h-[calc(100dvh-2rem)] w-[calc(100%-2rem)] max-w-lg -translate-1/2 overflow-y-auto overscroll-contain break-words rounded-2xl border bg-popover text-popover-foreground shadow-xl transition duration-150 outline-none data-starting-style:scale-97 data-starting-style:opacity-0",
          className,
        )}
        {...props}
      />
    </Dialog.Portal>
  );
}

/** At the left edge, for the menu of phones. */
export function SheetPopup({ className, ...props }: ComponentProps<typeof Dialog.Popup>) {
  return (
    <Dialog.Portal>
      <Dialog.Backdrop className={LAYER} />
      <Dialog.Popup
        data-slot="sheet"
        className={cn(
          "fixed inset-y-0 left-0 z-50 flex h-dvh w-72 max-w-[85vw] flex-col border-r bg-sidebar text-sidebar-foreground shadow-xl transition duration-200 outline-none data-ending-style:-translate-x-full data-starting-style:-translate-x-full",
          className,
        )}
        {...props}
      />
    </Dialog.Portal>
  );
}

export { Dialog };

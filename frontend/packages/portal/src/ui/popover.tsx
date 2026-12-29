"use client";

// Look from shadcn/ui on Base UI (both MIT), see licences/.
import { Popover } from "@base-ui/react/popover";
import type { ComponentProps } from "react";
import { cn } from "./cn";

/** Something small next to its button, which stays until people go on. Not for forms: those are windows. */
export function PopoverPopup({ className, ...props }: ComponentProps<typeof Popover.Popup>) {
  return (
    <Popover.Portal>
      <Popover.Positioner align="end" sideOffset={8} collisionPadding={8} className="z-50 outline-none">
        <Popover.Popup
          data-slot="popover"
          className={cn(
            "max-h-(--available-height) w-96 max-w-(--available-width) origin-(--transform-origin) overflow-y-auto overscroll-contain rounded-xl border bg-popover text-popover-foreground shadow-lg transition duration-100 outline-none data-ending-style:opacity-0 data-starting-style:scale-97 data-starting-style:opacity-0",
            className,
          )}
          {...props}
        />
      </Popover.Positioner>
    </Popover.Portal>
  );
}

export { Popover };

// Look from shadcn/ui (MIT), see licences/. The element is the browser's own.
import { cva, type VariantProps } from "class-variance-authority";
import type { ComponentProps } from "react";
import { cn } from "./cn";

const look = cva(
  "inline-flex max-w-full shrink-0 cursor-pointer items-center justify-center gap-1.5 rounded-lg border border-transparent bg-clip-padding text-center text-sm font-medium whitespace-nowrap max-sm:whitespace-normal transition-[background-color,border-color,box-shadow,color] select-none active:not-aria-disabled:translate-y-px disabled:pointer-events-none disabled:opacity-50 aria-disabled:cursor-default aria-disabled:opacity-70 [&_svg]:pointer-events-none [&_svg]:shrink-0 [&_svg:not([class*='size-'])]:size-4",
  {
    variants: {
      variant: {
        /** What most people came for. One on a page or in a window. */
        default: "bg-primary text-primary-foreground hover:ring-3 hover:ring-primary/25",
        /** Everything else. */
        outline: "border-input bg-card text-foreground hover:bg-muted aria-expanded:bg-muted",
        ghost: "hover:bg-muted aria-expanded:bg-muted",
        /** Opens a window about something that cannot be undone. */
        destructive: "border-destructive/35 bg-destructive/8 text-destructive hover:bg-destructive/15 dark:bg-destructive/15 dark:hover:bg-destructive/25",
        /** Does it, in that window. */
        danger: "bg-destructive text-destructive-ink hover:ring-3 hover:ring-destructive/25",
        /** Part of a text. */
        link: "gap-1 rounded-sm underline underline-offset-4 hover:decoration-2",
      },
      size: {
        default: "min-h-9 px-3.5 py-1 pointer-coarse:min-h-10",
        sm: "min-h-8 px-3 py-1 pointer-coarse:min-h-9",
        lg: "min-h-10 px-4 py-1",
        icon: "size-8 pointer-coarse:size-9",
      },
    },
    defaultVariants: { variant: "default", size: "default" },
  },
);
export type ButtonLook = VariantProps<typeof look> & { className?: string };

/** For links that look like a button: `<Link className={buttonLook({ variant: "outline" })}>`. */
export const buttonLook = ({ className, variant, size }: ButtonLook = {}) =>
  cn(look({ variant, size: variant === "link" ? null : size }), className);

/** Says `type="button"` unless told otherwise: only `SubmitButton` sends a form. */
export function Button({ variant, size, className, type = "button", ...props }: ComponentProps<"button"> & ButtonLook) {
  return <button data-slot="button" type={type} className={buttonLook({ variant, size, className })} {...props} />;
}

// Look from shadcn/ui (MIT), see licences/. The element is the browser's own, which
// needs no `style` attribute: the security policy refuses those in prepared pages.
import type { ComponentProps } from "react";
import { cn } from "./cn";

const TONES = {
  default: "text-primary",
  warning: "text-warning",
  error: "text-destructive",
} as const;

/** How much of something is used or done. Needs a label. */
export function Progress({ tone = "default", className, ...props }: ComponentProps<"progress"> & { tone?: keyof typeof TONES }) {
  return (
    <progress
      data-slot="progress"
      className={cn(
        "block h-2 w-full forced-colors:border forced-colors:[&::-moz-progress-bar]:bg-[Highlight] forced-colors:[&::-webkit-progress-value]:bg-[Highlight] appearance-none overflow-hidden rounded-full bg-muted-foreground/25 [&::-moz-progress-bar]:rounded-full [&::-moz-progress-bar]:bg-current [&::-webkit-progress-bar]:bg-transparent [&::-webkit-progress-value]:rounded-full [&::-webkit-progress-value]:bg-current",
        TONES[tone],
        className,
      )}
      {...props}
    />
  );
}

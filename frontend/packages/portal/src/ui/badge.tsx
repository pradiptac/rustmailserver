// Look from ReUI (MIT), see licences/.
import type { ReactNode } from "react";
import { cn } from "./cn";

const TONES = {
  success: "text-success-foreground",
  warning: "text-warning-foreground",
  error: "text-destructive-foreground",
  info: "text-info-foreground",
  neutral: "text-muted-foreground",
} as const;
export type Tone = keyof typeof TONES;

/** Never colour alone: the text says it too. */
export function Badge({ tone = "neutral", dot = true, className, children }: {
  tone?: Tone;
  /** `false` for a number or a kind, which is no state. */
  dot?: boolean;
  className?: string;
  children: ReactNode;
}) {
  return (
    <span
      data-slot="badge"
      data-tone={tone}
      className={cn("inline-flex min-h-5.5 w-fit items-center gap-1.5 text-sm font-medium whitespace-nowrap", TONES[tone], !dot && "rounded-full bg-secondary px-2 text-xs text-secondary-foreground", className)}
    >
      {dot && <span className="size-1.5 shrink-0 rounded-full bg-current" aria-hidden />}
      {children}
    </span>
  );
}

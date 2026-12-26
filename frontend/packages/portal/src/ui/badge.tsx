// Look from ReUI (MIT), see licences/.
import type { ReactNode } from "react";
import { cn } from "./cn";

const TONES = {
  success: "border-success/20 bg-success/10 text-success-foreground dark:border-success/25 dark:bg-success/15",
  warning: "border-warning/25 bg-warning/12 text-warning-foreground dark:border-warning/25 dark:bg-warning/15",
  error: "border-destructive/20 bg-destructive/8 text-destructive-foreground dark:border-destructive/30 dark:bg-destructive/15",
  info: "border-info/20 bg-info/8 text-info-foreground dark:border-info/25 dark:bg-info/15",
  neutral: "border-border bg-secondary text-secondary-foreground",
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
      className={cn("inline-flex min-h-5.5 w-fit items-center gap-1.5 rounded-full border px-2 text-xs font-medium whitespace-nowrap", TONES[tone], className)}
    >
      {dot && <span className="size-1.5 shrink-0 rounded-full bg-current" aria-hidden />}
      {children}
    </span>
  );
}

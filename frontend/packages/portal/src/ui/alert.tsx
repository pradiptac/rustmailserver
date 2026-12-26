// Look from shadcn/ui and ReUI (MIT), see licences/.
import { CircleAlert, CircleCheck, Info, TriangleAlert } from "lucide-react";
import type { ComponentProps, ReactNode } from "react";
import { cn } from "./cn";

const TONES = {
  error: ["border-destructive/30 bg-destructive/6 dark:bg-destructive/12", "text-destructive", CircleAlert],
  warning: ["border-warning/40 bg-warning/8 dark:bg-warning/10", "text-warning-foreground", TriangleAlert],
  success: ["border-success/30 bg-success/8 dark:bg-success/12", "text-success-foreground", CircleCheck],
  info: ["border-info/30 bg-info/6 dark:bg-info/12", "text-info-foreground", Info],
  neutral: ["bg-muted/60", "text-muted-foreground", Info],
} as const;

/**
 * Something that people should read here. It is read aloud at once only with
 * `role="alert"`; what is there from the start needs no role. `action` stands
 * at the end, on phones below.
 */
export function Alert({ tone = "neutral", action, className, children, ...props }: Omit<ComponentProps<"div">, "title"> & {
  tone?: keyof typeof TONES;
  action?: ReactNode;
}) {
  const [box, ink, Icon] = TONES[tone];
  return (
    <div data-slot="alert" data-tone={tone} className={cn("flex w-full items-start gap-3 rounded-xl border px-4 py-3 text-sm", box, className)} {...props}>
      <Icon className={cn("size-4 shrink-0", action ? "mt-0.5 sm:mt-0 sm:self-center" : "mt-0.5", ink)} aria-hidden />
      <div className="flex min-w-0 flex-1 flex-wrap items-center justify-between gap-x-4 gap-y-2">
        <div className="min-w-0 space-y-1 break-words">{children}</div>
        {action && <div className="flex flex-wrap gap-2">{action}</div>}
      </div>
    </div>
  );
}

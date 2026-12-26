// Look from shadcn/ui (MIT), see licences/. The element is the browser's own: it works
// in pages that the server prepares, and "find in page" opens it.
import { ChevronDown } from "lucide-react";
import type { ComponentProps, ReactNode } from "react";
import { cn } from "./cn";

/** Something that most people do not need, behind its title. The same `name` lets only one of several be open. */
export function Disclosure({ title, hint, className, children, ...props }: Omit<ComponentProps<"details">, "title"> & {
  title: ReactNode;
  hint?: ReactNode;
}) {
  return (
    <details data-slot="disclosure" className={cn("group slides rounded-xl border bg-card", className)} {...props}>
      <summary className="flex min-h-11 list-none items-center gap-3 rounded-xl px-4 py-2.5 text-sm hover:bg-muted/50">
        <span className="min-w-0 flex-1">
          <span className="block font-medium break-words">{title}</span>
          {hint && <span className="block text-muted-foreground">{hint}</span>}
        </span>
        <ChevronDown className="size-4 shrink-0 text-muted-foreground transition-transform group-open:rotate-180" aria-hidden />
      </summary>
      <div className="border-t px-4 py-4">{children}</div>
    </details>
  );
}

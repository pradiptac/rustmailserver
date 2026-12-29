import { initials } from "../lib/format";
import { cn } from "../ui/cn";

/** Nobody uploads pictures here, so people are shown by their initials. */
export function Avatar({ name, className }: { name: string; className?: string }) {
  return (
    <span aria-hidden className={cn("grid size-9 shrink-0 place-items-center rounded-full bg-sidebar-accent text-sm font-semibold text-brand-text", className)}>
      {initials(name)}
    </span>
  );
}

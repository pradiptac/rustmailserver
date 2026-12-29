import { cn } from "../ui/cn";

/** Asha Verma becomes AV; the letters of any script. */
export function initials(name: string) {
  const words = name.trim().split(/\s+/).filter(Boolean);
  const first = [...(words[0] ?? "")][0] ?? "";
  const last = words.length > 1 ? ([...(words.at(-1) ?? "")][0] ?? "") : "";
  return (first + last).toUpperCase();
}

/** Nobody uploads pictures here, so people are shown by their initials. */
export function Avatar({ name, className }: { name: string; className?: string }) {
  return (
    <span aria-hidden className={cn("grid size-9 shrink-0 place-items-center rounded-full bg-sidebar-accent text-sm font-semibold text-brand-text", className)}>
      {initials(name)}
    </span>
  );
}

import { LoaderCircle } from "lucide-react";
import { cn } from "./cn";

/** Something is loading or being saved. Whoever shows it says so in words as well. */
export function Spinner({ className }: { className?: string }) {
  return <LoaderCircle data-slot="spinner" className={cn("size-4 shrink-0 animate-spin", className)} aria-hidden />;
}

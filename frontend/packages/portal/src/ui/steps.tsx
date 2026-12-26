// Look from ReUI (MIT), see licences/.
import { Check } from "lucide-react";

/** A way of a few steps, next to each other. `current` counts from 0; at the end it is the number of steps. */
export function Steps({ label, names, current }: { label: string; names: readonly string[]; current: number }) {
  return (
    <ol data-slot="steps" aria-label={label} className="flex w-full gap-2">
      {names.map((name, index) => (
        <li
          key={name}
          aria-current={index === current ? "step" : undefined}
          className={`flex min-w-0 flex-1 flex-col gap-2 border-t-2 pt-3 text-sm sm:flex-row sm:items-center ${index <= current ? "border-primary" : "border-border text-muted-foreground"}`}
        >
          <span className={`grid size-6 shrink-0 place-items-center rounded-full text-xs font-medium ${index < current ? "bg-success/15 text-success-foreground" : index === current ? "bg-primary text-primary-foreground" : "bg-secondary text-secondary-foreground"}`}>
            {index < current ? <Check className="size-3.5" role="img" aria-label="Done" /> : index + 1}
          </span>
          <span className={`min-w-0 break-words ${index === current ? "font-medium" : ""}`}>{name}</span>
        </li>
      ))}
    </ol>
  );
}

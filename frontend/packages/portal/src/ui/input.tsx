// Look from shadcn/ui (MIT), see licences/. The elements are the browser's own:
// phones have better lists for a selection than any library.
import { Check, ChevronDown, Minus } from "lucide-react";
import type { ComponentProps } from "react";
import { cn } from "./cn";

const FIELD =
  "w-full min-w-0 rounded-lg border border-input bg-card text-base transition-colors placeholder:text-muted-foreground disabled:cursor-not-allowed disabled:bg-muted disabled:opacity-60 [&[readonly]]:bg-muted/60 aria-invalid:border-destructive sm:text-sm dark:bg-input/25";
const HEIGHT = { default: "h-9 pointer-coarse:h-10", sm: "h-8 pointer-coarse:h-9" } as const;
type Size = { look?: keyof typeof HEIGHT };

export function Input({ look = "default", className, type, ...props }: ComponentProps<"input"> & Size) {
  return (
    <input
      data-slot="input"
      type={type}
      className={cn(FIELD, HEIGHT[look], "px-3 file:me-3 file:h-full file:border-0 file:bg-transparent file:text-sm file:font-medium", type === "file" && "ps-3 pe-0", className)}
      {...props}
    />
  );
}

export function Textarea({ className, ...props }: ComponentProps<"textarea">) {
  return <textarea data-slot="textarea" className={cn(FIELD, "min-h-16 px-3 py-2", className)} {...props} />;
}

/** A selection field. `className` is for the box around it, such as its width. */
export function NativeSelect({ look = "default", className, ...props }: ComponentProps<"select"> & Size) {
  return (
    <span className={cn("relative block w-full", className)}>
      <select data-slot="select" className={cn(FIELD, HEIGHT[look], "appearance-none truncate ps-3 pe-9 [&_:is(option,optgroup)]:bg-popover [&_:is(option,optgroup)]:text-popover-foreground")} {...props} />
      <ChevronDown className="pointer-events-none absolute end-2.5 top-1/2 size-4 -translate-y-1/2 text-muted-foreground" aria-hidden />
    </span>
  );
}

const BOX = "peer size-4.5 shrink-0 cursor-pointer appearance-none border border-input bg-card transition-colors checked:border-primary checked:bg-primary indeterminate:border-primary indeterminate:bg-primary disabled:cursor-not-allowed disabled:opacity-50 aria-invalid:border-destructive dark:bg-input/25 dark:checked:bg-primary";
const MARK = "pointer-events-none absolute top-1/2 left-1/2 size-3.5 -translate-1/2 text-primary-foreground opacity-0 forced-colors:text-[CanvasText]";

/** The bare square. `Checkbox` of components/form has the label with it. */
export function CheckboxInput({ className, ...props }: Omit<ComponentProps<"input">, "type">) {
  return (
    <span className={cn("relative inline-grid shrink-0", className)}>
      <input data-slot="checkbox" type="checkbox" className={cn(BOX, "rounded-[5px]")} {...props} />
      <Check className={cn(MARK, "peer-checked:opacity-100 peer-indeterminate:opacity-0")} strokeWidth={3} aria-hidden />
      <Minus className={cn(MARK, "peer-indeterminate:opacity-100")} strokeWidth={3} aria-hidden />
    </span>
  );
}

export function RadioInput({ className, ...props }: Omit<ComponentProps<"input">, "type">) {
  return (
    <span className={cn("relative inline-grid shrink-0", className)}>
      <input data-slot="radio" type="radio" className={cn(BOX, "rounded-full indeterminate:border-input indeterminate:bg-card dark:indeterminate:bg-input/25")} {...props} />
      <span className="pointer-events-none absolute top-1/2 left-1/2 size-2 -translate-1/2 rounded-full bg-primary-foreground opacity-0 peer-checked:opacity-100 forced-colors:bg-[CanvasText]" aria-hidden />
    </span>
  );
}

/** For something that applies at once. */
export function SwitchInput({ className, ...props }: Omit<ComponentProps<"input">, "type">) {
  return (
    <span className={cn("relative inline-grid shrink-0", className)}>
      <input
        data-slot="switch"
        type="checkbox"
        className="peer h-5 w-9 shrink-0 cursor-pointer appearance-none rounded-full border border-muted-foreground bg-muted transition-colors checked:border-primary checked:bg-primary disabled:cursor-not-allowed disabled:opacity-50"
        {...props}
      />
      <span className="pointer-events-none absolute top-1/2 left-1 size-3.5 -translate-y-1/2 rounded-full bg-muted-foreground transition-transform peer-checked:translate-x-3.5 peer-checked:bg-primary-foreground forced-colors:bg-[CanvasText]!" aria-hidden />
    </span>
  );
}

import type { ComponentProps, ReactNode } from "react";

/** Heading of a page before the sign-in, with what it is about. */
export function Title({ hint, ...props }: ComponentProps<"h1"> & { hint?: ReactNode }) {
  return (
    <div className="space-y-1.5">
      <h1 className="text-2xl font-semibold tracking-tight text-balance outline-none" {...props} />
      {hint && <p className="text-sm text-muted-foreground">{hint}</p>}
    </div>
  );
}

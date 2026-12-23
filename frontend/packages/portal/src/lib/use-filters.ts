"use client";

import { usePathname, useRouter, useSearchParams } from "next/navigation";
import { useCallback } from "react";

/** Filters of a list live in the address, so that "back" and links keep them. */
export function useFilters() {
  const params = useSearchParams();
  const router = useRouter();
  const pathname = usePathname();
  const set = useCallback(
    (name: string, value: string) => {
      const next = new URLSearchParams(window.location.search);
      if (value) next.set(name, value);
      else next.delete(name);
      router.replace(next.size > 0 ? `${pathname}?${next}` : pathname, { scroll: false });
    },
    [pathname, router],
  );
  return {
    /** Undefined if the filter is off. */
    get: (name: string) => params.get(name) || undefined,
    /** Only if it is one of the known values: the address can contain anything. */
    choice: <T extends string>(name: string, known: readonly T[]) =>
      known.find((value) => value === params.get(name)),
    set,
  };
}

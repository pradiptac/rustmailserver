"use client";

import { usePathname, useRouter, useSearchParams } from "next/navigation";
import { useCallback, useEffect } from "react";
import { ChangingAddress } from "./changing-address";

const address = new ChangingAddress();

/** Filters of a list live in the address, so that "back" and links keep them. */
export function useFilters() {
  const params = useSearchParams();
  const router = useRouter();
  const pathname = usePathname();
  useEffect(() => address.arrived(pathname, params.toString()), [pathname, params]);
  const set = useCallback(
    (name: string, value: string) => {
      const query = address.change(pathname, window.location.search, name, value);
      router.replace(query ? `${pathname}?${query}` : pathname, { scroll: false });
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

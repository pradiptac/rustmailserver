"use client";

import { useRouter } from "next/navigation";
import { useEffect, useTransition } from "react";

/** Re-renders the server component on a timer while the tab is visible. */
export function AutoRefresh({ seconds }: { seconds: number }) {
  const router = useRouter();
  const [pending, startTransition] = useTransition();

  useEffect(() => {
    const timer = setInterval(() => {
      if (document.visibilityState === "visible") router.refresh();
    }, seconds * 1000);
    return () => clearInterval(timer);
  }, [router, seconds]);

  return (
    <button
      type="button"
      className="btn btn-sm"
      disabled={pending}
      onClick={() => startTransition(() => router.refresh())}
    >
      {pending && <span className="loading loading-spinner loading-xs" aria-hidden />}
      Check again
    </button>
  );
}

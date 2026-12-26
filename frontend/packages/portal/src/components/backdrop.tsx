"use client";

import dynamic from "next/dynamic";
import { useEffect, useState } from "react";

const SoftAurora = dynamic(() => import("../ui/soft-aurora").then((file) => file.SoftAurora), { ssr: false });

/** Behind the pages before the sign-in. Loaded only when the form is there and the browser has nothing to do. */
export function Backdrop() {
  const [ready, setReady] = useState(false);
  useEffect(() => {
    // Safari does not have it.
    if (!("requestIdleCallback" in window)) {
      const timer = setTimeout(() => setReady(true), 600);
      return () => clearTimeout(timer);
    }
    const waiting = requestIdleCallback(() => setReady(true), { timeout: 3000 });
    return () => cancelIdleCallback(waiting);
  }, []);
  return (
    <div data-slot="backdrop" className="absolute inset-0 -z-10 overflow-hidden bg-[radial-gradient(90%_70%_at_50%_100%,color-mix(in_oklab,var(--brand)_16%,transparent),transparent)]" aria-hidden>
      {ready && <SoftAurora />}
    </div>
  );
}

"use client";

import { useEffect, useState } from "react";

/**
 * The token of the link that somebody has opened. It is in the part of the address that
 * browsers never send, and is taken out of it at once: it must not stay in the history, on a
 * photo of the screen or in a bookmark. Undefined until it was looked for, null without one.
 */
export function useLinkToken() {
  const [token, setToken] = useState<string | null>();
  useEffect(() => {
    const take = () => {
      const found = new URLSearchParams(window.location.hash.slice(1)).get("token");
      if (found) window.history.replaceState(null, "", window.location.pathname);
      setToken((before) => found ?? before ?? null);
    };
    take();
    // Another link for the same page, opened in the same tab, loads nothing anew.
    window.addEventListener("hashchange", take);
    return () => window.removeEventListener("hashchange", take);
  }, []);
  return token;
}

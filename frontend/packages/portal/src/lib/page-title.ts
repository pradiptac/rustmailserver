"use client";

import { useEffect } from "react";

/**
 * Puts the name of the thing in front of the kind that the server wrote, such
 * as "example.com · BlueWave Mail" instead of "Domain · BlueWave Mail". The
 * server cannot do it: only the browser is signed in.
 */
export function usePageTitle(name: string) {
  useEffect(() => {
    const element = document.head.querySelector("title");
    if (!element) return;
    const written = element.textContent;
    const site = written.lastIndexOf(" · ");
    element.textContent = site < 0 ? name : `${name}${written.slice(site)}`;
    return () => {
      // Next.js changes the title only if the kind of page is another one.
      if (element.textContent.startsWith(name)) element.textContent = written;
    };
  }, [name]);
}

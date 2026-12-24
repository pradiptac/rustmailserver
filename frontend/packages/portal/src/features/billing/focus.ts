"use client";

import { useCallback, useEffect, useState } from "react";

function focusHeading() {
  const heading = document.querySelector<HTMLElement>("#content h1");
  if (!heading) return;
  heading.tabIndex = -1;
  heading.focus();
}

/**
 * Moves the focus to the heading of the page, for actions whose button goes away
 * with them. It would fall to the start of the page otherwise. Call it before
 * the dialog closes: the dialog gives the focus back first.
 */
export function useFocusHeading() {
  const [count, setCount] = useState(0);
  useEffect(() => {
    if (count > 0) focusHeading();
  }, [count]);
  return useCallback(() => setCount((before) => before + 1), []);
}

let arriving = false;
/** The next page with `useArrival` takes the focus. */
export const announceArrival = () => {
  arriving = true;
};
export function useArrival() {
  useEffect(() => {
    if (!arriving) return;
    arriving = false;
    focusHeading();
  }, []);
}

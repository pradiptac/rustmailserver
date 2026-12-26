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
 * with them. It would fall to the start of the page otherwise, or to a button that
 * does the opposite. Waits until the dialog is gone and has given the focus back.
 */
export function useFocusHeading() {
  const [count, setCount] = useState(0);
  useEffect(() => {
    if (count === 0) return;
    let timer = 0;
    const wait = () => {
      timer = window.setTimeout(() => (document.querySelector("[data-slot=dialog]") ? wait() : focusHeading()), 20);
    };
    wait();
    return () => clearTimeout(timer);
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

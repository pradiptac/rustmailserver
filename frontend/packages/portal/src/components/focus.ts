"use client";

import { useEffect } from "react";

/** Gives a title the focus without moving the page. */
function focusTitle(title: HTMLElement) {
  title.tabIndex = -1;
  title.focus({ preventScroll: true });
}

/**
 * Browsers drop the focus when the element that has it goes away: the button
 * "Block" after blocking, "Try again" after it worked, a link to another page.
 * People with a keyboard or a screen reader would then start at the top of the
 * page again. This gives the focus to the title of the open window, of the
 * part where it was, or of the page if that is new.
 */
export function useKeptFocus() {
  useEffect(() => {
    // The focused element, then everything around it.
    let last: Element[] = [];
    const focused = (event: FocusEvent) => {
      last = [];
      for (let at = event.target as Element | null; at; at = at.parentElement) last.push(at);
    };
    // Whoever clicks on nothing has given the focus up.
    const pressed = () => {
      if (document.activeElement === document.body) last = [];
    };
    const observer = new MutationObserver(() => {
      if (last.length === 0 || last[0]?.isConnected) return;
      if (document.activeElement && document.activeElement !== document.body) return;
      const content = document.getElementById("content");
      const part = last.find((element) => element.isConnected)?.closest("section");
      // The page behind a window cannot be used.
      const window = [...document.querySelectorAll<HTMLElement>("[data-slot=dialog]")].at(-1);
      const title =
        window?.querySelector<HTMLElement>("h2") ||
        (part && content?.contains(part) && part.querySelector<HTMLElement>("h2")) ||
        content?.querySelector<HTMLElement>("h1");
      // Without a title yet, the next change is tried.
      if (title) focusTitle(title);
    });
    document.addEventListener("focusin", focused);
    document.addEventListener("pointerup", pressed);
    observer.observe(document.body, { childList: true, subtree: true });
    return () => {
      document.removeEventListener("focusin", focused);
      document.removeEventListener("pointerup", pressed);
      observer.disconnect();
    };
  }, []);
}

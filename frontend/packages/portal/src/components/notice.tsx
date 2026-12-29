"use client";

import { CircleCheck } from "lucide-react";
import { createContext, useContext, useEffect, useState, type ReactNode } from "react";

type Say = {
  notify: (text: string) => void;
  /** Counts what is loading: 1 when it begins, -1 when it ends. */
  loading: (change: 1 | -1) => void;
};
const SayContext = createContext<Say>({ notify: () => undefined, loading: () => undefined });

/** `const notify = useNotice()`, then `notify("The customer was created.")`. For success only. */
export const useNotice = () => useContext(SayContext).notify;

/** Says that something is loading for as long as the component is there. */
export function useLoadingSaid() {
  const { loading } = useContext(SayContext);
  useEffect(() => {
    loading(1);
    return () => loading(-1);
  }, [loading]);
}

/** Before this, it would be noise: most pages are there at once. */
const SLOW = 1000;

/**
 * Shows one message for a few seconds and reads it aloud. Errors stay where
 * they happened. Both regions are always there, because screen readers only
 * report changes of regions that they know.
 */
export function Notices({ children }: { children: ReactNode }) {
  const [shown, setShown] = useState<{ text: string; id: number } | null>(null);
  const [progress, setProgress] = useState("");
  const [say] = useState<Say>(() => {
    let timer: ReturnType<typeof setTimeout> | undefined;
    let count = 0;
    let slow: ReturnType<typeof setTimeout> | undefined;
    let said = false;
    return {
      notify(text) {
        clearTimeout(timer);
        const show = () => {
          // Nothing outside an open dialog is read aloud, and it covers the message.
          if (document.querySelector("[data-slot=dialog]")) {
            timer = setTimeout(show, 50);
            return;
          }
          // Its own ID makes the same text a new message.
          setShown({ text, id: Date.now() });
          timer = setTimeout(() => setShown(null), 6000);
        };
        show();
      },
      loading(change) {
        count += change;
        clearTimeout(slow);
        if (count > 0 && !said) {
          slow = setTimeout(() => {
            said = true;
            setProgress("Loading…");
          }, SLOW);
        } else if (count === 0 && said) {
          // Not at once: often the next part begins to load.
          slow = setTimeout(() => {
            said = false;
            setProgress("Loaded.");
          }, 100);
        }
      },
    };
  });
  return (
    <SayContext value={say}>
      {children}
      <p role="status" className="sr-only">{progress}</p>
      <div role="status" data-slot="notices" className="pointer-events-none fixed inset-x-4 bottom-20 z-60 lg:bottom-4 [@media(max-height:30rem)]:bottom-4 flex justify-center sm:justify-end">
        {shown && (
          <div key={shown.id} className="pointer-events-auto flex max-w-sm animate-in items-start gap-3 rounded-xl border bg-popover px-4 py-3 text-sm text-popover-foreground shadow-lg fade-in-0 slide-in-from-bottom-2">
            <CircleCheck className="mt-0.5 size-4 shrink-0 text-success" aria-hidden />
            <span className="min-w-0 break-words">{shown.text}</span>
          </div>
        )}
      </div>
    </SayContext>
  );
}

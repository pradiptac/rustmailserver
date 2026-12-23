"use client";

import { createContext, useCallback, useContext, useRef, useState, type ReactNode } from "react";

const NoticeContext = createContext<(text: string) => void>(() => undefined);

/** `const notify = useNotice()`, then `notify("The customer was created.")`. For success only. */
export const useNotice = () => useContext(NoticeContext);

/** Shows one message for a few seconds and reads it aloud. Errors stay where they happened. */
export function Notices({ children }: { children: ReactNode }) {
  const [text, setText] = useState<string | null>(null);
  const timer = useRef<ReturnType<typeof setTimeout>>(undefined);
  const notify = useCallback((message: string) => {
    clearTimeout(timer.current);
    setText(message);
    timer.current = setTimeout(() => setText(null), 6000);
  }, []);
  return (
    <NoticeContext value={notify}>
      {children}
      <div role="status" className="toast toast-center z-40 sm:toast-end">
        {text && <div className="alert alert-success max-w-sm whitespace-normal">{text}</div>}
      </div>
    </NoticeContext>
  );
}

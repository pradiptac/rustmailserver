"use client";

import { useCallback, useEffect, useRef, useState } from "react";
import type { paths } from "./api-types";
import { address, type Data, type Options, type PathOf, type Query, type Row } from "./api";
import { answerOf } from "./session";

type Reading<P extends keyof paths> = Pick<Options<P, "get">, "path" | "query">;
type State<T> = { key: string; value?: T; error?: unknown };

/**
 * Runs `tick` every `delay` ms while the page is visible. With `watched`, also when
 * people come back to it: something may have happened in another tab.
 */
function useTimer(delay: number | null, watched: boolean, tick: () => void) {
  const latest = useRef(tick);
  useEffect(() => {
    latest.current = tick;
  });
  useEffect(() => {
    if (delay === null) return;
    const timer = setInterval(() => {
      if (document.visibilityState === "visible") latest.current();
    }, delay);
    return () => clearInterval(timer);
  }, [delay]);
  useEffect(() => {
    if (!watched) return;
    const back = () => latest.current();
    window.addEventListener("focus", back);
    return () => window.removeEventListener("focus", back);
  }, [watched]);
}

/**
 * Reads something and keeps it. `null` instead of the options waits. With
 * `refresh`, it reads again after so many ms for as long as that is not null,
 * for example while the mail server is still working, and when people come back
 * to the page from another one:
 *   useApi("/api/v1/mailboxes/{id}", { path: { id } }, (box) => (box.pending ? 2000 : null))
 */
export function useApi<P extends PathOf<"get">>(
  path: P,
  options: Reading<P> | null = {} as Reading<P>,
  refresh?: (data: Data<P>) => number | null,
) {
  const key = options && address(path, options as { path?: object; query?: object });
  const [state, setState] = useState<State<Data<P>>>({ key: "" });
  const running = useRef<AbortController | null>(null);

  const load = useCallback(async () => {
    if (key === null) return;
    running.current?.abort();
    const control = new AbortController();
    running.current = control;
    try {
      const { data } = await answerOf("GET", key, undefined, { signal: control.signal });
      setState({ key, value: data as Data<P> });
    } catch (error) {
      if (control.signal.aborted) return;
      // What was read before stays on the screen, next to the error.
      setState((old) => (old.key === key ? { ...old, error } : { key, error }));
    }
  }, [key]);
  useEffect(() => {
    void load();
    return () => running.current?.abort();
  }, [load]);

  const current = state.key === key ? state : null;
  const data = current?.value;
  useTimer(data !== undefined && refresh ? refresh(data) : null, Boolean(refresh), () => void load());
  return {
    data,
    error: current?.error ?? null,
    loading: key !== null && !current,
    /** Reads again, for example after a change. */
    reload: load,
    /** Shows what the API answered to a change without asking again. */
    set: (value: Data<P>) => key !== null && setState({ key, value }),
  };
}

/** Rows of a page if no limit is given. */
const PAGE = 50;

type ListState<R> = { key: string; rows: R[]; next: string | null; error?: unknown };

/** Reads a list page by page: `more()` adds the next page below. */
export function useList<P extends PathOf<"get">>(
  path: P,
  query: Query<P> | null = {} as Query<P>,
  options: { path?: object; refresh?: (rows: Row<P>[]) => number | null } = {},
) {
  const key = query && address(path, { path: options.path, query });
  const [state, setState] = useState<ListState<Row<P>> | null>(null);
  const [busy, setBusy] = useState(false);
  const running = useRef<AbortController | null>(null);

  /**
   * `known` rows are read again in one go, so that a refresh does not fold the
   * list. Up to one page nothing is asked for: a new row must not push out an old one.
   */
  const read = useCallback(
    async (cursor: string | null, known: number) => {
      if (key === null) return;
      running.current?.abort();
      const control = new AbortController();
      running.current = control;
      const extra = new URLSearchParams();
      if (cursor) extra.set("cursor", cursor);
      if (known > PAGE) extra.set("limit", String(Math.min(known, 100)));
      const url = extra.size > 0 ? `${key}${key.includes("?") ? "&" : "?"}${extra}` : key;
      try {
        const answer = await answerOf("GET", url, undefined, { signal: control.signal });
        const rows = (answer.data ?? []) as Row<P>[];
        const next = answer.page?.next_cursor ?? null;
        setState((old) => ({
          key,
          next,
          rows: cursor && old?.key === key ? [...old.rows, ...rows] : rows,
        }));
      } catch (error) {
        if (control.signal.aborted) return;
        setState((old) =>
          old?.key === key ? { ...old, error } : { key, rows: [], next: null, error },
        );
      }
    },
    [key],
  );
  useEffect(() => {
    void read(null, 0);
    return () => running.current?.abort();
  }, [read]);

  const current = state?.key === key ? state : null;
  const rows = current?.rows ?? [];
  const reload = useCallback(() => read(null, rows.length), [read, rows.length]);
  useTimer(current && options.refresh ? options.refresh(rows) : null, Boolean(options.refresh), () => void reload());
  return {
    rows,
    error: current?.error ?? null,
    loading: key !== null && !current,
    more: current?.next
      ? async () => {
          setBusy(true);
          await read(current.next, 0);
          setBusy(false);
        }
      : null,
    loadingMore: busy,
    reload,
  };
}

/**
 * Keys for `Idempotency-Key`. The same content keeps its key until `done`, so a
 * second click or another attempt after a lost connection does nothing twice.
 */
export function useAttempt() {
  const last = useRef<{ content: string; key: string } | null>(null);
  return {
    keyFor(body: unknown) {
      const content = JSON.stringify(body);
      if (last.current?.content !== content) {
        last.current = { content, key: crypto.randomUUID() };
      }
      return last.current.key;
    },
    done() {
      last.current = null;
    },
  };
}

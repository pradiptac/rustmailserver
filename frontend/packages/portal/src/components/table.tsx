"use client";

import { Inbox, Search } from "lucide-react";
import { useCallback, useEffect, useId, useRef, useState, type ReactNode } from "react";
import type { useFilters } from "../lib/use-filters";
import { Button } from "../ui/button";
import { Input, NativeSelect } from "../ui/input";
import { Spinner } from "../ui/spinner";
import { SelectionBar, SelectionBox, type Selection } from "./selection";
import { LoadError, Loading } from "./ui";

export type Column<R> = {
  header: string;
  cell: (row: R) => ReactNode;
  /** For amounts and numbers. */
  right?: boolean;
  /** Buttons at the end of a row; the header is only read aloud. */
  actions?: boolean;
  /** Not on a tablet, where another column says it too. */
  spare?: boolean;
};

const SPARE = "sm:max-lg:hidden";

/** Whether columns lie out of sight at the right. Touch screens and some computers show no scroll bar. */
function useMore() {
  const [more, setMore] = useState(false);
  const watch = useCallback((box: HTMLDivElement | null) => {
    if (!box) return;
    const look = () => setMore(box.scrollWidth - box.clientWidth - box.scrollLeft > 8);
    const size = new ResizeObserver(look);
    size.observe(box);
    if (box.firstElementChild) size.observe(box.firstElementChild);
    box.addEventListener("scroll", look, { passive: true });
    return () => {
      size.disconnect();
      box.removeEventListener("scroll", look);
    };
  }, []);
  return [more, watch] as const;
}

/**
 * A list from `useList`. On phones each row becomes a card with the headers in
 * front of the values. The roles keep it a table for screen readers there.
 */
export function DataTable<R extends { id: string }>({ list, columns: wanted, label, empty, selection, bare }: {
  list: {
    rows: R[];
    error: unknown;
    loading: boolean;
    more: (() => Promise<void>) | null;
    loadingMore: boolean;
    reload: () => unknown;
  };
  /** `false` leaves a column out, for example without the permission for it. */
  columns: (Column<R> | false)[];
  /** Says what the table contains. */
  label: string;
  /** Shown if there are no rows: what this is and how to get the first one. */
  empty: ReactNode;
  /** Rows can be ticked, to do something with several at once. See `useSelection`. */
  selection?: Selection<R> | false;
  /** Without a frame of its own, inside a `Card` with `flush`. */
  bare?: boolean;
}) {
  const columns = wanted.filter((column) => column !== false);
  const body = useRef<HTMLTableSectionElement>(null);
  const [more, watch] = useMore();
  /** The button moves down or disappears, so the first new row gets the focus. */
  const showMore = async () => {
    const before = list.rows.length;
    await list.more?.();
    requestAnimationFrame(() => {
      const row = body.current?.rows[before];
      if (!row) return;
      row.tabIndex = -1;
      row.focus({ preventScroll: true });
    });
  };
  if (list.loading) return <Loading />;
  if (list.error && list.rows.length === 0) return <LoadError error={list.error} retry={list.reload} />;
  if (list.rows.length === 0) {
    if (bare) return <p className="px-5 pb-5 text-sm text-muted-foreground">{empty}</p>;
    return (
      <div data-slot="empty" className="flex flex-col items-center gap-3 rounded-xl border border-dashed bg-card px-6 py-12 text-center text-sm text-muted-foreground">
        <span className="grid size-10 place-items-center rounded-lg bg-muted text-foreground">
          <Inbox className="size-5" aria-hidden />
        </span>
        <div className="max-w-prose text-balance">{empty}</div>
      </div>
    );
  }
  return (
    <div className="space-y-4">
      {list.error ? <LoadError error={list.error} retry={list.reload} /> : null}
      <div className={bare ? "[&_:is(th,td):first-child]:sm:ps-5 [&_tr]:max-sm:px-5" : "rounded-xl border bg-card shadow-xs"}>
        {selection && <SelectionBar rows={list.rows} of={selection} />}
        <div className="relative">
        <div
          ref={watch}
          // Relative, so that what is only read aloud scrolls with it and does not widen the page.
          className={`relative overflow-x-auto ${selection ? "rounded-b-xl" : "rounded-xl"}`}
          role="region"
          aria-label={label}
          tabIndex={0}
        >
          <table role="table" className="w-full text-sm max-sm:block">
            <thead role="rowgroup" className="max-sm:sr-only">
              <tr role="row">
                {selection && <th role="columnheader" scope="col" className="w-0 border-b ps-4"><span className="sr-only">Choose</span></th>}
                {columns.map((column) => (
                  <th key={column.header} role="columnheader" scope="col" className={`h-11 border-b px-4 font-medium whitespace-nowrap text-muted-foreground ${column.right ? "text-right" : "text-left"} ${column.spare ? SPARE : ""}`}>
                    {column.actions ? <span className="sr-only">{column.header}</span> : column.header}
                  </th>
                ))}
              </tr>
            </thead>
            <tbody
              ref={body}
              role="rowgroup"
              // What the bar with the actions would cover when it gets the focus.
              className={selection ? "max-sm:block [&_:is(a,input,button)]:scroll-mt-20 max-sm:[&_:is(a,input,button)]:scroll-mt-44" : "max-sm:block"}
            >
              {list.rows.map((row) => (
                <tr key={row.id} role="row" className="border-b transition-colors last:border-0 hover:bg-accent dark:border-0 dark:even:bg-muted dark:hover:bg-accent dark:max-sm:border-b max-sm:block max-sm:px-4 max-sm:py-3">
                  {selection && <td role="cell" className="w-0 py-3 ps-4 align-middle max-sm:block max-sm:w-auto max-sm:p-0"><SelectionBox row={row} of={selection} /></td>}
                  {columns.map((column, index) => (
                    <td
                      key={column.header}
                      role="cell"
                      className={`px-4 py-3 align-middle max-sm:flex max-sm:items-start max-sm:justify-between max-sm:gap-4 max-sm:px-0 max-sm:py-1 max-sm:text-right ${
                        column.right || column.actions ? "text-right tabular-nums" : ""
                      } ${index === 0 ? "font-medium" : ""} ${column.spare ? SPARE : ""}`}
                    >
                      <span aria-hidden className="shrink-0 font-normal text-muted-foreground sm:hidden">
                        {column.actions ? "" : column.header}
                      </span>
                      <span className="min-w-0 break-words">{column.cell(row) ?? "–"}</span>
                    </td>
                  ))}
                </tr>
              ))}
            </tbody>
          </table>
        </div>
        {more && <div data-slot="more-columns" aria-hidden className={`pointer-events-none absolute inset-y-0 end-0 w-12 bg-linear-to-l from-foreground/20 to-transparent ${selection ? "rounded-ee-xl" : "rounded-e-xl"}`} />}
        </div>
      </div>
      {list.more && (
        <p className="text-center">
          <Button variant="outline" size="sm" aria-disabled={list.loadingMore} onClick={() => !list.loadingMore && void showMore()}>
            {list.loadingMore && <Spinner />}
            Show more
          </Button>
        </p>
      )}
    </div>
  );
}

type Filters = ReturnType<typeof useFilters>;

/** Row of filters above a table. */
export function FilterBar({ children }: { children: ReactNode }) {
  return <div role="search" className="flex flex-wrap items-end gap-2">{children}</div>;
}

export function SearchFilter({ filters, name = "search", label }: { filters: Filters; name?: string; label: string }) {
  const current = filters.get(name) ?? "";
  const [text, setText] = useState(current);
  const { set } = filters;
  useEffect(() => {
    if (text.trim() === current) return;
    // Waits until people stop typing: searching has a small limit.
    const timer = setTimeout(() => set(name, text.trim()), 400);
    return () => clearTimeout(timer);
  }, [current, name, set, text]);
  return (
    <label className="relative w-full sm:w-72">
      <Search className="pointer-events-none absolute start-3 top-1/2 size-4 -translate-y-1/2 text-muted-foreground" aria-hidden />
      <Input look="sm" className="ps-9" type="search" value={text} placeholder={label} aria-label={label} onChange={(event) => setText(event.target.value)} />
    </label>
  );
}

export function SelectFilter({ filters, name, label, options }: {
  filters: Filters;
  name: string;
  label: string;
  options: readonly (readonly [value: string, text: string])[];
}) {
  const id = useId();
  return (
    <div>
      <label htmlFor={id} className="sr-only">{label}</label>
      <NativeSelect id={id} look="sm" className="w-auto max-w-full" value={filters.get(name) ?? ""} onChange={(event) => filters.set(name, event.target.value)}>
        <option value="">{label}: all</option>
        {options.map(([value, text]) => (
          <option key={value} value={value}>{text}</option>
        ))}
      </NativeSelect>
    </div>
  );
}

export function DateFilter({ filters, name, label }: { filters: Filters; name: string; label: string }) {
  return (
    <label className="flex max-w-full items-center gap-2 text-sm">
      <span className="text-muted-foreground">{label}</span>
      <Input look="sm" className="w-auto min-w-0" type="date" value={filters.get(name) ?? ""} onChange={(event) => filters.set(name, event.target.value)} />
    </label>
  );
}

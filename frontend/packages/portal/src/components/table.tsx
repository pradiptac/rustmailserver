"use client";

import { Search } from "lucide-react";
import { useEffect, useId, useRef, useState, type ReactNode } from "react";
import type { useFilters } from "../lib/use-filters";
import { LoadError, Loading } from "./ui";

export type Column<R> = {
  header: string;
  cell: (row: R) => ReactNode;
  /** For amounts and numbers. */
  right?: boolean;
  /** Buttons at the end of a row; the header is only read aloud. */
  actions?: boolean;
};

/**
 * A list from `useList`. On phones each row becomes a card with the headers in
 * front of the values. The roles keep it a table for screen readers there.
 */
export function DataTable<R extends { id: string }>({ list, columns: wanted, label, empty }: {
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
}) {
  const columns = wanted.filter((column) => column !== false);
  const body = useRef<HTMLTableSectionElement>(null);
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
    return (
      <div className="rounded-box border border-dashed border-base-300 bg-base-100 px-6 py-12 text-center text-base-content/75">
        {empty}
      </div>
    );
  }
  return (
    <div className="space-y-4">
      {list.error ? <LoadError error={list.error} retry={list.reload} /> : null}
      <div
        className="overflow-x-auto rounded-box border border-base-300 bg-base-100 focus-visible:outline-2"
        role="region"
        aria-label={label}
        tabIndex={0}
      >
        <table role="table" className="table max-sm:block">
          <thead role="rowgroup" className="max-sm:sr-only">
            <tr role="row">
              {columns.map((column) => (
                <th key={column.header} role="columnheader" scope="col" className={`text-base-content/75 ${column.right ? "text-right" : ""}`}>
                  {column.actions ? <span className="sr-only">{column.header}</span> : column.header}
                </th>
              ))}
            </tr>
          </thead>
          <tbody ref={body} role="rowgroup" className="max-sm:block">
            {list.rows.map((row) => (
              <tr key={row.id} role="row" className="max-sm:block max-sm:border-b max-sm:border-base-300 max-sm:px-1 max-sm:py-3 max-sm:last:border-0">
                {columns.map((column, index) => (
                  <td
                    key={column.header}
                    role="cell"
                    className={`max-sm:flex max-sm:justify-between max-sm:gap-4 max-sm:border-0 max-sm:py-1 max-sm:text-right ${
                      column.right || column.actions ? "text-right tabular-nums" : ""
                    } ${index === 0 ? "font-medium" : ""}`}
                  >
                    <span aria-hidden className="shrink-0 font-normal text-base-content/75 sm:hidden">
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
      {list.more && (
        <p className="text-center">
          <button type="button" className="btn btn-sm" aria-disabled={list.loadingMore} onClick={() => !list.loadingMore && void showMore()}>
            {list.loadingMore && <span className="loading loading-spinner loading-xs" aria-hidden />}
            Show more
          </button>
        </p>
      )}
    </div>
  );
}

type Filters = ReturnType<typeof useFilters>;

/** Row of filters above a table. */
export function FilterBar({ children }: { children: ReactNode }) {
  return <div role="search" className="flex flex-wrap items-end gap-3">{children}</div>;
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
    <label className="input input-sm w-full sm:w-64">
      <Search className="size-4 opacity-75" aria-hidden />
      <input type="search" value={text} placeholder={label} aria-label={label} onChange={(event) => setText(event.target.value)} />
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
      <select id={id} className="select select-sm w-auto" value={filters.get(name) ?? ""} onChange={(event) => filters.set(name, event.target.value)}>
        <option value="">{label}: all</option>
        {options.map(([value, text]) => (
          <option key={value} value={value}>{text}</option>
        ))}
      </select>
    </div>
  );
}

export function DateFilter({ filters, name, label }: { filters: Filters; name: string; label: string }) {
  return (
    <label className="input input-sm w-auto">
      <span className="label text-base-content/75">{label}</span>
      <input type="date" value={filters.get(name) ?? ""} onChange={(event) => filters.set(name, event.target.value)} />
    </label>
  );
}

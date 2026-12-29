"use client";

import { useId } from "react";
import { number } from "../lib/format";

const FILLS = ["text-chart-1", "text-chart-2", "text-chart-3", "text-chart-4", "text-chart-5"] as const;
/** Half of the way around is 50. */
const RADIUS = 50 / Math.PI;

/**
 * The parts of a whole, at most five. The names and numbers next to it are a table, so the
 * ring says nothing that cannot be read. `slot` keeps the colour of a part whatever else
 * is there, for example of what is unpaid.
 */
export function Ring({ parts, unit, label, format = number }: {
  parts: readonly { name: string; value: number; slot?: 0 | 1 | 2 | 3 | 4 }[];
  /** What is counted, below the sum. */
  unit: string;
  /** Says what the table contains. */
  label: string;
  format?: (value: number) => string;
}) {
  const id = useId();
  const sum = parts.reduce((all, { value }) => all + value, 0);
  const share = (value: number) => (sum > 0 ? (value / sum) * 100 : 0);
  const shown = parts.map((part, index) => ({
    ...part,
    fill: FILLS[part.slot ?? index] ?? FILLS[4],
    begin: share(parts.slice(0, index).reduce((all, { value }) => all + value, 0)),
  }));
  const several = parts.filter(({ value }) => value > 0).length > 1;
  return (
    <div className="flex flex-wrap items-center justify-center gap-x-7 gap-y-4">
      <div className="relative size-40 shrink-0">
        <svg viewBox="0 0 42 42" className="size-full -rotate-90 forced-colors:hidden" aria-hidden>
          <circle cx="21" cy="21" r={RADIUS} fill="none" strokeWidth="6.5" className="stroke-muted" />
          {shown.filter(({ value }) => value > 0).map(({ name, value, fill, begin }) => {
            // A gap between two parts, which nobody has to see by their colours alone.
            const long = Math.max(share(value) - (several ? 0.8 : 0), 0.6);
            return (
              <circle key={name} cx="21" cy="21" r={RADIUS} fill="none" stroke="currentColor" strokeWidth="6.5" strokeDasharray={`${long} ${100 - long}`} strokeDashoffset={-begin} className={fill} />
            );
          })}
        </svg>
        <p className="absolute inset-0 grid place-content-center text-center" aria-hidden>
          <span className="text-2xl leading-tight font-semibold tracking-tight tabular-nums">{format(sum)}</span>
          <span className="text-xs text-muted-foreground">{unit}</span>
        </p>
      </div>
      <table aria-labelledby={id} className="min-w-44 flex-1 text-sm">
        <caption id={id} className="sr-only">{label}: {format(sum)}</caption>
        <thead className="sr-only">
          <tr><th scope="col">Part</th><th scope="col">Number</th><th scope="col">Share</th></tr>
        </thead>
        <tbody>
          {shown.map(({ name, value, fill }) => (
            <tr key={name}>
              <th scope="row" className="py-1.5 text-left font-normal">
                <span className="flex items-center gap-2.5">
                  <svg viewBox="0 0 10 10" className={`size-2.5 shrink-0 ${fill}`} aria-hidden><circle cx="5" cy="5" r="5" fill="currentColor" /></svg>
                  {name}
                </span>
              </th>
              <td className="py-1.5 pl-3 text-right font-medium tabular-nums">{format(value)}</td>
              <td className="w-12 py-1.5 pl-3 text-right text-muted-foreground tabular-nums">{number(Math.round(share(value)))}%</td>
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}

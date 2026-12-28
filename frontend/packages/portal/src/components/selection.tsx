"use client";

import { useState, type ReactNode } from "react";
import { number } from "../lib/format";
import { CheckboxInput } from "../ui/input";

/** Rows of a list that somebody ticked, with their latest state. They stay while people search for more. */
export type Selection<R> = {
  chosen: ReadonlyMap<string, R>;
  choose: (rows: Iterable<R>) => void;
  /** The API takes no more at once. */
  most: number;
  /** What a row is called, for screen readers. */
  name: (row: R) => string;
  /** What can be done with them. Stands above the table while something is chosen. */
  actions: ReactNode;
};

export function useSelection<R extends { id: string }>(rows: readonly R[]) {
  const [chosen, setChosen] = useState<ReadonlyMap<string, R>>(new Map());
  const latest = new Map(rows.map((row) => [row.id, row]));
  return {
    chosen: new Map([...chosen].map(([id, row]) => [id, latest.get(id) ?? row])) as ReadonlyMap<string, R>,
    choose: (wanted: Iterable<R>) => setChosen(new Map([...wanted].map((row) => [row.id, row]))),
  };
}

/** Takes in what is shown as far as the limit allows it, or takes all of it out again. */
export function allShown<R extends { id: string }>(chosen: ReadonlyMap<string, R>, rows: readonly R[], most: number): R[] {
  const shown = new Set(rows.map(({ id }) => id));
  const others = [...chosen.values()].filter(({ id }) => !shown.has(id));
  if (rows.every(({ id }) => chosen.has(id))) return others;
  const more = rows.filter(({ id }) => !chosen.has(id));
  return [...chosen.values(), ...more.slice(0, Math.max(0, most - chosen.size))];
}

/** Above the rows, and in sight while people go down the list. */
export function SelectionBar<R extends { id: string }>({ rows, of }: { rows: readonly R[]; of: Selection<R> }) {
  const shown = rows.filter(({ id }) => of.chosen.has(id)).length;
  const hidden = of.chosen.size - shown;
  const full = of.chosen.size >= of.most;
  return (
    <div data-slot="selection" className="sticky top-14 z-10 flex min-h-13 flex-wrap items-center gap-x-5 gap-y-2 rounded-t-xl border-b bg-card px-4 py-2 text-sm">
      <label className="flex min-h-8 cursor-pointer items-center gap-3">
        <CheckboxInput
          checked={shown === rows.length}
          ref={(box) => {
            if (box) box.indeterminate = shown > 0 && shown < rows.length;
          }}
          onChange={() => of.choose(allShown(of.chosen, rows, of.most))}
        />
        Choose all shown
      </label>
      <p role="status" className="text-muted-foreground tabular-nums">
        {of.chosen.size > 0 && (
          <>
            {number(of.chosen.size)} chosen
            {hidden > 0 && `, ${number(hidden)} of them not shown now`}
            {full && ". More are not possible at once"}
          </>
        )}
      </p>
      {of.chosen.size > 0 && <div className="flex flex-wrap gap-2 sm:ms-auto">{of.actions}</div>}
    </div>
  );
}

/** One row of a table. On phones its line has a name like all others. */
export function SelectionBox<R extends { id: string }>({ row, of }: { row: R; of: Selection<R> }) {
  const checked = of.chosen.has(row.id);
  const others = () => [...of.chosen.values()].filter(({ id }) => id !== row.id);
  return (
    <label className="flex cursor-pointer items-center justify-between gap-4 max-sm:min-h-8">
      <span aria-hidden className="text-muted-foreground sm:hidden">Choose</span>
      <CheckboxInput
        aria-label={`Choose ${of.name(row)}`}
        checked={checked}
        disabled={!checked && of.chosen.size >= of.most}
        onChange={() => of.choose(checked ? others() : [...of.chosen.values(), row])}
      />
    </label>
  );
}

"use client";

import { useId, useState, type KeyboardEvent, type PointerEvent } from "react";
import { date, dateTime } from "../lib/format";

export type ChartLine = {
  /** Such as the name of a server. Needed as soon as there are two lines. */
  name?: string | null;
  /** One for each time. `null` where nothing was measured: that stays a gap. */
  values: readonly (number | null)[];
};

// Only colours of the theme. Lines also differ in their pattern, so nobody has to
// see colours, and twelve of them can be told apart.
const COLORS = [
  "text-chart-1",
  "text-chart-2",
  "text-chart-3",
  "text-chart-4",
];
const PATTERNS = [undefined, "7 4", "1 4", "10 4 1 4"];
const color = (index: number) => COLORS[index % COLORS.length];
const pattern = (index: number) => PATTERNS[index % PATTERNS.length];

/** 3; 3.4; 1,234. Small values keep one digit after the point. */
export const amount = (value: number) =>
  value > 0 && value < 0.05 ? "under 0.1" : value.toLocaleString("en-IN", { maximumFractionDigits: value < 10 ? 1 : 0 });

/** The end of the axis: a round number whose half is round too. */
function top(highest: number, binary: boolean) {
  const unit = binary ? 1024 ** Math.floor(Math.log(Math.max(highest, 1)) / Math.log(1024)) : 1;
  const wanted = Math.max(highest / unit, 2);
  const size = 10 ** Math.floor(Math.log10(wanted));
  return ([1, 2, ...(size > 1 ? [3] : []), 4, 6, 8].find((step) => step * size >= wanted) ?? 10) * size * unit;
}

const isDay = (time: string) => time.length === 10;
const whole = (time: string) => (isDay(time) ? date(time) : dateTime(time));

/** At most four times below the axis: hours for up to two days, otherwise days. */
function labels(times: readonly string[]) {
  const [first, last] = [times[0], times.at(-1)];
  if (!first || !last) return [];
  const hours = !isDay(first) && Date.parse(last) - Date.parse(first) <= 2 * 86_400_000;
  const text = new Intl.DateTimeFormat("en-IN", {
    ...(hours ? { timeStyle: "short" } : { day: "numeric", month: "short" }),
    ...(isDay(first) && { timeZone: "UTC" }),
  });
  const end = times.length - 1;
  const places = [...new Set([0, Math.round(end / 3), Math.round((end * 2) / 3), end])];
  return places.map((index) => ({ index, text: text.format(new Date(times[index] ?? first)) }));
}

/** One stroke for each piece without a gap. */
function strokes(values: ChartLine["values"], max: number) {
  let path = "";
  let open = false;
  values.forEach((value, index) => {
    if (value !== null) {
      const place = `${(index / Math.max(values.length - 1, 1)) * 100} ${100 - (value / max) * 100}`;
      path += (open ? "L" : "M") + place;
    }
    open = value !== null;
  });
  return path;
}

/** What is below a line, for each piece without a gap. */
function area(values: ChartLine["values"], max: number) {
  const x = (index: number) => (index / Math.max(values.length - 1, 1)) * 100;
  let path = "";
  values.forEach((value, index) => {
    if (value === null) return;
    if (missing(values[index - 1])) path += `M${x(index)} 100`;
    path += `L${x(index)} ${100 - (value / max) * 100}`;
    if (missing(values[index + 1])) path += `L${x(index)} 100Z`;
  });
  return path;
}

const missing = (value: number | null | undefined) => value === null || value === undefined;
/** Values with a gap on both sides: a line would not show them. */
const alone = (values: ChartLine["values"]) =>
  values.flatMap((value, index) => (!missing(value) && missing(values[index - 1]) && missing(values[index + 1]) ? [index] : []));

function Key({ index, bars }: { index: number; bars: boolean }) {
  return (
    <svg className={`h-3 w-5 shrink-0 ${color(index)}`} aria-hidden>
      {bars ? (
        <rect x="4" width="12" height="12" rx="2" fill="currentColor" />
      ) : (
        <line x1="1" x2="19" y1="6" y2="6" stroke="currentColor" strokeWidth="2.5" strokeLinecap="round" strokeDasharray={pattern(index)} />
      )}
    </svg>
  );
}

/**
 * Values over time as lines, or as bars for sums of days:
 *   <Chart title="Mail sent" unit="messages a day" kind="bars" times={["2026-12-01", …]} lines={[{ values: [3, null, 5] }]} />
 * Shows the values of a moment under the pointer, and with the arrow keys. All
 * of them are in the table below, which is only made when somebody opens it.
 */
export function Chart({ title, heading: Heading = "h3", unit, times, lines, kind = "line", max, format = amount, binary = false, latest, empty = "Nothing was measured in this time." }: {
  title: string;
  /** `h2` if the chart is a part of the page by itself. */
  heading?: "h2" | "h3";
  /** In words, below the title. Not needed if `format` says it. */
  unit?: string;
  /** Moments, or days such as `2026-12-23`. */
  times: readonly string[];
  /** `null` if they could not be read. */
  lines: readonly ChartLine[] | null | undefined;
  kind?: "line" | "bars";
  /** End of the axis, such as 100 for percent. Without it, it follows the values. */
  max?: number;
  format?: (value: number) => string;
  /** Round numbers for sizes, with `format={bytes}`. */
  binary?: boolean;
  /** Shows the last value with this word, such as "now". */
  latest?: string;
  empty?: string;
}) {
  const id = useId();
  const [at, setAt] = useState<number | null>(null);
  const [table, setTable] = useState(false);
  const all = lines ?? [];
  const end = times.length - 1;
  const bars = kind === "bars";
  const measured = all.flatMap(({ values }) => values.filter((value) => value !== null));
  const height = Math.max(max ?? top(Math.max(0, ...measured), binary), ...measured);
  const nameOf = ({ name }: ChartLine) => name ?? title;
  const valueAt = (line: ChartLine, index: number) => {
    const value = line.values[index];
    return value === null || value === undefined ? null : format(value);
  };
  const x = (index: number) => (bars ? ((index + 0.5) / times.length) * 100 : (index / Math.max(end, 1)) * 100);
  const y = (value: number) => 100 - (value / height) * 100;
  const now = at === null ? null : Math.min(at, end);

  const point = (event: PointerEvent<HTMLElement>) => {
    const { left, width } = event.currentTarget.getBoundingClientRect();
    const part = (event.clientX - left) / width;
    setAt(Math.min(end, Math.max(0, bars ? Math.floor(part * times.length) : Math.round(part * end))));
  };
  const press = (event: KeyboardEvent) => {
    const from = now ?? end;
    const far = Math.max(1, Math.round(times.length / 10));
    const to = {
      ArrowLeft: from - 1, ArrowDown: from - 1, ArrowRight: from + 1, ArrowUp: from + 1,
      PageDown: from - far, PageUp: from + far, Home: 0, End: end,
    }[event.key];
    if (event.key === "Escape") setAt(null);
    if (to === undefined) return;
    event.preventDefault();
    setAt(Math.min(end, Math.max(0, to)));
  };
  const said = (index: number) =>
    [whole(times[index] ?? ""), ...all.map((line) => `${all.length > 1 ? `${nameOf(line)}: ` : ""}${valueAt(line, index) ?? "not measured"}`)].join(", ");

  return (
    <figure aria-labelledby={id} className="min-w-0 space-y-3">
      <figcaption className="flex flex-wrap items-baseline justify-between gap-x-4">
        <div>
          <Heading id={id} className="font-semibold tracking-tight">{title}</Heading>
          {unit && <p className="text-sm text-muted-foreground">{unit}</p>}
        </div>
        {latest && all.length === 1 && all[0] && measured.length > 0 && (
          <p className="text-sm text-muted-foreground">
            <span className="text-lg font-semibold text-foreground">{valueAt(all[0], end) ?? "–"}</span> {latest}
          </p>
        )}
      </figcaption>
      {measured.length === 0 ? (
        <p className="rounded-lg bg-muted px-4 py-8 text-center text-sm">{lines ? empty : "This could not be read just now."}</p>
      ) : (
        <>
          {all.length > 1 && (
            <ul className="flex flex-wrap gap-x-4 gap-y-1 text-sm">
              {all.map((line, index) => (
                <li key={nameOf(line)} className="flex min-w-0 items-center gap-1.5">
                  <Key index={index} bars={bars} />
                  <span className="truncate text-muted-foreground">{nameOf(line)}</span>
                  {latest && <span className="font-medium">{valueAt(line, end) ?? "–"} <span className="font-normal text-muted-foreground">{latest}</span></span>}
                </li>
              ))}
            </ul>
          )}
          <div className="grid grid-cols-[auto_minmax(0,1fr)] gap-x-2 gap-y-1 text-xs text-muted-foreground">
            <div className="flex h-44 flex-col justify-between text-right tabular-nums" aria-hidden>
              {[height, height / 2, 0].map((value) => <span key={value} className="-my-2 whitespace-nowrap">{format(value)}</span>)}
            </div>
            <div
              role="slider"
              tabIndex={0}
              aria-labelledby={id}
              aria-valuemin={0}
              aria-valuemax={end}
              aria-valuenow={now ?? end}
              aria-valuetext={said(now ?? end)}
              className="relative h-44 touch-pan-y rounded-xs focus-visible:outline-offset-4"
              onPointerMove={point}
              onPointerDown={point}
              onPointerLeave={(event) => event.pointerType !== "touch" && setAt(null)}
              onFocus={() => setAt((old) => old ?? end)}
              onBlur={() => setAt(null)}
              onKeyDown={press}
            >
              <svg className="absolute inset-0 size-full overflow-visible" aria-hidden>
                {[0, 50, 100].map((place) => <line key={place} x2="100%" y1={`${place}%`} y2={`${place}%`} className="stroke-border" />)}
                {now !== null && (bars ? (
                  <rect x={`${(now / times.length) * 100}%`} width={`${100 / times.length}%`} height="100%" className="fill-border" />
                ) : (
                  <line x1={`${x(now)}%`} x2={`${x(now)}%`} y2="100%" className="stroke-muted-foreground" />
                ))}
                {bars && all.map((line, index) => {
                  const slot = 100 / times.length;
                  const wide = (slot * 0.7) / all.length;
                  return line.values.map((value, place) => value !== null && value > 0 && (
                    <rect
                      key={`${index} ${place}`}
                      x={`${place * slot + slot * 0.15 + index * wide}%`}
                      width={`${wide * (all.length > 1 ? 0.9 : 1)}%`}
                      y={`${y(value)}%`}
                      height={`${(value / height) * 100}%`}
                      rx="2"
                      fill="currentColor"
                      className={color(index)}
                    />
                  ));
                })}
                {!bars && (
                  <svg viewBox="0 0 100 100" preserveAspectRatio="none" className="overflow-visible">
                    {/* Only below the first line: two areas on each other would be a third colour. */}
                    {all[0] && <path d={area(all[0].values, height)} className={`${color(0)} opacity-8`} fill="currentColor" />}
                    {all.map((line, index) => (
                      <path
                        key={nameOf(line)}
                        d={strokes(line.values, height)}
                        className={color(index)}
                        fill="none"
                        stroke="currentColor"
                        strokeWidth="2"
                        strokeLinecap="round"
                        strokeLinejoin="round"
                        strokeDasharray={pattern(index)}
                        vectorEffect="non-scaling-stroke"
                      />
                    ))}
                  </svg>
                )}
                {!bars && all.map((line, index) => alone(line.values).map((place) => (
                  <circle key={`${index} ${place}`} cx={`${x(place)}%`} cy={`${y(line.values[place] ?? 0)}%`} r="2.5" fill="currentColor" className={color(index)} />
                )))}
                {!bars && now !== null && all.map((line, index) => {
                  const value = line.values[now];
                  return value !== null && value !== undefined && (
                    <circle key={nameOf(line)} cx={`${x(now)}%`} cy={`${y(value)}%`} r="4.5" fill="currentColor" strokeWidth="2" className={`stroke-card ${color(index)}`} />
                  );
                })}
              </svg>
              {now !== null && (
                <div
                  className="pointer-events-none absolute bottom-full z-10 mb-1 w-max max-w-56 rounded-lg border border-border bg-popover px-3 py-2 text-sm text-popover-foreground shadow-md"
                  style={x(now) > 50 ? { right: `${100 - x(now)}%` } : { left: `${x(now)}%` }}
                >
                  <p className="text-xs text-muted-foreground">{whole(times[now] ?? "")}</p>
                  {all.map((line, index) => (
                    <p key={nameOf(line)} className="flex items-center gap-1.5">
                      {all.length > 1 && <Key index={index} bars={bars} />}
                      <span className="font-semibold whitespace-nowrap">{valueAt(line, now) ?? "not measured"}</span>
                      {all.length > 1 && <span className="truncate text-muted-foreground">{nameOf(line)}</span>}
                    </p>
                  ))}
                </div>
              )}
            </div>
            <span />
            <div className="relative h-4" aria-hidden>
              {labels(times).map(({ index, text }) => (
                <span
                  key={index}
                  className={`absolute whitespace-nowrap ${bars ? "-translate-x-1/2" : index === 0 ? "" : index === end ? "-translate-x-full" : "-translate-x-1/2"}`}
                  style={{ left: `${x(index)}%` }}
                >
                  {text}
                </span>
              ))}
            </div>
          </div>
          <details className="text-sm" onToggle={(event) => setTable(event.currentTarget.open)}>
            <summary className="link w-fit list-none text-muted-foreground">
              Values as a table<span className="sr-only">: {title}</span>
            </summary>
            {table && (
              <div role="region" tabIndex={0} aria-label={`${title}, table`} className="mt-2 max-h-64 overflow-auto rounded-lg border border-border">
                <table className="w-full text-xs [&_:is(td,th)]:px-3 [&_:is(td,th)]:py-1.5 [&_tbody_tr]:border-t [&_thead]:sticky [&_thead]:top-0 [&_thead]:bg-card [&_thead_th]:text-left [&_thead_th]:font-medium [&_thead_th.text-right]:text-right [&_tbody_th]:text-left">
                  <thead>
                    <tr>
                      <th scope="col" className="text-muted-foreground">{times[0] && isDay(times[0]) ? "Day" : "Time"}</th>
                      {all.map((line) => <th key={nameOf(line)} scope="col" className="text-right text-muted-foreground">{line.name ?? unit ?? title}</th>)}
                    </tr>
                  </thead>
                  <tbody>
                    {times.map((time, index) => (
                      <tr key={time}>
                        <th scope="row" className="font-normal whitespace-nowrap">{whole(time)}</th>
                        {all.map((line) => <td key={nameOf(line)} className="text-right tabular-nums">{valueAt(line, index) ?? "–"}</td>)}
                      </tr>
                    )).reverse()}
                  </tbody>
                </table>
              </div>
            )}
          </details>
        </>
      )}
    </figure>
  );
}

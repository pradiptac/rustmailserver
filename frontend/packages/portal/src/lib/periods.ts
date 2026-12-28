/** Days and months of the usage history. The API counts them in Indian time. */

export type By = "day" | "month";
export type Range = { from: string; to: string };

const DAY = 86_400_000;
const india = new Intl.DateTimeFormat("en-CA", { timeZone: "Asia/Kolkata" });
export const today = (now = Date.now()) => india.format(now);

const text = (moment: number) => new Date(moment).toISOString().slice(0, 10);
const isDate = (value: string | undefined): value is string => /^\d{4}-\d{2}-\d{2}$/.test(value ?? "") && !Number.isNaN(Date.parse(value ?? ""));

/** What was chosen, and for the rest what the API takes: 30 days, or 12 months with the last one. */
export function rangeOf(by: By, chosen: { from?: string; to?: string }, now = Date.now()): Range {
  const to = isDate(chosen.to) ? chosen.to : today(now);
  if (isDate(chosen.from)) return { from: chosen.from, to };
  if (by === "day") return { from: text(Date.parse(to) - 29 * DAY), to };
  const [year = 0, month = 1] = to.split("-").map(Number);
  return { from: text(Date.UTC(year, month - 12, 1)), to };
}

/** The first day of every period, also of those without a record. At most as many as the API allows. */
export function periodsIn(by: By, { from, to }: Range): string[] {
  const found: string[] = [];
  const last = Date.parse(to);
  const [year = 0, month = 1] = from.split("-").map(Number);
  for (let step = 0; step < 400; step++) {
    const at = by === "day" ? Date.parse(from) + step * DAY : Date.UTC(year, month - 1 + step, 1);
    if (at > last) break;
    found.push(text(at));
  }
  return found;
}

/** The platform counts the messages of a day an hour after its end, and looks once an hour. */
const COUNTED_AFTER = 3 * 3_600_000;

/** Messages of a whole time: null if nobody counted. `missing` periods are finished and were not counted. */
export function messagesIn(usage: readonly { period: string; messages_sent?: number | null }[], now = Date.now()) {
  const counted = usage.flatMap(({ messages_sent }) => messages_sent ?? []);
  const missing = usage.filter((point) => (point.messages_sent ?? null) === null && point.period < today(now - COUNTED_AFTER)).length;
  return { sum: counted.length > 0 ? counted.reduce((sum, value) => sum + value, 0) : null, missing };
}

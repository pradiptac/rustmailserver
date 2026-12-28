/*
 * People choose days, the API has moments. A day begins and ends where the person sits who chooses it.
 */

const day = (typed: string, more = 0) => {
  const found = /^(\d{4})-(\d{2})-(\d{2})$/.exec(typed);
  if (!found) return null;
  // Not `+ 24 hours`: some days are longer.
  return new Date(Number(found[1]), Number(found[2]) - 1, Number(found[3]) + more);
};

/** When the day begins, or null if none was chosen. */
export const firstMoment = (typed: string) => day(typed)?.toISOString() ?? null;
/** When the day is over. */
export const endOfDay = (typed: string) => day(typed, 1)?.toISOString() ?? null;

const short = (moment: number) => new Intl.DateTimeFormat("en-IN", { day: "numeric", month: "short" }).format(moment);
/** For a list: "Away from 4 Jan" before the first day, then "Away until 5 Jan" with the last one. */
export function away({ starts_at: from, ends_at: end }: { starts_at?: string | null; ends_at?: string | null }, now = Date.now()) {
  if (from && new Date(from).getTime() > now) return `Away from ${short(new Date(from).getTime())}`;
  // The reply ends when the last day is over.
  return end ? `Away until ${short(new Date(end).getTime() - 1)}` : "Away";
}

/** What a date field shows for a moment. `end`: the moment is the end of the day that is meant. */
export function inputDay(moment: string | null | undefined, end = false) {
  if (!moment) return undefined;
  const at = new Date(new Date(moment).getTime() - (end ? 1 : 0));
  const two = (part: number) => String(part).padStart(2, "0");
  return `${at.getFullYear()}-${two(at.getMonth() + 1)}-${two(at.getDate())}`;
}

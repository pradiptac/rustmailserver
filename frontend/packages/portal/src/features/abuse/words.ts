import type { AbuseCase, AbuseCaseDetail, AbuseCaseEvent, AbuseCaseKind, AbuseCaseState, AbuseSeverity } from "../../lib/api-types";
import type { Tone } from "../../components/ui";
import { number } from "../../lib/format";

type Looks<T extends string> = Record<T, readonly [Tone, string]>;

export const STATE: Looks<AbuseCaseState> = {
  open: ["warning", "To look at"],
  blocked: ["error", "Sending blocked"],
  closed: ["neutral", "Closed"],
};
export const KIND: Looks<AbuseCaseKind> = {
  sending: ["neutral", "Unusual sending"],
  complaint: ["neutral", "Complaint"],
};
export const SEVERITY: Looks<AbuseSeverity> = {
  high: ["error", "High"],
  medium: ["warning", "Medium"],
  low: ["neutral", "Low"],
};

type Signs = Record<string, number>;
const some = (count: number, one: string, many: string) => `${number(count)} ${count === 1 ? one : many}`;

/** What was noticed, one sentence for each sign, the most telling first. */
export function signsInWords(signs: Signs): string[] {
  const {
    hours_at_limit: hours, hourly_limit: limit, refused_recipients: refused, refused_percent: percent,
    networks_in_an_hour: networks, recipients_in_a_day: day, recipients_elsewhere_in_a_day: elsewhere, complaints,
    stolen_mailboxes: stolen, mailboxes: all, within_hours: within,
  } = signs;
  return [
    stolen && `${some(stolen, "mailbox", "mailboxes")} of ${number(all ?? 0)} looked stolen and were blocked automatically within ${some(within ?? 0, "hour", "hours")}.`,
    hours && `It reached the limit of ${number(limit ?? 0)} recipients an hour in ${some(hours, "hour", "hours")} of a day.`,
    refused && `${some(refused, "recipient was", "recipients were")} refused within six hours${percent === undefined ? "" : `, ${number(percent)}% of all`}. Bought or guessed addresses look like that.`,
    networks && `Mail programs signed in from ${some(networks, "network", "different networks")} within one hour.`,
    complaints && `${some(complaints, "complaint", "complaints")} about mail from here came in. Anybody can send one, so check them first.`,
    day !== undefined && `It wrote to ${some(day, "recipient", "recipients")} in a day, ${number(elsewhere ?? 0)} of them outside the platform.`,
  ].filter((sentence) => typeof sentence === "string");
}

/** The first sign, for a list. */
export const mainSign = ({ signs, kind }: Pick<AbuseCase, "signs" | "kind">) =>
  signs.stolen_mailboxes ? "Several stolen mailboxes"
  : signs.hours_at_limit ? "Sending limit reached"
  : signs.refused_recipients ? "Many refused recipients"
  : signs.networks_in_an_hour ? "Sign-ins from many networks"
  : signs.complaints ? some(signs.complaints, "complaint", "complaints")
  : kind === "complaint" ? "Complaint" : "Blocked by a person";

const EVENTS: Record<string, string> = {
  opened: "The case was opened",
  sign: "Something new was noticed",
  blocked: "Sending was blocked",
  unblocked: "Sending was allowed again, and the case closed",
  note: "Note",
  complaint: "A complaint came in",
  closed: "The case was closed",
};
export const eventText = ({ kind, signs }: AbuseCaseEvent) =>
  kind === "platform_only"
    ? (signs as Signs | null)?.platform_only ? "Only the platform may end the block" : "The reseller may end the block again"
    : (EVENTS[kind] ?? kind);

/**
 * Whether somebody above blocked it by hand. The API then refuses to end the block, but
 * says so only when asked. After the platform changed who decides, that counts.
 */
export function blockedAbove(history: AbuseCaseDetail["history"]) {
  const last = history.findLast(({ kind }) => kind === "blocked" || kind === "platform_only");
  return last?.kind === "blocked" && !last.automatic && !last.by;
}

const HOUR = 3_600_000;
const DAY = 24 * HOUR;

/** Every hour up to now. The API leaves out those in which nothing happened. */
export function everyHour<T extends { start: string }>(rows: readonly T[], count: number, now = Date.now()) {
  const found = new Map(rows.map((row) => [Date.parse(row.start), row]));
  const last = Math.floor(now / HOUR) * HOUR;
  return Array.from({ length: count }, (_, index) => {
    const at = last - (count - 1 - index) * HOUR;
    return [new Date(at).toISOString(), found.get(at)] as const;
  });
}

/** Every day up to today, by the days that the rows have. */
export function everyDay<T extends { day: string }>(rows: readonly T[], count: number, now = Date.now()) {
  const found = new Map(rows.map((row) => [row.day, row]));
  return Array.from({ length: count }, (_, index) => {
    const day = new Date(now - (count - 1 - index) * DAY).toISOString().slice(0, 10);
    return [day, found.get(day)] as const;
  });
}

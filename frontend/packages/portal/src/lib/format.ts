/** Everything people read is written here, so that it looks the same everywhere. */

const rupees = new Intl.NumberFormat("en-IN", { style: "currency", currency: "INR" });
/** From paise, with Indian grouping: ₹1,23,456.00. */
export const money = (minor: number) => rupees.format(minor / 100);

/**
 * Paise from what somebody typed, or null if it is no amount. Without floating
 * point, because 1.15 * 100 is not 115.
 */
export function paise(text: string): number | null {
  const found = /^(\d{1,12})(?:\.(\d{1,2}))?$/.exec(text.replace(/[₹,\s]/g, ""));
  if (!found) return null;
  return Number(found[1]) * 100 + Number((found[2] ?? "").padEnd(2, "0"));
}

// Days of the billing have no time of day: they must not move with the time zone.
const day = new Intl.DateTimeFormat("en-IN", { dateStyle: "medium", timeZone: "UTC" });
const moment = new Intl.DateTimeFormat("en-IN", { dateStyle: "medium", timeStyle: "short" });

/** `2026-12-23` or a moment: 23 Dec 2026. */
export const date = (value: string) =>
  /^\d{4}-\d{2}-\d{2}$/.test(value)
    ? day.format(new Date(`${value}T00:00:00Z`))
    : new Intl.DateTimeFormat("en-IN", { dateStyle: "medium" }).format(new Date(value));
/** For sentences: 23 December 2026. */
export const longDate = (value: string) => new Intl.DateTimeFormat("en-IN", { dateStyle: "long" }).format(new Date(value));
export const dateTime = (value: string) => moment.format(new Date(value));

const relative = new Intl.RelativeTimeFormat("en", { numeric: "auto" });
export function ago(value: string, now = Date.now()) {
  const seconds = Math.round((new Date(value).getTime() - now) / 1000);
  for (const [unit, size] of [["day", 86_400], ["hour", 3600], ["minute", 60]] as const) {
    if (Math.abs(seconds) >= size) return relative.format(Math.trunc(seconds / size), unit);
  }
  return "just now";
}

const count = new Intl.NumberFormat("en-IN");
export const number = (value: number) => count.format(value);

/** Binary steps, as the mail server counts: 5 GB is 5 × 1024³. */
export function bytes(value: number) {
  const units = ["B", "KB", "MB", "GB", "TB"];
  let size = value;
  let unit = 0;
  while (size >= 1024 && unit < units.length - 1) {
    size /= 1024;
    unit += 1;
  }
  return `${size.toLocaleString("en-IN", { maximumFractionDigits: size < 10 && unit > 0 ? 1 : 0 })} ${units[unit]}`;
}

/** `past_due` becomes `Past due`. For values without a text of their own. */
export const words = (value: string) => {
  const text = value.replaceAll("_", " ").toLowerCase();
  return text.charAt(0).toUpperCase() + text.slice(1);
};

/** One address is written without the `/32` that only technicians know. */
export const network = (value: string) => value.replace(/^(\d+\.\d+\.\d+\.\d+)\/32$|^([\da-f:]+)\/128$/i, "$1$2");

const countries = new Intl.DisplayNames("en", { type: "region" });
/** `IN` becomes India. A code that nobody knows stays as it is. */
export function country(code: string) {
  try {
    return countries.of(code) ?? code;
  } catch {
    return code;
  }
}

/** Asha Verma becomes AV; the letters of any script. */
export function initials(name: string) {
  const words = name.trim().split(/\s+/).filter(Boolean);
  const first = [...(words[0] ?? "")][0] ?? "";
  const last = words.length > 1 ? ([...(words.at(-1) ?? "")][0] ?? "") : "";
  return (first + last).toUpperCase();
}

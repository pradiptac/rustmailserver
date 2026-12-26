"use client";

import type { ReactNode } from "react";
import { Field, Select } from "../../components/form";
import type { Tone } from "../../components/ui";
import type {
  Interval, Offer, PaymentOutcome, PaymentPurpose, PaymentRequestStatus, Plan, Subscription, SubscriptionStatus,
} from "../../lib/api-types";
import { bytes, date, money, number, paise } from "../../lib/format";
import { ApiFailure } from "../../lib/session";
import type { WithShared } from "../mail/types-new";
import { Alert } from "../../ui/alert";

export const STATUS: Record<SubscriptionStatus, readonly [Tone, string]> = {
  pending: ["info", "Waiting for payment"],
  active: ["success", "Active"],
  grace: ["warning", "Unpaid"],
  blocked: ["error", "Blocked, unpaid"],
  ended: ["neutral", "Ended"],
};
export const REQUEST_STATUS: Record<PaymentRequestStatus, readonly [Tone, string]> = {
  creating: ["info", "Being prepared"],
  open: ["info", "Waiting for payment"],
  paid: ["success", "Paid"],
  cancelling: ["neutral", "Being withdrawn"],
  cancelled: ["neutral", "Withdrawn"],
  expired: ["neutral", "Expired"],
  failed: ["error", "Failed"],
};
export const OUTCOME: Record<PaymentOutcome, readonly [Tone, string]> = {
  applied: ["success", "Used"],
  unapplied: ["warning", "Not used"],
  unmatched: ["error", "Not assigned"],
};
export const PURPOSE: Record<PaymentPurpose, string> = {
  top_up: "Wallet top-up",
  start: "New subscription",
  renewal: "Renewal",
  change: "Change of a subscription",
};
export const options = <T extends string>(map: Record<T, readonly [Tone, string]>) =>
  (Object.keys(map) as T[]).map((value) => [value, map[value][1]] as const);
export const known = <T extends string>(map: Record<T, unknown>) => Object.keys(map) as T[];

export const per = (interval: Interval) => (interval === "month" ? "per month" : "per year");
export const PAID: Record<Interval, string> = { month: "Monthly", year: "Yearly" };

/** The API names the first day that is not included; people expect the last one. */
export function lastDay(end: string) {
  const day = new Date(`${end}T00:00:00Z`);
  day.setUTCDate(day.getUTCDate() - 1);
  return day.toISOString().slice(0, 10);
}
export const period = (start: string, end: string) => `${date(start)} – ${date(lastDay(end))}`;

export type Includes = Pick<Plan, "aliases" | "api_access" | "domains" | "forwarders" | "mailboxes" | "storage_bytes"> & WithShared;
export const plural = (count: number, one: string, many: string) => `${number(count)} ${count === 1 ? one : many}`;

export const includes = (plan: Includes) =>
  `${plural(plan.mailboxes, "mailbox", "mailboxes")} with ${bytes(plan.storage_bytes)} each, ${plural(plan.domains, "domain", "domains")}`;
export const includesMore = (plan: Includes) =>
  `${plan.shared_mailboxes === undefined ? "" : `${plural(plan.shared_mailboxes, "shared mailbox", "shared mailboxes")}, `}${plural(plan.aliases, "alias", "aliases")} per mailbox, ${plural(plan.forwarders, "forwarding address or list", "forwarding addresses or lists")} per domain${plan.api_access ? ", API access" : ""}`;

/** Without tax, as all prices are. */
export const price = (offer: { base_minor: number; extra_mailbox_minor?: number | null }) => (
  <>
    {money(offer.base_minor)}
    {offer.extra_mailbox_minor != null && (
      <span className="block text-sm font-normal text-muted-foreground">
        + {money(offer.extra_mailbox_minor)} per extra mailbox
      </span>
    )}
  </>
);
/** The price of a whole period with its extra mailboxes. */
export const total = (offer: Pick<Offer, "base_minor" | "extra_mailbox_minor">, extra: number) =>
  offer.base_minor + extra * (offer.extra_mailbox_minor ?? 0);

export const mailboxesOf = (subscription: Subscription) =>
  subscription.plan.mailboxes + subscription.extra_mailboxes;

const typed = (data: FormData, name: string) => String(data.get(name) ?? "").trim();
export const wrong = (name: string, message: string) => new ApiFailure(0, "INVALID", message, { [name]: message });

/** Paise from a field, or the error for it. */
export function amount(data: FormData, name: string) {
  const value = paise(typed(data, name));
  if (value === null) throw wrong(name, "Enter an amount in rupees, such as 499 or 499.50.");
  return value;
}
export const optionalAmount = (data: FormData, name: string) =>
  typed(data, name) === "" ? undefined : amount(data, name);
export function whole(data: FormData, name: string) {
  const text = typed(data, name);
  if (!/^\d{1,9}$/.test(text)) throw wrong(name, "Enter a whole number.");
  return Number(text);
}
/** What an amount looks like in a field. */
export const rupees = (minor: number) => `${Math.trunc(minor / 100)}.${String(minor % 100).padStart(2, "0")}`;

export function MoneyField({ label, ...props }: Omit<Parameters<typeof Field>[0], "type" | "inputMode">) {
  return <Field {...props} label={`${label} (₹)`} inputMode="decimal" autoComplete="off" />;
}

export function IntervalSelect(props: Omit<Parameters<typeof Select>[0], "label" | "children" | "name">) {
  return (
    <Select {...props} label="Paid" name="interval">
      <option value="month">Monthly</option>
      <option value="year">Yearly</option>
    </Select>
  );
}

/** Something to know before going on. */
export function Hint({ tone = "info", action, children }: {
  tone?: "info" | "warning" | "error";
  /** What to do about it. */
  action?: ReactNode;
  children: ReactNode;
}) {
  return <Alert tone={tone} action={action}>{children}</Alert>;
}

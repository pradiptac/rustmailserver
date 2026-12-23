"use client";

import { ExternalLink } from "lucide-react";
import type { OpenPayment } from "../../lib/api-types";
import { dateTime, money } from "../../lib/format";
import { Hint } from "./parts";

/** How often to look whether something was paid. Only the API's word counts, never the way back from the payment page. */
export const awaiting = (payment: Pick<OpenPayment, "url"> | null | undefined) =>
  payment ? (payment.url ? 5000 : 2000) : null;

/** The way to the page of the payment provider. The screen around it reads again until it is paid. */
export function PayBox({ payment, what }: {
  payment: Pick<OpenPayment, "amount_minor" | "expires_at" | "url">;
  /** What happens after it: "Your subscription begins". */
  what: string;
}) {
  return (
    <Hint>
      <p className="font-medium">{money(payment.amount_minor)} to pay</p>
      {payment.url ? (
        <>
          <p>
            {what} once the payment has arrived. This page notices it by itself; it can take a minute. You can pay until{" "}
            {dateTime(payment.expires_at)}.
          </p>
          <a href={payment.url} target="_blank" rel="noopener noreferrer" className="btn btn-primary btn-sm">
            <ExternalLink className="size-4" aria-hidden />
            Pay {money(payment.amount_minor)}
            <span className="sr-only">(opens in a new tab)</span>
          </a>
        </>
      ) : (
        <p role="status" className="flex items-center gap-2">
          <span className="loading loading-spinner loading-sm" aria-hidden />
          The page to pay is being prepared. This takes a few seconds.
        </p>
      )}
    </Hint>
  );
}

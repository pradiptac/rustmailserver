"use client";

import { ExternalLink } from "lucide-react";
import { useEffect, useState } from "react";
import type { OpenPayment } from "../../lib/api-types";
import { dateTime, money } from "../../lib/format";
import { Hint } from "./parts";

/** How often to look whether something was paid. Only the API's word counts, never the way back from the payment page. */
export const awaiting = (payment: Pick<OpenPayment, "url"> | null | undefined) =>
  payment ? (payment.url ? 5000 : 2000) : null;

/** Usually the page is there after a few seconds. If not, people should not stare at a spinner. */
function Preparing() {
  const [slow, setSlow] = useState(false);
  useEffect(() => {
    const timer = setTimeout(() => setSlow(true), 20_000);
    return () => clearTimeout(timer);
  }, []);
  return (
    <p role="status">
      {slow ? (
        "The page to pay is taking longer than usual. You can leave and come back later: nothing is lost, and nothing was charged. If it is still missing tomorrow, please contact support."
      ) : (
        <span className="flex items-center gap-2">
          <span className="loading loading-dots loading-sm" aria-hidden />
          The page to pay is being prepared. This takes a few seconds.
        </span>
      )}
    </p>
  );
}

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
        <Preparing />
      )}
    </Hint>
  );
}

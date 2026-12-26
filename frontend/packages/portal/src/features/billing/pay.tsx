"use client";

import { ExternalLink } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { useNotice } from "../../components/notice";
import { useMe } from "../../components/shell";
import type { OpenPayment, PaymentRequest } from "../../lib/api-types";
import { dateTime, money } from "../../lib/format";
import { useList } from "../../lib/use-api";
import { Spinner } from "../../ui/spinner";
import { buttonLook } from "../../ui/button";
import { Hint } from "./parts";

/** How often to look whether something was paid. Only the API's word counts, never the way back from the payment page. */
export const awaiting = (payment: Pick<OpenPayment, "url"> | null | undefined) =>
  payment ? (payment.url ? 5000 : 2000) : null;

/** Usually the page is there after a few seconds. If not, people should not stare at a spinner. */
export function Preparing() {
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
          <Spinner />
          The page to pay is being prepared. This takes a few seconds.
        </span>
      )}
    </p>
  );
}

const isOpen = (request: PaymentRequest) => request.status === "creating" || request.status === "open";
const WEEK = 7 * 24 * 60 * 60 * 1000;

/**
 * What the tenant who is signed in was asked to pay, newest first. Tells people
 * when a payment arrives while they look at the page. `every` keeps reading
 * although nothing is open yet.
 */
export function useOwnRequests({ wanted, every = null, arrived }: { wanted: boolean; every?: number | null; arrived?: () => void }) {
  const { tenant } = useMe();
  const notify = useNotice();
  const mine = (request: PaymentRequest) => (request.customer ?? request.reseller) === tenant.id;
  const list = useList("/api/v1/payment-requests", wanted ? { limit: 20 } : null, {
    refresh: (all) => {
      const open = all.filter((request) => mine(request) && isOpen(request));
      return awaiting(open.find((request) => !request.url) ?? open[0]) ?? every;
    },
  });
  const rows = list.rows.filter(mine);
  const awaited = useRef(new Set<string>());
  useEffect(() => {
    for (const request of rows) {
      if (isOpen(request)) {
        awaited.current.add(request.id);
      } else if (awaited.current.delete(request.id) && request.status === "paid") {
        notify("The payment has arrived. Thank you.");
        arrived?.();
      }
    }
  });
  const [weekAgo] = useState(() => Date.now() - WEEK);
  const last = rows.at(0);
  return {
    open: rows.filter(isOpen),
    paid: rows.filter((request) => request.status === "paid").length,
    /** The newest request, if it came to nothing lately. */
    missed: (last?.status === "failed" || last?.status === "expired") && Date.parse(last.expires_at) > weekAgo ? last : null,
    loading: list.loading,
    reload: list.reload,
  };
}

/** Why nothing can be paid: the page to pay was never there, or its time is over. */
export const missedText = (request: PaymentRequest) =>
  request.status === "failed"
    ? `The page to pay ${money(request.amount_minor)} could not be made. Nothing was charged.`
    : `The time to pay ${money(request.amount_minor)} is over. Nothing was charged.`;

/** The way to the page of the payment provider. The screen around it reads again until it is paid. */
export function PayBox({ payment, what }: {
  payment: Pick<OpenPayment, "amount_minor" | "expires_at" | "url">;
  /** What happens after it: "Your subscription begins". */
  what: string;
}) {
  const [went, setWent] = useState(false);
  return (
    <Hint
      action={
        payment.url && (
          <a href={payment.url} target="_blank" rel="noopener noreferrer" className={buttonLook({ variant: went ? "outline" : "default" })} onClick={() => setWent(true)}>
            <ExternalLink aria-hidden />
            {went ? "Open the page to pay again" : `Pay ${money(payment.amount_minor)}`}
            <span className="sr-only">(opens in a new tab)</span>
          </a>
        )
      }
    >
      <p className="text-base font-medium tabular-nums">{money(payment.amount_minor)} to pay</p>
      {payment.url ? (
        <>
          {went && (
            <p role="status" className="flex items-center gap-2">
              <Spinner />
              Waiting for the confirmation. If you have paid, there is nothing more to do.
            </p>
          )}
          <p className="max-w-prose">
            {what} once the payment has arrived. This page notices it by itself; it can take a minute. You can pay until{" "}
            {dateTime(payment.expires_at)}.
          </p>
        </>
      ) : (
        <Preparing />
      )}
    </Hint>
  );
}

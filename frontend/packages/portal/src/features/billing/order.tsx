"use client";

import Link from "next/link";
import { useRouter } from "next/navigation";
import { useEffect, useEffectEvent, useId, useState, type ReactNode } from "react";
import { ErrorAlert, Field, useSubmit } from "../../components/form";
import { useNotice } from "../../components/notice";
import { useMe } from "../../components/shell";
import { Badge, Card, Loaded, Loading, PageHeader } from "../../components/ui";
import { api } from "../../lib/api";
import type { Choice, Interval, Offer, Plan, Quote, Subscription } from "../../lib/api-types";
import { date, money } from "../../lib/format";
import { useLinks } from "../../lib/links";
import { ApiFailure, errorText } from "../../lib/session";
import { useApi, useAttempt } from "../../lib/use-api";
import { useFilters } from "../../lib/use-filters";
import { Alert } from "../../ui/alert";
import { Button } from "../../ui/button";
import { RadioInput } from "../../ui/input";
import { Spinner } from "../../ui/spinner";
import { CustomerSelect } from "../tenants/customer-select";
import { announceArrival } from "./focus";
import { MissingAddress, Spendable, usePayer, type Payer } from "./payer";
import { Hint, includes, includesMore, IntervalSelect, per, period, plural, wrong } from "./parts";

/** A name and what the API says about it. While a new answer is on its way, only the place of the old one stays. */
function Line({ name, old, strong, children }: { name: string; old: boolean; strong?: boolean; children: ReactNode }) {
  return (
    <div className={strong ? "flex flex-wrap items-baseline justify-between gap-x-4 border-b pb-3" : ""}>
      <dt className={strong ? "font-medium" : "text-muted-foreground"}>{name}</dt>
      <dd className={`tabular-nums ${strong ? "text-2xl font-semibold tracking-tight" : "font-medium"}`}>
        <span className={old ? "animate-pulse rounded-md bg-muted" : ""}>
          <span className={old ? "invisible" : ""}>{children}</span>
        </span>
      </dd>
    </div>
  );
}

/** What the API calculated: nothing here is worked out by the browser. */
function QuoteFacts({ quote, old }: { quote: Quote; old: boolean }) {
  const tax = quote.cgst_minor + quote.sgst_minor + quote.igst_minor;
  const later = quote.effect === "renewal";
  return (
    <dl className="space-y-3">
      {!later && <Line name="Now, with tax" old={old} strong>{money(quote.amount_minor)}</Line>}
      {!later && (
        <Line name="Of that" old={old}>
          {money(quote.net_minor)} + {money(tax)} GST ({quote.igst_minor > 0 ? "IGST" : "CGST and SGST"}, {quote.tax_rate_bp / 100} %)
        </Line>
      )}
      <Line name={later ? "Begins" : "Covers"} old={old}>{later ? date(quote.period_start) : period(quote.period_start, quote.period_end)}</Line>
      <Line name="Each renewal, at today’s prices" old={old}>
        {quote.renewal_minor == null ? "Not for sale at the moment" : `${money(quote.renewal_minor)} with tax`}
      </Line>
    </dl>
  );
}

/** One or both prices next to a plan. */
function Offers({ offers, chosen }: { offers: Offer[]; chosen: Interval }) {
  const offer = offers.find((one) => one.interval === chosen);
  if (!offer) return <span className="text-sm text-muted-foreground">Not sold {per(chosen)}</span>;
  return (
    <span className="tabular-nums">
      <span className="block text-xl font-semibold tracking-tight">{money(offer.base_minor)}</span>
      <span className="block text-sm text-muted-foreground">{per(chosen)}, without tax</span>
      {offer.extra_mailbox_minor != null && (
        <span className="block text-sm text-muted-foreground">+ {money(offer.extra_mailbox_minor)} per extra mailbox</span>
      )}
    </span>
  );
}

/** Whole numbers that the API takes, or the error for the field. */
function extraMailboxes(typed: string) {
  if (!/^\d{1,9}$/.test(typed)) throw wrong("extra_mailboxes", "Enter a whole number.");
  if (Number(typed) > MOST_EXTRA) throw wrong("extra_mailboxes", `Enter between 0 and ${MOST_EXTRA}.`);
  return Number(typed);
}
const MOST_EXTRA = 10_000;

/** What came back for one choice. `again`: it is no longer sure, and asked for once more. */
type Answer = { quote?: Quote; error?: unknown; again?: boolean };

/**
 * Plan, interval and extra mailboxes, with the exact amount next to them, which
 * follows each change. The button orders what the shown amount is for.
 * `customer` is whom it is for, absent for one's own; with `change`, that
 * subscription is changed.
 */
export function OrderForm({ title, customer, change, payer, after, done, cancel }: {
  /** Of the choice. */
  title: string;
  /** `via` is the reseller in between, whose wallet is charged as well. */
  customer?: { id: string; name: string; via?: string | null };
  change?: Subscription;
  /** To say early that a wallet cannot pay. */
  payer?: Payer;
  /** Stands below the amount. */
  after?: ReactNode;
  done: (subscription: Subscription) => void;
  cancel?: () => void;
}) {
  const me = useMe();
  const platform = me.tenant.kind === "platform";
  const plans = useApi("/api/v1/plans", { query: { status: "active", limit: 200 } });
  // The platform has no offers from above. Its own prices are what others pay.
  const own = useApi("/api/v1/prices", platform ? { query: { limit: 200 } } : null);
  const [{ plan, interval, extra }, setChoice] = useState(() => {
    const running = change && (change.next ?? { plan: change.plan.id, interval: change.interval, extra_mailboxes: change.extra_mailboxes });
    return { plan: running?.plan ?? "", interval: running?.interval ?? ("month" as Interval), extra: String(running?.extra_mailboxes ?? 0) };
  });
  // Kept by choice, so an answer that comes late never stands for another one.
  const key = JSON.stringify([plan, interval, extra]);
  const [{ answers, last }, setKnown] = useState<{ answers: Record<string, Answer>; last?: Quote }>({ answers: {} });
  const learn = (answer: Answer) =>
    setKnown((old) => ({ answers: { ...old.answers, [key]: { ...old.answers[key], ...answer } }, last: answer.quote ?? old.last }));
  const answer = answers[key];
  const asking = plan !== "" && (!answer || Boolean(answer.again));

  const preview = (signal?: AbortSignal) => {
    const body: Choice = { plan, interval, extra_mailboxes: extraMailboxes(extra) };
    return change
      ? api("post", "/api/v1/subscriptions/{id}/preview", { path: { id: change.id }, body, ...(signal && { signal }) })
      : api("post", "/api/v1/subscriptions/preview", { body: { ...body, customer: customer?.id }, ...(signal && { signal }) });
  };
  const ask = useEffectEvent(async (signal: AbortSignal) => {
    try {
      const quote = await preview(signal);
      learn({ quote, error: undefined, again: false });
    } catch (error) {
      if (!signal.aborted) learn({ quote: undefined, error, again: false });
    }
  });
  useEffect(() => {
    if (!asking) return;
    const control = new AbortController();
    // Waits until people stop choosing and typing.
    const timer = setTimeout(() => void ask(control.signal), 400);
    return () => {
      clearTimeout(timer);
      control.abort();
    };
  }, [key, asking]);

  /** The error of an order belongs to its choice. */
  const [told, setTold] = useState(false);
  const attempt = useAttempt();
  // The form goes away with the order. Until then, nothing else can be ordered.
  const [ordered, setOrdered] = useState(false);
  const { onSubmit, pending, message } = useSubmit(async () => {
    if (!answer?.quote) return;
    setTold(true);
    const body = { plan, interval, extra_mailboxes: Number(extra), amount_minor: answer.quote.amount_minor };
    const idempotencyKey = attempt.keyFor([change?.id ?? customer?.id, body]);
    let result;
    try {
      // The API refuses another amount than the shown one. A change for later has none, so its price is compared here.
      if (answer.quote.effect === "renewal") {
        const now = await preview();
        if (now.effect !== "renewal" || now.renewal_minor !== answer.quote.renewal_minor) {
          throw new ApiFailure(409, "CONFLICT", "The amount has changed. Look at it again before you order.");
        }
      }
      result = change
        ? await api("post", "/api/v1/subscriptions/{id}/change", { path: { id: change.id }, body, idempotencyKey })
        : await api("post", "/api/v1/subscriptions", { body: { ...body, customer: customer?.id }, idempotencyKey });
    } catch (error) {
      // Mostly another amount than the shown one. People have to see the new one and order again.
      if (error instanceof ApiFailure && error.status === 409) learn({ again: true });
      throw error;
    }
    attempt.done();
    setOrdered(true);
    done(result);
  });
  const busy = pending || ordered;
  const pick = (next: { plan?: string; interval?: Interval; extra?: string }) => {
    if (busy) return;
    setTold(false);
    setChoice((old) => ({ ...old, ...next }));
  };

  const offersOf = (one: Plan): Offer[] =>
    platform
      ? (own.data ?? []).filter((row) => row.plan === one.id && !row.customer && !row.reseller)
      : one.offers;
  /** What the plan costs whoever is looking, if that is known. */
  const chosen = plans.data?.find((one) => one.id === plan);
  const extraPrice = chosen && offersOf(chosen).find((offer) => offer.interval === interval)?.extra_mailbox_minor;

  const quote = asking ? undefined : answer?.quote;
  const { extra_mailboxes: wrongNumber, ...others } = answer?.error instanceof ApiFailure ? answer.error.fields : {};
  const failure = !answer?.error ? "" : wrongNumber ? Object.values(others).join(" ") : Object.values(others).join(" ") || errorText(answer.error);
  // Asking again changes nothing about these.
  const final = answer?.error instanceof ApiFailure && [403, 404].includes(answer.error.status);
  // What is no longer true leaves its place, so that nothing moves.
  const seen = quote ?? (answer?.error ? undefined : last);
  const old = !quote;
  const online = seen?.effect === "payment";
  const poor = Boolean(seen?.effect === "now" && payer?.wallet && seen.amount_minor > Math.max(payer.wallet.left, 0));
  const blocked = Boolean(!change && seen?.too_much) || poor;
  const ready = Boolean(quote) && !blocked && !busy;
  const reason = useId();
  const notes = seen && (seen.owed_days > 0 || poor || seen.too_much);
  const label = !quote
    ? change ? "Change" : "Order"
    : quote.effect === "renewal"
      ? `Change on ${date(quote.period_start)}`
      : quote.amount_minor === 0
        ? change ? "Change now" : "Order for free"
        : quote.effect === "payment"
          ? `Order and pay ${money(quote.amount_minor)}`
          : `Order for ${money(quote.amount_minor)}`;

  return (
    <Loaded from={plans}>
      {(rows) =>
        rows.length === 0 ? (
          <Hint>
            <p>There is no plan to order yet. {platform ? "Create one under “Plans” and give it a price." : "Please contact your provider."}</p>
          </Hint>
        ) : (
          <div className="grid items-start gap-6 xl:grid-cols-[minmax(0,1fr)_21rem]">
            <Card title={title}>
              <div className={`space-y-5 transition-opacity ${busy ? "opacity-60" : ""}`}>
                <div className="max-w-xs">
                  <IntervalSelect value={interval} onChange={(event) => pick({ interval: event.target.value as Interval })} />
                </div>
                <fieldset className="min-w-0">
                  <legend className="mb-2 text-sm font-medium">Plan</legend>
                  <div className="grid gap-3 md:grid-cols-2">
                    {rows.map((one) => {
                      const sold = platform || one.offers.some((offer) => offer.interval === interval) || one.id === change?.plan.id;
                      return (
                        <label
                          key={one.id}
                          className={`flex min-w-0 flex-col gap-3 rounded-xl border p-4 transition-colors has-checked:border-primary has-checked:bg-accent/50 has-checked:ring-1 has-checked:ring-primary ${sold ? "cursor-pointer hover:border-input" : "border-dashed"}`}
                        >
                          <span className="flex items-start gap-2">
                            <span className="min-w-0 flex-1">
                              <span className="font-medium wrap-anywhere">{one.name}</span>
                              {one.id === change?.plan.id && <Badge dot={false} className="ml-2">Current</Badge>}
                            </span>
                            <RadioInput
                              name="plan"
                              value={one.id}
                              className="mt-0.5"
                              checked={plan === one.id}
                              disabled={!sold}
                              onChange={() => pick({ plan: one.id })}
                              required
                            />
                          </span>
                          <Offers offers={offersOf(one)} chosen={interval} />
                          <span className="mt-auto space-y-1 border-t pt-3 text-sm">
                            <span className="block">{includes(one)}</span>
                            <span className="block text-muted-foreground">{includesMore(one)}</span>
                          </span>
                        </label>
                      );
                    })}
                  </div>
                </fieldset>
                <div className="max-w-xs">
                  <Field
                    label="Extra mailboxes"
                    name="extra_mailboxes"
                    type="number"
                    min={0}
                    max={MOST_EXTRA}
                    value={extra}
                    onChange={(event) => pick({ extra: event.target.value })}
                    error={wrongNumber}
                    hint={
                      !chosen
                        ? "Beyond the ones that the plan includes."
                        : extraPrice != null
                          ? `${money(extraPrice)} each ${per(interval)}, without tax.`
                          : platform ? "Beyond the ones that the plan includes." : "This plan has none for sale."
                    }
                    required
                  />
                </div>
              </div>
            </Card>
            <div className="space-y-6 xl:sticky xl:top-20">
              <form method="post"
                onSubmit={(event) => {
                  if (ready) void onSubmit(event);
                  else event.preventDefault();
                }}
              >
                <Card
                  title={change ? "Exact amount" : customer ? `Subscription for ${customer.name}` : "Your order"}
                  hint={
                    chosen
                      ? `${chosen.name}${Number(extra) > 0 ? ` with ${plural(Number(extra), "extra mailbox", "extra mailboxes")}` : ""}, paid ${interval === "month" ? "monthly" : "yearly"}`
                      : "Choose a plan. The exact amount appears here."
                  }
                >
                  <div className="space-y-4 text-sm">
                    {seen ? (
                      <QuoteFacts quote={seen} old={old} />
                    ) : (
                      asking && !answer?.error && (
                        <p className="flex items-center gap-2 text-muted-foreground">
                          <Spinner />
                          The amount is being calculated…
                        </p>
                      )
                    )}
                    <div role="alert" className={failure ? "" : "sr-only"}>
                      {failure && (
                        <Alert
                          tone="error"
                          action={
                            !final && (
                              <Button variant="outline" size="sm" aria-disabled={asking} onClick={() => !asking && learn({ again: true })}>
                                {asking && <Spinner />}
                                Try again
                              </Button>
                            )
                          }
                        >
                          {failure}
                        </Alert>
                      )}
                    </div>
                    {/* Read aloud when it changes. What is only the place of an old text is not. */}
                    <div id={reason} role="status" className={`${notes ? "space-y-4" : "sr-only"} ${old ? "invisible" : ""}`}>
                      <span className="sr-only">
                        {quote && (quote.effect === "renewal" ? `Begins: ${date(quote.period_start)}` : `Now, with tax: ${money(quote.amount_minor)}`)}
                      </span>
                      {seen && seen.owed_days > 0 && (
                        <Hint tone="warning">
                          <p>
                            The amount includes {seen.owed_days} {seen.owed_days === 1 ? "day" : "days"} that were used after the last paid period.
                          </p>
                        </Hint>
                      )}
                      {seen && poor && payer && <Spendable payer={payer} amount={seen.amount_minor} />}
                      {seen?.too_much && (
                        <Hint tone={blocked ? "error" : "warning"}>
                          <p>{seen.too_much}</p>
                          {!blocked && <p>If that is still so at the renewal, the present plan goes on.</p>}
                        </Hint>
                      )}
                    </div>
                    {payer && !poor && <Spendable payer={payer} />}
                    {seen && !blocked && (
                      <div className={`text-muted-foreground ${old ? "invisible" : ""}`}>
                        {seen.effect === "now" && seen.amount_minor > 0 && !platform && (
                          <p>
                            The amount leaves your wallet now
                            {customer?.via && `, and what ${customer.via} pays you leaves its wallet`}. {change ? "The change" : "The subscription"} begins at once.
                          </p>
                        )}
                        {seen.effect === "now" && seen.amount_minor > 0 && platform && (
                          <p>The wallets of the resellers above this customer are charged now. {change ? "The change" : "The subscription"} begins at once.</p>
                        )}
                        {seen.effect === "renewal" && <p>Nothing is charged now. Until then everything stays as it is.</p>}
                        {online && (
                          <p>
                            {customer
                              ? `${customer.name} gets a page to pay online. It begins once that is paid.`
                              : `Next you get a page to pay online. ${change ? "The change" : "Your subscription"} begins once the payment has arrived.`}
                          </p>
                        )}
                      </div>
                    )}
                    <ErrorAlert>{told && !busy && message}</ErrorAlert>
                    <div className="grid gap-2">
                      <Button type="submit" size="lg" className="w-full" aria-disabled={!ready} aria-describedby={reason}>
                        {busy && <Spinner />}
                        {label}
                      </Button>
                      {cancel && <Button variant="outline" size="lg" onClick={() => !busy && cancel()}>Cancel</Button>}
                    </div>
                  </div>
                </Card>
              </form>
              {after}
            </div>
          </div>
        )
      }
    </Loaded>
  );
}

/** What the customer pays the caller, if both are known. Only for its direct seller. */
function SalePrices({ customer }: { customer: string }) {
  const prices = useApi("/api/v1/prices", { query: { limit: 200 } });
  const rows = prices.data ?? [];
  const apply = rows.filter(
    (row) =>
      row.customer === customer ||
      (!row.customer && !row.reseller && !rows.some((own) => own.customer === customer && own.plan === row.plan && own.interval === row.interval)),
  );
  if (!prices.data) return null;
  if (apply.length === 0) {
    return (
      <p className="text-sm">
        You have not set a price that applies to this customer. You can order anyway. If you set one under “My prices”, it is shown with
        the subscription.
      </p>
    );
  }
  return (
    <ul className="space-y-2 text-sm">
      {apply.map((row) => (
        <li key={row.id} className="flex flex-wrap justify-between gap-x-4">
          <span>{row.plan_display_name}</span>
          <span className="font-medium tabular-nums">{money(row.base_minor)} {per(row.interval)}</span>
        </li>
      ))}
    </ul>
  );
}

/** The page where sellers and the platform order for a customer. */
export function OrderSubscription({ customer }: { customer?: string }) {
  const me = useMe();
  const filters = useFilters();
  const id = customer ?? filters.get("customer");
  const [first] = useState(customer ? undefined : id);
  const initial = useApi("/api/v1/customers/{id}", first ? { path: { id: first } } : null);
  const found = useApi("/api/v1/customers/{id}", id ? { path: { id } } : null);
  const payer = usePayer(found.data);
  const links = useLinks();
  const router = useRouter();
  const notify = useNotice();

  function done(subscription: Subscription) {
    notify(subscription.status === "active" ? "The subscription has started." : "Ordered. It starts once it is paid.");
    const place = links.subscription?.(subscription.id);
    if (!place) return;
    announceArrival();
    router.push(place);
  }
  return (
    <>
      <PageHeader title="New subscription" hint="Choose a customer and a plan. You see the exact amount before you order." />
      {!customer && (
        <Card title="Customer">
          <div className="max-w-md">
            {initial.loading ? (
              <Loading />
            ) : (
              <CustomerSelect
                name="customer"
                initial={initial.data && { id: initial.data.id, name: initial.data.name }}
                onChoose={(choice) => filters.set("customer", choice?.id ?? "")}
              />
            )}
          </div>
        </Card>
      )}
      {id && (
        <Loaded from={found}>
          {(data) =>
            data.subscription_state && data.subscription_state !== "blocked" && data.subscription_state !== "pending" ? (
              <Hint>
                <p>
                  {data.name} already has a subscription ({data.plan_name}).{" "}
                  {links.customer && <Link className="link" href={links.customer(data.id)}>Open the customer</Link>} to change it.
                </p>
              </Hint>
            ) : payer.loading ? (
              <Loading />
            ) : payer.noAddress ? (
              <MissingAddress of={payer.noAddress} platform={payer.platform} />
            ) : (
              <OrderForm
                key={data.id}
                title={me.tenant.kind === "platform" ? "Plan" : "Plan and what it costs you"}
                payer={payer}
                customer={{ id: data.id, name: data.name, via: data.reseller === me.tenant.id ? null : data.reseller_name }}
                done={done}
                after={
                  data.reseller && data.reseller === me.tenant.id && (
                    <Card title={`What ${data.name} pays you, without tax`}>
                      <SalePrices customer={data.id} />
                    </Card>
                  )
                }
              />
            )
          }
        </Loaded>
      )}
    </>
  );
}

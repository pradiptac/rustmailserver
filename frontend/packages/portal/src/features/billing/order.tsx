"use client";

import Link from "next/link";
import { useRouter } from "next/navigation";
import { useState } from "react";
import { FormDialog } from "../../components/dialog";
import { ErrorAlert, Field, SubmitButton, useSubmit } from "../../components/form";
import { useNotice } from "../../components/notice";
import { useMe } from "../../components/shell";
import { Card, Facts, Loaded, Loading, PageHeader } from "../../components/ui";
import { api } from "../../lib/api";
import type { Choice, Interval, Offer, Plan, Quote, Subscription } from "../../lib/api-types";
import { date, money } from "../../lib/format";
import { useLinks } from "../../lib/links";
import { may } from "../../lib/roles";
import { useApi, useAttempt } from "../../lib/use-api";
import { useFilters } from "../../lib/use-filters";
import { CustomerSelect } from "../tenants/customer-select";
import { announceArrival } from "./focus";
import { MissingAddress, Spendable, usePayer, type Payer } from "./payer";
import { Hint, includes, includesMore, IntervalSelect, per, period, plural, price, whole } from "./parts";

/** What the API calculated: nothing here is worked out by the browser. */
function QuoteFacts({ quote }: { quote: Quote }) {
  const tax = quote.cgst_minor + quote.sgst_minor + quote.igst_minor;
  return (
    <>
      <Facts
        items={[
          quote.effect !== "renewal" && ["Now, with tax", <strong key="now" className="text-lg tabular-nums">{money(quote.amount_minor)}</strong>],
          quote.effect !== "renewal" && [
            "Of that",
            `${money(quote.net_minor)} + ${money(tax)} GST (${quote.igst_minor > 0 ? "IGST" : "CGST and SGST"}, ${quote.tax_rate_bp / 100} %)`,
          ],
          [quote.effect === "renewal" ? "Begins" : "Covers", quote.effect === "renewal" ? date(quote.period_start) : period(quote.period_start, quote.period_end)],
          ["Each renewal, at today’s prices", quote.renewal_minor == null ? "Not for sale at the moment" : `${money(quote.renewal_minor)} with tax`],
        ]}
      />
      {quote.owed_days > 0 && (
        <Hint tone="warning">
          <p>
            The amount includes {quote.owed_days} {quote.owed_days === 1 ? "day" : "days"} that were used after the last paid period.
          </p>
        </Hint>
      )}
    </>
  );
}

/** One or both prices next to a plan. */
function Offers({ offers, chosen }: { offers: Offer[]; chosen: Interval }) {
  const offer = offers.find((one) => one.interval === chosen);
  if (!offer) return <span className="text-sm text-base-content/75">Not sold {per(chosen)}</span>;
  return (
    <span className="sm:text-right tabular-nums">
      {price(offer)}
      <span className="block text-sm text-base-content/75">{per(chosen)}, without tax</span>
    </span>
  );
}

/**
 * Plan, interval and extra mailboxes, then the exact amount, then the order.
 * `customer` is whom it is for, absent for one's own; with `change`, that
 * subscription is changed.
 */
export function OrderForm({ customer, change, payer, done, cancel }: {
  /** `via` is the reseller in between, whose wallet is charged as well. */
  customer?: { id: string; name: string; via?: string | null };
  change?: Subscription;
  /** To say early that a wallet cannot pay. */
  payer?: Payer;
  done: (subscription: Subscription) => void;
  cancel?: () => void;
}) {
  const me = useMe();
  const platform = me.tenant.kind === "platform";
  const plans = useApi("/api/v1/plans", { query: { status: "active", limit: 200 } });
  // The platform has no offers from above. Its own prices are what others pay.
  const own = useApi("/api/v1/prices", platform ? { query: { limit: 200 } } : null);
  const running = change ? (change.next ?? { plan: change.plan.id, interval: change.interval, extra_mailboxes: change.extra_mailboxes }) : null;
  const [plan, setPlan] = useState(running?.plan ?? "");
  const [interval, setInterval] = useState<Interval>(running?.interval ?? "month");
  const [quoted, setQuoted] = useState<{ choice: Choice; quote: Quote } | null>(null);
  const attempt = useAttempt();

  const { onSubmit, pending, fields, message } = useSubmit(async (data) => {
    const choice: Choice = { plan, interval, extra_mailboxes: whole(data, "extra_mailboxes") };
    const quote = change
      ? await api("post", "/api/v1/subscriptions/{id}/preview", { path: { id: change.id }, body: choice })
      : await api("post", "/api/v1/subscriptions/preview", { body: { ...choice, customer: customer?.id } });
    setQuoted({ choice, quote });
  });

  async function order() {
    if (!quoted) return;
    const { choice, quote } = quoted;
    const body = { ...choice, amount_minor: quote.amount_minor };
    const idempotencyKey = attempt.keyFor([change?.id ?? customer?.id, body]);
    const result = change
      ? await api("post", "/api/v1/subscriptions/{id}/change", { path: { id: change.id }, body, idempotencyKey })
      : await api("post", "/api/v1/subscriptions", { body: { ...body, customer: customer?.id }, idempotencyKey });
    attempt.done();
    done(result);
  }

  const offersOf = (one: Plan): Offer[] =>
    platform
      ? (own.data ?? []).filter((row) => row.plan === one.id && !row.customer && !row.reseller)
      : one.offers;
  /** What the plan costs whoever is looking, if that is known. */
  const chosen = plans.data?.find((one) => one.id === plan);
  const extra = chosen && offersOf(chosen).find((offer) => offer.interval === interval)?.extra_mailbox_minor;
  const { choice, quote } = quoted ?? {};
  const online = quote?.effect === "payment";
  const poor = Boolean(quote?.effect === "now" && payer?.wallet && quote.amount_minor > Math.max(payer.wallet.left, 0));
  const blocked = Boolean(!change && quote?.too_much) || poor;
  const label = !quote
    ? ""
    : quote.effect === "renewal"
      ? `Change on ${date(quote.period_start)}`
      : quote.amount_minor === 0
        ? change ? "Change now" : "Order for free"
        : online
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
          <>
          <form onSubmit={onSubmit} className="space-y-5">
            <ErrorAlert>{message}</ErrorAlert>
            <div className="max-w-xs">
              <IntervalSelect value={interval} onChange={(event) => setInterval(event.target.value as Interval)} />
            </div>
            <fieldset className="space-y-3">
              <legend className="mb-2 text-sm font-medium">Plan</legend>
              {rows.map((one) => {
                const sold = platform || one.offers.some((offer) => offer.interval === interval) || one.id === change?.plan.id;
                return (
                  <label
                    key={one.id}
                    className={`flex items-start gap-3 rounded-box border p-4 has-checked:border-primary ${sold ? "cursor-pointer border-base-300" : "border-dashed border-base-300"}`}
                  >
                    <input
                      type="radio"
                      name="plan"
                      value={one.id}
                      className="radio radio-primary mt-0.5"
                      checked={plan === one.id}
                      disabled={!sold}
                      onChange={() => setPlan(one.id)}
                      required
                    />
                    <span className="flex min-w-0 flex-1 flex-wrap justify-between gap-x-6 gap-y-1">
                      <span className="min-w-0">
                        <span className="font-medium">{one.name}</span>
                        {one.id === change?.plan.id && <span className="badge badge-soft badge-primary ml-2">Current</span>}
                        <span className="block text-sm text-base-content/75">{includes(one)}</span>
                        <span className="block text-sm text-base-content/75">{includesMore(one)}</span>
                      </span>
                      <Offers offers={offersOf(one)} chosen={interval} />
                    </span>
                  </label>
                );
              })}
            </fieldset>
            <div className="max-w-xs">
              <Field
                label="Extra mailboxes"
                name="extra_mailboxes"
                type="number"
                min={0}
                max={10000}
                defaultValue={running?.extra_mailboxes ?? 0}
                error={fields.extra_mailboxes}
                hint={
                  !chosen
                    ? "Beyond the ones that the plan includes."
                    : extra != null
                      ? `${money(extra)} each ${per(interval)}, without tax.`
                      : platform ? "Beyond the ones that the plan includes." : "This plan has none for sale."
                }
                required
              />
            </div>
            <div className="flex flex-wrap gap-2">
              <SubmitButton pending={pending} small>Show the exact amount</SubmitButton>
              {cancel && <button type="button" className="btn" onClick={cancel}>Cancel</button>}
            </div>
          </form>
            {quote && choice && (
              <FormDialog
                title={change ? "Change the subscription" : customer ? `Subscription for ${customer.name}` : "Your order"}
                submit={blocked ? "Choose again" : label}
                close={() => setQuoted(null)}
                action={async () => {
                  if (!blocked) await order();
                }}
              >
                <p className="font-medium">
                  {rows.find((one) => one.id === choice.plan)?.name}
                  {choice.extra_mailboxes ? ` with ${plural(choice.extra_mailboxes, "extra mailbox", "extra mailboxes")}` : ""}, paid{" "}
                  {choice.interval === "month" ? "monthly" : "yearly"}
                </p>
                <QuoteFacts quote={quote} />
                {poor && payer && <Spendable payer={payer} amount={quote.amount_minor} />}
                {quote.too_much && (
                  <Hint tone={blocked ? "error" : "warning"}>
                    <p>{quote.too_much}</p>
                    {!blocked && <p>If that is still so at the renewal, the present plan goes on.</p>}
                  </Hint>
                )}
                {!blocked && quote.effect === "now" && quote.amount_minor > 0 && !platform && (
                  <p>
                    The amount leaves your wallet now
                    {customer?.via && `, and what ${customer.via} pays you leaves its wallet`}. {change ? "The change" : "The subscription"} begins at once.
                  </p>
                )}
                {!blocked && quote.effect === "now" && quote.amount_minor > 0 && platform && (
                  <p>The wallets of the resellers above this customer are charged now. {change ? "The change" : "The subscription"} begins at once.</p>
                )}
                {!blocked && quote.effect === "renewal" && <p>Nothing is charged now. Until then everything stays as it is.</p>}
                {!blocked && online && (
                  <p>
                    {customer
                      ? `${customer.name} gets a page to pay online. It begins once that is paid.`
                      : `Next you get a page to pay online. ${change ? "The change" : "Your subscription"} begins once the payment has arrived.`}
                  </p>
                )}
              </FormDialog>
            )}
          </>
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
      <p>
        You have not set a price that applies to this customer. You can order anyway. If you set one under “My prices”, it is shown with
        the subscription.
      </p>
    );
  }
  return (
    <ul className="space-y-1">
      {apply.map((row) => (
        <li key={row.id} className="flex flex-wrap justify-between gap-x-4">
          <span>{row.plan_display_name}</span>
          <span className="tabular-nums">{money(row.base_minor)} {per(row.interval)}</span>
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
  if (!may(me, "billing:manage")) {
    return (
      <>
        <PageHeader title="New subscription" />
        <Hint>
          <p>Your account may not order. Please ask an administrator of your company.</p>
        </Hint>
      </>
    );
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
              <>
                {data.reseller && data.reseller === me.tenant.id && (
                  <Card title={`What ${data.name} pays you, without tax`}>
                    <SalePrices customer={data.id} />
                  </Card>
                )}
                <Card title={me.tenant.kind === "platform" ? "Plan" : "Plan and what it costs you"}>
                  <Spendable payer={payer} />
                  <OrderForm key={data.id} payer={payer} customer={{ id: data.id, name: data.name, via: data.reseller === me.tenant.id ? null : data.reseller_name }} done={done} />
                </Card>
              </>
            )
          }
        </Loaded>
      )}
    </>
  );
}

"use client";

import { Plus, Repeat } from "lucide-react";
import Link from "next/link";
import { useState } from "react";
import { FormDialog } from "../../components/dialog";
import { useNotice } from "../../components/notice";
import { useMe } from "../../components/shell";
import { DataTable, FilterBar, SelectFilter, type Column } from "../../components/table";
import { Card, Facts, Loaded, PageHeader, Screen, StatusBadge } from "../../components/ui";
import { api } from "../../lib/api";
import type { Subscription } from "../../lib/api-types";
import { date, dateTime, money, number } from "../../lib/format";
import { LinkTo, useLinks } from "../../lib/links";
import { usePageTitle } from "../../lib/page-title";
import { may } from "../../lib/roles";
import { useApi, useList } from "../../lib/use-api";
import { useFilters } from "../../lib/use-filters";
import { OrderForm } from "./order";
import { useArrival, useFocusHeading } from "./focus";
import { PaidFrom, usePayer, type Payer } from "./payer";
import { Hint, includes, includesMore, known, lastDay, mailboxesOf, options, PAID, per, period, plural, STATUS, total } from "./parts";

/** What happens next, in a few words. */
export function outlook(row: Subscription) {
  if (row.status === "ended") return row.ended_at ? `Ended on ${date(row.ended_at)}` : null;
  if (!row.period_end) return null;
  if (row.cancel_at_period_end) return `Ends on ${date(row.period_end)}`;
  return row.status === "active" ? `Renews on ${date(row.period_end)}` : `Paid until ${date(lastDay(row.period_end))}`;
}

export function Subscriptions({ customer, reseller, section, closed }: {
  customer?: string;
  reseller?: string;
  section?: boolean;
  /** The customer has left, so nothing can be ordered. */
  closed?: boolean;
}) {
  const me = useMe();
  const links = useLinks();
  const filters = useFilters();
  const name = section ? "subscription_status" : "status";
  const status = filters.choice(name, known(STATUS));
  const list = useList(
    "/api/v1/subscriptions",
    { customer, reseller, status },
    { refresh: (rows) => (rows.some((row) => row.status === "pending") ? 15_000 : null) },
  );
  const running = customer && list.rows.some((row) => row.status !== "ended" && row.status !== "blocked");
  const columns: (Column<Subscription> | false)[] = [
    ...(customer
      ? []
      : [{ header: "Customer", cell: (row: Subscription) => <LinkTo to="customer" id={row.customer}>{row.customer_name}</LinkTo> }]),
    {
      header: "Plan",
      cell: (row) => (
        <>
          <LinkTo to="subscription" id={row.id}>{row.plan.name}</LinkTo>
          <span className="block text-sm font-normal text-muted-foreground">{plural(mailboxesOf(row), "mailbox", "mailboxes")}</span>
        </>
      ),
    },
    { header: "Next", cell: outlook },
    // Prices between a customer and its reseller are not for support staff.
    !(me.opened && list.rows.every((row) => !row.price)) && {
      header: me.opened ? "Price" : me.tenant.kind === "platform" ? "You get" : "You pay",
      right: true,
      cell: (row) =>
        row.price && (
          <>
            {money(total(row.price, row.extra_mailboxes))}
            <span className="block text-sm text-muted-foreground">{per(row.interval)}</span>
          </>
        ),
    },
    { header: "Status", cell: (row) => <StatusBadge value={row.status} map={STATUS} /> },
  ];
  return (
    <Screen
      section={section}
      title="Subscriptions"
      hint={`What ${me.opened ? "the customer has" : "your customers have"}, and when it is renewed. Prices are without tax.`}
      actions={
        links.order && !closed && may(me, "billing:manage") && !running && !list.loading && (
          <Link href={links.order(customer)} className={`btn btn-sm ${section ? "" : "btn-primary"}`}>
            <Plus className="size-4" aria-hidden />
            New subscription
          </Link>
        )
      }
    >
      {!customer && (
        <FilterBar>
          <SelectFilter filters={filters} name={name} label="Status" options={options(STATUS)} />
        </FilterBar>
      )}
      <DataTable
        list={list}
        label="Subscriptions"
        columns={columns}
        empty={
          status
            ? "No subscription has this status."
            : customer
              ? "No subscription yet. Without one, there can be no mailboxes and no forwarding addresses."
              : "A subscription gives a customer its mailboxes. Order the first one for a customer."
        }
      />
    </Screen>
  );
}

/** Why something is unpaid and what to do, for those who sell to the customer. */
function Explanation({ subscription, payer }: { subscription: Subscription; payer: Payer }) {
  const { status, period_end, customer_name } = subscription;
  if (status === "grace") {
    return (
      <Hint tone="warning">
        <p>
          The period has ended and the next one is not paid. Everything still works for 7 days after {period_end && date(period_end)}. Then the
          mail of {customer_name} is blocked.
        </p>
        <p><PaidFrom payer={payer} /></p>
      </Hint>
    );
  }
  if (status === "blocked") {
    return (
      <Hint tone="error">
        <p>
          The mail of {customer_name} is blocked because nothing was paid. Nobody there can open or send mail. New mail still arrives
          and is kept; nothing is deleted.
        </p>
        <p><PaidFrom payer={payer} /> You can also order again.</p>
      </Hint>
    );
  }
  if (status === "pending") {
    return (
      <Hint>
        <p>{customer_name} has ordered this and has not paid yet. It starts once the payment has arrived.</p>
      </Hint>
    );
  }
  return null;
}

/** What people can do with a subscription: change, cancel, take that back. */
export function SubscriptionActions({ subscription, changed, change }: {
  subscription: Subscription;
  changed: (next: Subscription) => void;
  change: () => void;
}) {
  const [cancel, setCancel] = useState(false);
  const [resume, setResume] = useState(false);
  const focusHeading = useFocusHeading();
  const notify = useNotice();
  const { id, status, cancel_at_period_end: ending, period_end } = subscription;
  if (status === "ended") return null;
  const now = status !== "active";
  return (
    <>
      {status === "active" && (
        <button type="button" className="btn btn-primary btn-sm" onClick={change}>
          <Repeat className="size-4" aria-hidden />
          Change
        </button>
      )}
      {ending ? (
        <button type="button" className="btn btn-sm" onClick={() => setResume(true)}>
          Take the cancellation back
        </button>
      ) : (
        <button type="button" className="btn btn-sm" onClick={() => setCancel(true)}>
          {status === "pending" ? "Withdraw the order" : "Cancel subscription"}
        </button>
      )}
      {resume && (
        <FormDialog
          title="Go on with the subscription"
          submit="Go on"
          close={() => setResume(false)}
          action={async () => {
            changed(await api("post", "/api/v1/subscriptions/{id}/resume", { path: { id } }));
            notify("The subscription goes on.");
          }}
        >
          <p>It is renewed on {period_end && date(period_end)} as before.</p>
        </FormDialog>
      )}
      {cancel && (
        <FormDialog
          title={status === "pending" ? "Withdraw the order" : `Cancel the subscription of ${subscription.customer_name}`}
          submit={status === "pending" ? "Withdraw order" : now ? "End now" : "Cancel subscription"}
          danger
          close={() => setCancel(false)}
          action={async () => {
            changed(await api("post", "/api/v1/subscriptions/{id}/cancel", { path: { id } }));
            focusHeading();
            notify(now ? "The subscription has ended." : "The subscription will end with its period.");
          }}
        >
          {status === "pending" ? (
            <p>It was never paid, so it ends at once. The page to pay is closed.</p>
          ) : now ? (
            <p>
              The paid period is over, so it ends <strong>at once</strong> and the mail is blocked. The days used since then stay owed
              and are charged with the next order. All mail is kept.
            </p>
          ) : (
            <p>
              It ends on {period_end && date(period_end)}, and nothing is paid back. From then on the mail is blocked: nobody can open or
              send it. All mail is kept. Until that day you can take this back.
            </p>
          )}
        </FormDialog>
      )}
    </>
  );
}

/** Plan, period and prices of one subscription. */
export function SubscriptionFacts({ subscription: row, more = [] }: {
  subscription: Subscription;
  more?: Parameters<typeof Facts>[0]["items"];
}) {
  return (
    <div className="space-y-4">
      <Facts
        items={[
          ["Status", <StatusBadge key="status" value={row.status} map={STATUS} />],
          ["Plan", row.plan.name],
          ["Mailboxes", row.extra_mailboxes > 0 ? `${number(mailboxesOf(row))} (${number(row.plan.mailboxes)} in the plan, ${number(row.extra_mailboxes)} extra)` : number(row.plan.mailboxes)],
          ["Includes", `${includes(row.plan)}, ${includesMore(row.plan)}`],
          ["Paid", PAID[row.interval]],
          !!row.period_start && !!row.period_end && ["Paid period", period(row.period_start, row.period_end)],
          row.status !== "pending" && ["Next", outlook(row)],
          ...more,
        ]}
      />
      {row.next && row.status !== "ended" && !row.cancel_at_period_end && (
        <Hint>
          <p>
            With the next period it changes to {row.next.plan_name}
            {row.next.extra_mailboxes > 0 && ` with ${plural(row.next.extra_mailboxes, "extra mailbox", "extra mailboxes")}`}, paid{" "}
            {PAID[row.next.interval].toLowerCase()}, if the use fits by then. To keep the present plan, choose it again under “Change”.
          </p>
        </Hint>
      )}
    </div>
  );
}

const withExtra = (row: Subscription, sold: { base_minor: number; extra_mailbox_minor?: number | null }) =>
  `${money(total(sold, row.extra_mailboxes))} ${per(row.interval)}, without tax`;

export function SubscriptionDetails({ id }: { id: string }) {
  const me = useMe();
  const links = useLinks();
  const platform = me.tenant.kind === "platform";
  const found = useApi("/api/v1/subscriptions/{id}", { path: { id } }, (row) => (row.status === "pending" || row.payment ? 10_000 : null));
  const [changing, setChanging] = useState(false);
  const notify = useNotice();
  const manage = may(me, "billing:manage");
  const row = found.data;
  const customer = useApi("/api/v1/customers/{id}", row && may(me, "customers:read") ? { path: { id: row.customer } } : null);
  const payer = usePayer(customer.data);
  const focusHeading = useFocusHeading();
  useArrival();
  const title = row ? `Subscription of ${row.customer_name}` : "Subscription";
  usePageTitle(title);
  return (
    <>
      <PageHeader title={title} back={links.subscriptions ? { href: links.subscriptions, label: "Subscriptions" } : undefined}>
        {row && manage && !changing && (
          <SubscriptionActions subscription={row} changed={found.set} change={() => setChanging(true)} />
        )}
        {row && manage && links.order && (row.status === "blocked" || row.status === "ended") && (
          <Link href={links.order(row.customer)} className="btn btn-primary btn-sm">Order again</Link>
        )}
      </PageHeader>
      <Loaded from={found}>
        {(subscription) => (
          <>
            {!payer.loading && <Explanation subscription={subscription} payer={payer} />}
            {changing && (
              <Card title="Change the subscription">
                <OrderForm
                  customer={{ id: subscription.customer, name: subscription.customer_name }}
                  change={subscription}
                  payer={payer}
                  cancel={() => setChanging(false)}
                  done={(next) => {
                    found.set(next);
                    setChanging(false);
                    focusHeading();
                    notify(next.payment ? "Ordered. The change begins once it is paid." : next.next ? "The change begins with the next period." : "The subscription was changed.");
                  }}
                />
              </Card>
            )}
            <Card title="Plan">
              <SubscriptionFacts
                subscription={subscription}
                more={[
                  ["Customer", <LinkTo key="customer" to="customer" id={subscription.customer}>{subscription.customer_name}</LinkTo>],
                  ["Ordered", dateTime(subscription.created_at)],
                  subscription.price && [me.opened ? "The customer pays" : platform ? "The platform gets" : "You pay", withExtra(subscription, subscription.price)],
                  subscription.sale_price && [platform ? "The customer’s price at its reseller" : "Your customer pays you", withExtra(subscription, subscription.sale_price)],
                  subscription.payment && ["To be paid online", `${money(subscription.payment.amount_minor)} until ${dateTime(subscription.payment.expires_at)}`],
                ]}
              />
            </Card>
          </>
        )}
      </Loaded>
    </>
  );
}

"use client";

import { useState } from "react";
import { useNotice } from "../../components/notice";
import { useMe } from "../../components/shell";
import { Badge, Card, Loaded, LoadError, Loading, PageHeader, Screen } from "../../components/ui";
import type { PaymentPurpose, Subscription } from "../../lib/api-types";
import { ago, bytes, date, number } from "../../lib/format";
import { may } from "../../lib/roles";
import { useApi, useList } from "../../lib/use-api";
import { Button } from "../../ui/button";
import { Progress } from "../../ui/progress";
import { beyond } from "../mail/choosing";
import type { Usage as Used } from "../../lib/api-types";
import { BillingProfile } from "./billing-profile";
import { useFocusHeading } from "./focus";
import { MyPlan } from "./my-plan";
import { OrderForm } from "./order";
import { Hint } from "./parts";
import { awaiting, missedText, PayBox, Preparing, useOwnRequests } from "./pay";
import { Payments } from "./payments";
import { SubscriptionActions, SubscriptionFacts } from "./subscriptions";

export function Bar({ label, used, limit, show = number, note, more }: {
  label: string;
  used: number;
  limit: number;
  show?: (value: number) => string;
  note?: string;
  /** More than the limit is possible, so nothing is full. */
  more?: boolean;
}) {
  const full = used >= limit && !more;
  return (
    <div className="space-y-1.5 text-sm">
      <p className="flex flex-wrap justify-between gap-x-4">
        <span className="font-medium">{label}</span>
        <span className="tabular-nums">
          {show(used)} of {show(limit)}
          {full && limit > 0 && <Badge tone="warning" className="ml-2">Full</Badge>}
        </span>
      </p>
      <Progress tone={full ? "warning" : "default"} value={Math.min(used, limit)} max={Math.max(limit, 1)} aria-label={label} />
      {note && <p className="text-muted-foreground">{note}</p>}
    </div>
  );
}

const Bars = ({ usage }: { usage: Used }) => (
  <div className="grid gap-x-10 gap-y-6 md:grid-cols-2">
    <Bar label="Mailboxes" used={usage.mailboxes} limit={usage.mailboxes_included} note={`Deleted mailboxes count for as long as they can be restored.${beyond(usage) > 0 ? ` With ${number(beyond(usage))} of your shared mailboxes.` : ""}`} />
    {usage.shared_mailboxes_included !== undefined && (
      <Bar label="Shared mailboxes" used={usage.shared_mailboxes ?? 0} limit={usage.shared_mailboxes_included} more note={`Included in your plan. Each further one counts as a mailbox.`} />
    )}
    {typeof usage.storage_included_bytes === "number" && (
      <Bar
        label="Storage of your company"
        used={usage.storage_allotted_bytes}
        limit={usage.storage_included_bytes}
        show={bytes}
        note="What counts is the size that each mailbox may have, not what is in it."
      />
    )}
    <Bar
      label="Storage"
      used={usage.storage_used_bytes}
      limit={usage.storage_allotted_bytes}
      show={bytes}
      note={`Of what your mailboxes may use together.${usage.storage_checked_at ? ` Measured ${ago(usage.storage_checked_at)}.` : ""}`}
    />
    <Bar label="Aliases" used={usage.aliases} limit={usage.aliases_included} note={`Up to ${number(usage.aliases_per_mailbox)} for each mailbox.`} />
    <Bar label="Forwarding addresses and lists" used={usage.forwarders} limit={usage.forwarders_included} note={`Up to ${number(usage.forwarders_per_domain)} for each domain.`} />
  </div>
);

/** What the customer who is signed in uses of its plan. */
export function Usage({ section }: { section?: boolean }) {
  const found = useApi("/api/v1/summary");
  return (
    <Screen section={section} title="Usage" hint="What you use of your plan.">
      <Card>
        <Loaded from={found}>
          {(summary) => (summary.usage ? <Bars usage={summary.usage} /> : <p>There is nothing to show yet.</p>)}
        </Loaded>
      </Card>
    </Screen>
  );
}

const BEGINS: Record<PaymentPurpose, string> = {
  start: "Your subscription begins",
  renewal: "The next period is paid",
  change: "The change begins",
  top_up: "The money is in your wallet",
};

/** An unpaid period gets a page to pay by itself, so it is worth looking for it. */
const expecting = (current: Subscription | undefined) => awaiting(current?.payment) ?? (current?.status === "grace" ? 10_000 : null);

/** Plan, period and payment, for those who buy from the platform and pay online. */
function DirectSubscription({ current, reload }: {
  current: Subscription | undefined;
  reload: () => void;
}) {
  const me = useMe();
  const tenant = me.tenant.id ?? "";
  const manage = may(me, "billing:manage");
  const profile = useApi("/api/v1/billing-profiles/{id}", { path: { id: tenant } });
  const requests = useOwnRequests({ wanted: true, every: expecting(current), arrived: reload });
  const { missed } = requests;
  const purpose = requests.open.find((request) => request.id === current?.payment?.id)?.purpose;
  const [choosing, setChoosing] = useState(false);
  const focusHeading = useFocusHeading();
  const notify = useNotice();
  const status = current?.status;
  const fresh = !current || status === "blocked";
  const form = (
    <OrderForm
      title={current ? "Choose a plan" : "Order a subscription"}
      change={status === "active" ? current : undefined}
      cancel={current && (() => setChoosing(false))}
      done={(next) => {
        setChoosing(false);
        focusHeading();
        reload();
        void requests.reload();
        notify(
          next.payment ? "Ordered. Pay now to begin." : next.next ? "The change begins with the next period." : "Done. Your subscription is up to date.",
        );
      }}
    />
  );
  return (
    <>
      {current?.payment && (
        <PayBox
          payment={current.payment}
          key={current.payment.id}
          what={BEGINS[purpose ?? (status === "active" || status === "grace" ? "renewal" : "start")]}
        />
      )}
      {missed && !current?.payment && (status === "pending" || (status === "blocked" && missed.status === "failed") || (status === "active" && missed.purpose === "change")) && (
        <Hint tone="warning">
          <p>
            {missedText(missed)}{" "}
            {status === "active" ? "Your plan stays as it is. Choose the change again to go on with it." : "Order again to get a new page to pay."}
            {missed.status === "failed" && " If this happens again, please contact support."}
          </p>
        </Hint>
      )}
      {status === "grace" && current?.period_end && (
        <Hint tone="warning">
          <p>
            The next period is not paid. Everything still works for 7 days after {date(current.period_end)}. Then your mail is blocked
            until it is paid.
          </p>
          {!current.payment && <Preparing />}
        </Hint>
      )}
      {status === "blocked" && (
        <Hint tone="error">
          <p>
            Your mail is blocked because the subscription was not paid. New mail still arrives and is kept; nothing is deleted.
            {current?.payment ? "" : " Order again to go on."}
          </p>
        </Hint>
      )}
      {current && (
        <Card
          title="Your plan"
          action={
            manage && !choosing && (
              <span className="flex flex-wrap gap-2">
                {(status === "pending" || status === "blocked") && (
                  <Button variant="outline" onClick={() => setChoosing(true)}>
                    {current.payment ? "Choose another plan" : "Order again"}
                  </Button>
                )}
                <SubscriptionActions subscription={current} changed={reload} change={() => setChoosing(true)} />
              </span>
            )
          }
        >
          <SubscriptionFacts subscription={current} />
        </Card>
      )}
      {!manage && !current && (
        <Hint>
          <p>There is no subscription yet. An administrator of your organization can order one.</p>
        </Hint>
      )}
      {manage &&
        (choosing || fresh) &&
        (profile.loading ? (
          <Loading />
        ) : profile.error ? (
          <LoadError error={profile.error} retry={profile.reload} />
        ) : !profile.data ? (
          <>
            <Hint>
              <p>First enter the address for your invoices. Its state decides about the tax.</p>
            </Hint>
            <BillingProfile id={tenant} saved={() => void profile.reload()} />
          </>
        ) : (
          (choosing || !current) && form
        ))}
    </>
  );
}

/** What the customer who is signed in has: a subscription of ours, or the plan that another portal sells. */
export const MySubscription = () => (useMe().billing_elsewhere ? <MyPlan /> : <OwnSubscription />);

function OwnSubscription() {
  const me = useMe();
  const list = useList(
    "/api/v1/subscriptions",
    { limit: 20 },
    { refresh: (rows) => expecting(rows.find((row) => row.status !== "ended")) },
  );
  const current = list.rows.find((row) => row.status !== "ended");
  const before = list.rows.filter((row) => row.status === "ended");
  return (
    <>
      <PageHeader title="Subscription" hint={me.direct ? "Your plan, its period and how to pay." : "Your plan. Your provider manages it for you."} />
      {list.loading ? (
        <Loading />
      ) : list.error && list.rows.length === 0 ? (
        <LoadError error={list.error} retry={list.reload} />
      ) : me.direct ? (
        <DirectSubscription current={current} reload={() => void list.reload()} />
      ) : (
        <>
          <Hint tone={current?.status === "blocked" ? "error" : "info"}>
            <p>
              {!current
                ? "There is no subscription at the moment. "
                : current.status === "blocked"
                  ? "Your mail is blocked because the subscription was not renewed. New mail still arrives and is kept. "
                  : ""}
              To change something, please contact your provider.
            </p>
          </Hint>
          {current && (
            <Card title="Your plan">
              <SubscriptionFacts subscription={current} />
            </Card>
          )}
        </>
      )}
      {may(me, "mailboxes:read") && current && <Usage section />}
      {me.direct && list.rows.length > 0 && <Payments key={current?.period_end} customer={me.tenant.id ?? undefined} section />}
      {before.length > 0 && (
        <Card title="Earlier subscriptions">
          <ul className="space-y-2 text-sm">
            {before.map((row) => (
              <li key={row.id}>
                {row.plan.name}
                {row.ended_at && `, ended on ${date(row.ended_at)}`}
              </li>
            ))}
          </ul>
        </Card>
      )}
    </>
  );
}

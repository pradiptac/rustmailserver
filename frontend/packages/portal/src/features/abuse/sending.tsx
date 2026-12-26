"use client";

import Link from "next/link";
import { Chart } from "../../components/chart";
import { useMe } from "../../components/shell";
import { Card, Facts, Loaded } from "../../components/ui";
import type { Mailbox } from "../../lib/api-types";
import { dateTime, number } from "../../lib/format";
import { LinkTo, useLinks } from "../../lib/links";
import { may } from "../../lib/roles";
import { useApi, useList } from "../../lib/use-api";
import { Alert } from "../../ui/alert";
import { everyDay } from "./words";

/** On the page of a mailbox that was stopped from sending: what happened, and who does what now. */
export function SendingBlocked({ box }: { box: Mailbox }) {
  const me = useMe();
  const links = useLinks();
  const cases = useList("/api/v1/abuse-cases", may(me, "abuse:read") ? { mailbox: box.id, state: "blocked", limit: 1 } : null);
  const block = box.sending_block;
  if (!block) return null;
  const own = me.tenant.kind === "customer";
  const [found] = cases.rows;
  const step = (done: boolean, text: React.ReactNode) => (
    <li>{done ? <><strong>Done:</strong> {text}</> : text}</li>
  );
  const shared = box.kind === "shared";
  const provider = links.support ? <Link href={links.support} className="link">your provider</Link> : "your provider";
  return (
    <Alert tone="error" role="group" aria-label="Sending is blocked">
      <p className="font-medium">This mailbox cannot send mail. It was blocked on {dateTime(block.since)}.</p>
      <p>
        It looks as if somebody else uses {shared ? "it with the sign-in of one of its members" : "it"}. Mail still arrives and can be read.
        {!shared && " Its app passwords no longer work."} Mail that waited to be sent was cancelled.
      </p>
      <ol className="list-decimal space-y-1 pt-1 pl-5">
        {shared ? (
          <li>Each of its members gets a new password that is used nowhere else.</li>
        ) : step(block.password_changed, own ? "Set a new password that is used nowhere else, with “Set new password” above." : "The mailbox gets a new password, from the customer or from you.")}
        <li>Check the computers and phones on which it was used, for example for viruses.</li>
        {own ? (
          <li>Then ask {provider} to allow this mailbox to send again.</li>
        ) : found ? (
          <li>Then allow it to send again: <LinkTo to="abuseCase" id={found.id}>open the case</LinkTo>.</li>
        ) : (
          <li>{me.opened ? "Then the reseller or the platform allows it to send again." : "Then somebody who may handle abuse allows it to send again."}</li>
        )}
      </ol>
    </Alert>
  );
}

/** Wherever mail of a customer is shown of which nothing may leave. */
export function CustomerSendingBlocked({ since }: { since?: string | null }) {
  const me = useMe();
  const links = useLinks();
  if (!since) return null;
  const own = me.tenant.kind === "customer";
  const provider = links.support ? <Link href={links.support} className="link">your provider</Link> : "your provider";
  return (
    <Alert tone="error" role="group" aria-label="Sending is blocked for all mailboxes">
      <p className="font-medium">
        {own ? "None of your mailboxes" : "No mailbox of this customer"} can send mail since {dateTime(since)}, and forwarding addresses pass nothing on.
      </p>
      <p>Several mailboxes looked as if somebody else used them. Mail still arrives in all mailboxes, and everybody can sign in and read.</p>
      <p>
        {own ? (
          <>Set new passwords for the mailboxes that were blocked, and find out how somebody got the old ones. Then contact {provider}.</>
        ) : me.tenant.kind === "platform" && !me.opened ? (
          <>Find out with the customer how somebody got the passwords. Then allow sending again on the page of the customer or in the case.</>
        ) : (
          <>Help the customer to set new passwords and to find the reason. Then contact the platform: only the platform can allow sending again.</>
        )}
      </p>
    </Alert>
  );
}

/** How much a mailbox sent, for everybody who may see the mailbox. */
export function Sent({ box }: { box: Mailbox }) {
  const sending = useApi("/api/v1/mailboxes/{id}/sending", { path: { id: box.id } });
  return (
    <Card title="Sent mail">
      <Loaded from={sending}>
        {({ hours, days }) => {
          const sum = (pick: (row: (typeof hours)[number]) => number) => hours.reduce((total, row) => total + pick(row), 0);
          const [recipients, elsewhere, refused] = [sum((row) => row.recipients), sum((row) => row.recipients_elsewhere), sum((row) => row.refused + row.unknown)];
          const month = everyDay(days, 30);
          const created = box.created_at.slice(0, 10);
          return (
            <div className="space-y-5 text-sm">
              <Facts items={[
                ["Messages in the last 24 hours", number(sum((row) => row.messages))],
                ["Recipients in the last 24 hours", recipients > 0 ? `${number(recipients)}, of them ${number(elsewhere)} outside our mail servers` : "0"],
                refused > 0 && ["Refused recipients", number(refused)],
                hours.some((row) => row.limit_reached) && ["Limit", "It reached the most that a mailbox may send in an hour or a day."],
              ]} />
              <Chart
                title="Messages in the last 30 days"
                unit="for each day"
                kind="bars"
                times={month.map(([day]) => day)}
                // Before it was there, it could send nothing.
                lines={[{ values: month.map(([day, row]) => (day < created ? null : (row?.messages ?? 0))) }]}
              />
            </div>
          );
        }}
      </Loaded>
    </Card>
  );
}

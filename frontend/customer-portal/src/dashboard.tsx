"use client";

import { ErrorAlert } from "@resellermail/portal/components/form";
import { useHome, useMe } from "@resellermail/portal/components/shell";
import { Card, Loaded, PageHeader, Stat } from "@resellermail/portal/components/ui";
import { lastDay } from "@resellermail/portal/features/billing/parts";
import { DomainBadge } from "@resellermail/portal/features/mail/states";
import type { Domain, OwnSubscription } from "@resellermail/portal/lib/api-types";
import type { Data } from "@resellermail/portal/lib/api";
import { bytes, date, number } from "@resellermail/portal/lib/format";
import { may } from "@resellermail/portal/lib/roles";
import { errorText } from "@resellermail/portal/lib/session";
import { useApi, useList } from "@resellermail/portal/lib/use-api";
import { Check, ExternalLink, Globe, HardDrive, Inbox, Repeat } from "lucide-react";
import Link from "next/link";
import type { ReactNode } from "react";

type Figures = Data<"/api/v1/summary">;

export function Dashboard() {
  const me = useMe();
  const { webmail_url } = useHome();
  // Read again when people come back, for example from paying in another tab.
  const summary = useApi("/api/v1/summary", {}, () => null);
  const sees = may(me, "domains:read");
  const domains = useList("/api/v1/domains", sees ? { limit: 200 } : null);
  return (
    <>
      <PageHeader title="Dashboard" hint={me.tenant_name}>
        <a href={webmail_url} target="_blank" rel="noopener" className="btn btn-sm">
          <ExternalLink className="size-4" aria-hidden />
          Open webmail
          <span className="sr-only">(opens in a new tab)</span>
        </a>
      </PageHeader>
      {domains.error ? <ErrorAlert>{errorText(domains.error)}</ErrorAlert> : null}
      <Loaded from={summary}>
        {(data) => (
          <>
            <SubscriptionNote subscription={data.subscription} />
            {/* Only for those who can do all of it. */}
            {may(me, "billing:read", "domains:manage", "mailboxes:manage") && !domains.loading && !domains.error && (
              <FirstSteps figures={data} domains={domains.rows} />
            )}
            <Stats figures={data} domains={sees && !domains.loading ? domains.rows : null} />
            <Attention domains={domains.rows} />
            {!data.usage && !data.domains && !data.subscription && (
              <Card title="Nothing to manage yet">
                <p>
                  Your account may not look at mailboxes or the subscription. An administrator of {me.tenant_name ?? "your company"} can
                  allow it, under “Staff”. To read your own mail, open the webmail.
                </p>
              </Card>
            )}
          </>
        )}
      </Loaded>
    </>
  );
}

function SubscriptionNote({ subscription }: { subscription: OwnSubscription | null | undefined }) {
  const { direct } = useMe();
  const settle = direct ? <Link href="/subscription" className="link">Pay now</Link> : <Link href="/support" className="link">Ask your provider</Link>;
  if (subscription?.status === "blocked") {
    return (
      <div className="alert alert-soft alert-error block">
        The subscription is not paid, so nobody can use mail at the moment. New mail still arrives and is kept. {settle}
      </div>
    );
  }
  if (subscription?.status === "grace") {
    return (
      <div className="alert alert-soft alert-warning block">
        The subscription is not paid. Mail still works, but not for long. {settle}
      </div>
    );
  }
  return null;
}

function Stats({ figures, domains }: { figures: Figures; domains: Domain[] | null }) {
  const { usage, subscription } = figures;
  const renews = subscription?.period_end;
  if (!usage && !domains && !subscription) return null;
  return (
    <div className="grid gap-4 sm:grid-cols-2 xl:grid-cols-4">
      {usage && (
        <Stat
          label="Mailboxes"
          icon={Inbox}
          href="/mailboxes"
          value={number(usage.mailboxes)}
          detail={usage.mailboxes_included > 0 ? `of ${number(usage.mailboxes_included)} in the subscription` : "No subscription yet"}
        />
      )}
      {usage && (
        <Stat label="Storage" icon={HardDrive} href="/usage" value={bytes(usage.storage_used_bytes)} detail={`of ${bytes(usage.storage_allotted_bytes)} in all mailboxes`} />
      )}
      {domains && (
        <Stat label="Domains" icon={Globe} href="/domains" value={number(domains.length)} detail={domains.length > 0 && `${number(domains.filter(works).length)} working`} />
      )}
      {subscription && (
        <Stat
          label="Subscription"
          icon={Repeat}
          href="/subscription"
          value={subscription.plan_name}
          detail={
            !renews
              ? "Waiting for the first payment"
              : subscription.status === "grace" || subscription.status === "blocked"
                ? `Paid until ${date(lastDay(renews))}`
                : `${subscription.cancel_at_period_end ? "Ends" : "Renews"} on ${date(renews)}`
          }
        />
      )}
    </div>
  );
}

const works = (domain: Domain) => domain.status === "active" && Boolean(domain.sending_since) && domain.dns_ok !== false;

function Attention({ domains }: { domains: Domain[] }) {
  const open = domains.filter((domain) => !works(domain) && domain.status !== "deleting");
  if (open.length === 0) return null;
  return (
    <Card title="Domains that need attention">
      <ul className="divide-y divide-base-300">
        {open.map((domain) => (
          <li key={domain.id} className="flex flex-wrap items-center justify-between gap-2 py-3 first:pt-0 last:pb-0">
            <Link href={`/domains/${domain.id}`} className="link link-hover min-w-0 font-medium break-all">{domain.name}</Link>
            <DomainBadge domain={domain} />
          </li>
        ))}
      </ul>
    </Card>
  );
}

type Step = { title: string; done: boolean; text: string; link: ReactNode };

/** The way of a new customer to the first email. Gone once everything works. */
function FirstSteps({ figures, domains }: { figures: Figures; domains: Domain[] }) {
  const { direct } = useMe();
  const { webmail_url } = useHome();
  const { subscription, usage } = figures;
  const first = domains.find((domain) => domain.status !== "deleting");
  const next = (href: string, label: string) => <Link href={href} className="btn btn-primary btn-sm">{label}</Link>;
  const steps: Step[] = [
    {
      title: "Get a subscription",
      done: Boolean(subscription && subscription.status !== "pending"),
      text: direct ? "It decides how many mailboxes and how much storage you have." : "Your provider sets it up for you.",
      link: direct ? next("/subscription", subscription ? "Pay" : "Choose a plan") : next("/support", "Contact your provider"),
    },
    {
      title: "Add your domain",
      done: domains.some((domain) => domain.verified_at),
      text: "The part after the @. A record in its settings proves that it is yours.",
      link: first ? next(`/domains/${first.id}`, "Prove ownership") : next("/domains", "Add domain"),
    },
    {
      title: "Set the DNS records",
      done: domains.some((domain) => domain.sending_since),
      text: "They bring mail for your domain to us, and let your mailboxes send.",
      link: first && next(`/domains/${first.id}`, "Show the records"),
    },
    {
      title: "Create the first mailbox",
      done: Boolean(usage && usage.mailboxes > 0),
      text: "With an address and a password for each person.",
      link: next("/mailboxes", "Create mailbox"),
    },
    {
      title: "Open webmail",
      done: false,
      text: "Every person signs in there with the new address and its password.",
      link: <a href={webmail_url} target="_blank" rel="noopener" className="btn btn-primary btn-sm">Open webmail</a>,
    },
  ];
  const current = steps.findIndex((step) => !step.done);
  if (current === steps.length - 1) return null;
  return (
    <Card title="First steps">
      <ol className="space-y-5">
        {steps.map((step, index) => (
          <li key={step.title} className="flex gap-4" aria-current={index === current ? "step" : undefined}>
            <span
              className={`flex size-8 shrink-0 items-center justify-center rounded-full font-medium ${
                step.done ? "bg-success text-success-content" : index === current ? "bg-primary text-primary-content" : "bg-base-300"
              }`}
            >
              {step.done ? <Check className="size-4" aria-label="Done" /> : index + 1}
            </span>
            <div className="min-w-0 space-y-2 self-center">
              <p className="font-medium">{step.title}</p>
              {!step.done && <p className="text-base-content/75">{step.text}</p>}
              {index === current && step.link}
            </div>
          </li>
        ))}
      </ol>
    </Card>
  );
}

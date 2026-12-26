"use client";

import { FirstSteps, type Step } from "@resellermail/portal/components/first-steps";
import { ErrorAlert } from "@resellermail/portal/components/form";
import { useHome, useMe } from "@resellermail/portal/components/shell";
import { Card, Figures as Row, Loaded, PageHeader, Stat } from "@resellermail/portal/components/ui";
import { lastDay } from "@resellermail/portal/features/billing/parts";
import { DomainBadge } from "@resellermail/portal/features/mail/states";
import type { Domain, OwnSubscription } from "@resellermail/portal/lib/api-types";
import type { Data } from "@resellermail/portal/lib/api";
import { bytes, date, number } from "@resellermail/portal/lib/format";
import { may } from "@resellermail/portal/lib/roles";
import { errorText } from "@resellermail/portal/lib/session";
import { useApi, useList } from "@resellermail/portal/lib/use-api";
import { Alert } from "@resellermail/portal/ui/alert";
import { buttonLook } from "@resellermail/portal/ui/button";
import { Progress } from "@resellermail/portal/ui/progress";
import { ChevronRight, ExternalLink, Globe, HardDrive, Inbox, Repeat } from "lucide-react";
import Link from "next/link";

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
        <a href={webmail_url} target="_blank" rel="noopener" className={buttonLook({ variant: "outline" })}>
          <ExternalLink aria-hidden />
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
              <Begin figures={data} domains={domains.rows} />
            )}
            <Stats figures={data} domains={sees && !domains.loading ? domains.rows : null} />
            <Attention domains={domains.rows} />
            {!data.usage && !data.domains && !data.subscription && (
              <Card title="Nothing to manage yet">
                <p className="max-w-prose text-sm">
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
  const settle = direct ? <Link href="/subscription" className={buttonLook({ size: "sm" })}>Pay now</Link> : <Link href="/support" className={buttonLook({ size: "sm", variant: "outline" })}>Ask your provider</Link>;
  if (subscription?.status === "blocked") {
    return (
      <Alert tone="error" action={settle}>
        The subscription is not paid, so nobody can use mail at the moment. New mail still arrives and is kept.
      </Alert>
    );
  }
  if (subscription?.status === "grace") {
    return (
      <Alert tone="warning" action={settle}>
        The subscription is not paid. Mail still works, but not for long.
      </Alert>
    );
  }
  return null;
}

/** Only a picture of the words above it. */
const Share = ({ of, all }: { of: number; all: number }) => <Progress className="mt-3" value={Math.min(of, all)} max={all} aria-hidden />;

function Stats({ figures, domains }: { figures: Figures; domains: Domain[] | null }) {
  const { usage, subscription } = figures;
  const renews = subscription?.period_end;
  if (!usage && !domains && !subscription) return null;
  return (
    // Three figures leave a place empty on tablets: it looks like the card, not like a line.
    <div className="sm:max-xl:[&>div]:grid-cols-2 [&>div]:bg-card [&>div>*]:shadow-[0_0_0_1px_var(--line)]">
      <Row>
        {usage && (
          <Stat
            label="Mailboxes"
            icon={Inbox}
            href="/mailboxes"
            value={number(usage.mailboxes)}
            detail={usage.mailboxes_included > 0 ? <>of {number(usage.mailboxes_included)} in the subscription<Share of={usage.mailboxes} all={usage.mailboxes_included} /></> : "No subscription yet"}
          />
        )}
        {usage && (
          <Stat
            label="Storage"
            icon={HardDrive}
            href="/usage"
            value={bytes(usage.storage_used_bytes)}
            detail={<>of {bytes(usage.storage_allotted_bytes)} in all mailboxes{usage.storage_allotted_bytes > 0 && <Share of={usage.storage_used_bytes} all={usage.storage_allotted_bytes} />}</>}
          />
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
      </Row>
    </div>
  );
}

const works = (domain: Domain) => domain.status === "active" && Boolean(domain.sending_since) && domain.dns_ok !== false;

function Attention({ domains }: { domains: Domain[] }) {
  const open = domains.filter((domain) => !works(domain) && domain.status !== "deleting");
  if (open.length === 0) return null;
  return (
    <Card title="Domains that need attention" flush>
      <ul className="divide-y text-sm">
        {open.map((domain) => (
          <li key={domain.id} className="group relative flex items-center gap-4 px-5 py-3.5 transition-colors hover:bg-accent">
            <Globe className="size-4 shrink-0 text-muted-foreground max-sm:hidden" aria-hidden />
            {/* The whole row leads there, but only the name is read aloud as the link. */}
            <Link href={`/domains/${domain.id}`} className="min-w-0 flex-1 font-medium break-all after:absolute after:inset-0">{domain.name}</Link>
            <DomainBadge domain={domain} />
            <ChevronRight className="size-4 shrink-0 text-muted-foreground transition-transform group-hover:translate-x-0.5" aria-hidden />
          </li>
        ))}
      </ul>
    </Card>
  );
}

/** The way of a new customer to the first email. Gone once everything works. */
function Begin({ figures, domains }: { figures: Figures; domains: Domain[] }) {
  const { direct } = useMe();
  const { webmail_url } = useHome();
  const { subscription, usage } = figures;
  const first = domains.find((domain) => domain.status !== "deleting");
  const next = (href: string, label: string) => ({ href, label });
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
      link: { href: webmail_url, label: "Open webmail", external: true },
    },
  ];
  // The last one leaves no trace, so it is only there together with others.
  return steps.slice(0, -1).every((step) => step.done) ? null : <FirstSteps steps={steps} />;
}

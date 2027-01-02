"use client";

import { ManageBilling, planWord } from "@resellermail/portal/components/billing-elsewhere";
import { AttentionCard, useSummary, type Attention, type AttentionItem } from "@resellermail/portal/components/attention";
import { FirstSteps, type Step } from "@resellermail/portal/components/first-steps";
import { ErrorAlert } from "@resellermail/portal/components/form";
import { Ring } from "@resellermail/portal/components/ring";
import { useHome, useMe } from "@resellermail/portal/components/shell";
import { DataTable } from "@resellermail/portal/components/table";
import { Board, Card, Figures as Row, Limits, Loaded, PageHeader, ShortList, Stat } from "@resellermail/portal/components/ui";
import { lastDay } from "@resellermail/portal/features/billing/parts";
import { ImportTable } from "@resellermail/portal/features/imports/import-list";
import { Name } from "@resellermail/portal/features/imports/parts";
import { DomainBadge, MailboxBadge } from "@resellermail/portal/features/mail/states";
import type { Domain, OwnSubscription } from "@resellermail/portal/lib/api-types";
import type { Data } from "@resellermail/portal/lib/api";
import { bytes, date, number } from "@resellermail/portal/lib/format";
import { LinkTo } from "@resellermail/portal/lib/links";
import { may } from "@resellermail/portal/lib/roles";
import { errorText } from "@resellermail/portal/lib/session";
import { useList } from "@resellermail/portal/lib/use-api";
import { Alert } from "@resellermail/portal/ui/alert";
import { buttonLook } from "@resellermail/portal/ui/button";
import { CircleX, ExternalLink, Gauge, Globe, HardDrive, Inbox, LockKeyhole, Package, Repeat, TriangleAlert } from "lucide-react";
import Link from "next/link";

type Figures = Data<"/api/v1/summary">;
type Read = NonNullable<ReturnType<typeof useSummary>["data"]>;

/** For the bell and the dashboard: what stops mail, now or soon. */
export function useAttention(figures: Read | undefined): Attention {
  const me = useMe();
  const domains = useList("/api/v1/domains", may(me, "domains:read") ? { limit: 200 } : null);
  const boxes = useList("/api/v1/mailboxes", may(me, "mailboxes:read") ? { nearly_full: true, limit: 5 } : null);
  const waiting = useList("/api/v1/mailboxes", may(me, "mailboxes:read") ? { two_step: "locked", limit: 5 } : null);
  const elsewhere = me.billing_elsewhere;
  // A plan from another portal has no days of grace: whoever sells it says when it is over.
  const status = elsewhere && figures?.plan?.blocked ? "blocked" : elsewhere && figures?.subscription?.status === "grace" ? undefined : figures?.subscription?.status;
  const items: AttentionItem[] = [];
  const pay = me.direct || elsewhere ? "/subscription" : "/support";
  if (status === "blocked") items.push({ key: "blocked", tone: "error", icon: CircleX, href: pay, title: "Your mail is blocked", hint: `It goes on as soon as the ${planWord(me)} is paid.` });
  if (status === "grace") items.push({ key: "grace", tone: "warning", icon: TriangleAlert, href: pay, title: "Your subscription is unpaid", hint: "Mail is blocked if that stays so." });
  for (const domain of domains.rows) {
    if (works(domain) || domain.status === "deleting") continue;
    items.push({ key: domain.id, tone: "warning", icon: Globe, href: `/domains/${domain.id}`, title: domain.name, hint: <DomainBadge domain={domain} /> });
  }
  for (const box of waiting.rows) {
    items.push({ key: `wait-${box.id}`, tone: "error", icon: LockKeyhole, href: `/mailboxes/${box.id}`, title: box.address, hint: "Waits for two-step sign-in: its owner cannot open it" });
  }
  if (waiting.more) items.push({ key: "more-waiting", tone: "error", icon: LockKeyhole, href: "/mailboxes?only=two-step-locked", title: "More mailboxes wait for two-step sign-in", hint: "See all of them." });
  for (const box of boxes.rows) {
    const share = Math.floor(((box.used_bytes ?? 0) / box.quota_bytes) * 100);
    items.push({
      key: box.id,
      tone: share >= 100 ? "error" : "warning",
      icon: Gauge,
      href: `/${box.kind === "shared" ? "shared-mailboxes" : "mailboxes"}/${box.id}`,
      title: box.address,
      hint: share >= 100 ? "Full: nothing arrives any more" : `${share}% of ${bytes(box.quota_bytes)} used`,
    });
  }
  if (boxes.more) items.push({ key: "more", tone: "warning", icon: Gauge, href: "/reports/nearly-full", title: "More mailboxes are nearly full", hint: "See all of them." });
  return {
    items: items.sort((a, b) => Number(b.tone === "error") - Number(a.tone === "error")),
    loading: domains.loading || boxes.loading || waiting.loading,
  };
}

export function Dashboard() {
  const me = useMe();
  const { webmail_url } = useHome();
  const summary = useSummary();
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
        {(data) => {
          const reads = may(me, "mailboxes:read");
          const known = sees && !domains.loading ? domains.rows : null;
          return (
            <>
              {me.billing_elsewhere ? <PlanNote figures={data} /> : <SubscriptionNote subscription={data.subscription} />}
              <Stats figures={data} domains={known} />
              {/* Only for those who can do all of it. */}
              {may(me, "billing:read", "domains:manage", "mailboxes:manage") && !domains.loading && !domains.error && (
                <Begin figures={data} domains={domains.rows} />
              )}
              {(reads || sees || data.usage || data.subscription || data.plan) && (
                <Board side={<AttentionCard />}>
                  {reads && <div className={`*:h-full ${data.usage ? "md:col-span-3" : "md:col-span-6"}`}><HowFull figures={data} /></div>}
                  {data.usage && <div className={`*:h-full ${reads ? "md:col-span-3" : "md:col-span-6"}`}><Plan usage={data.usage} /></div>}
                  {known && <div className="*:h-full md:col-span-6"><Domains rows={known} /></div>}
                </Board>
              )}
              {reads && <OldMail />}
              {reads && <NewestMailboxes />}
              {!data.usage && !data.domains && !data.subscription && !data.plan && (
                <Card title="Nothing to manage yet">
                  <p className="max-w-prose text-sm">
                    Your account may not look at mailboxes or the {planWord(me)}. An administrator of {me.tenant_name ?? "your company"} can
                    allow it, under “Staff”. To read your own mail, open the webmail.
                  </p>
                </Card>
              )}
            </>
          );
        }}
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

/** As `SubscriptionNote`, if another portal sells. */
function PlanNote({ figures: { plan, subscription } }: { figures: Figures }) {
  const me = useMe();
  if (!(plan ? plan.blocked : subscription?.status === "blocked")) return null;
  return (
    <Alert tone="error" action={<ManageBilling me={me} small />}>
      Your plan is not paid, so nobody can use mail at the moment. New mail still arrives and is kept.
    </Alert>
  );
}

function Stats({ figures, domains }: { figures: Figures; domains: Domain[] | null }) {
  const me = useMe();
  const { usage, subscription, plan } = figures;
  const renews = subscription?.period_end;
  const word = planWord(me);
  const name = plan?.plan_name ?? subscription?.plan_name;
  const blocked = plan ? plan.blocked : subscription?.status === "blocked";
  if (!usage && !domains && !name) return null;
  return (
    <Row>
      {usage && (
        <Stat
          label="Mailboxes"
          icon={Inbox}
          href="/mailboxes"
          value={number(usage.mailboxes)}
          detail={usage.mailboxes_included > 0 ? `of ${number(usage.mailboxes_included)} in the ${word}` : `No ${word} yet`}
        />
      )}
      {usage && (
        <Stat
          label="Storage"
          icon={HardDrive}
          href="/usage"
          value={bytes(usage.storage_used_bytes)}
          detail={usage.storage_allotted_bytes > 0 ? `of ${bytes(usage.storage_allotted_bytes)} in all mailboxes` : undefined}
        />
      )}
      {domains && (
        <Stat label="Domains" icon={Globe} href="/domains" value={number(domains.length)} detail={domains.length > 0 && `${number(domains.filter(works).length)} working`} />
      )}
      {me.billing_elsewhere ? name && (
        <Stat label="Plan" icon={Package} tone={blocked ? "error" : "default"} href="/subscription" value={name} detail={blocked ? "Blocked, not paid" : "Active"} />
      ) : subscription && (
        <Stat
          label="Subscription"
          icon={Repeat}
          tone={subscription.status === "blocked" ? "error" : subscription.status === "grace" ? "warning" : "default"}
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
  );
}

/** How full the mailboxes are. A company with more than one page of them sees its storage instead. */
function HowFull({ figures: { usage } }: { figures: Figures }) {
  const list = useList("/api/v1/mailboxes", { limit: 200 });
  const measured = list.rows.filter((box) => typeof box.used_bytes === "number" && box.quota_bytes > 0);
  const between = (from: number, to: number) =>
    measured.filter((box) => (box.used_bytes ?? 0) / box.quota_bytes >= from && (box.used_bytes ?? 0) / box.quota_bytes < to).length;
  const shared = measured.some((box) => box.kind === "shared");
  const all = { href: "/reports/nearly-full", label: "View nearly full mailboxes" };
  return (
    <Card title={list.more ? "Storage" : "How full the mailboxes are"} all={all}>
      <Loaded from={{ ...list, data: list.whole }}>
        {() =>
          list.more && usage ? (
            <Ring
              label="Storage of all mailboxes"
              unit="in all"
              format={bytes}
              parts={[
                { name: "Used", value: usage.storage_used_bytes, slot: 0 },
                { name: "Free", value: Math.max(usage.storage_allotted_bytes - usage.storage_used_bytes, 0), slot: 4 },
              ]}
            />
          ) : measured.length === 0 ? (
            <p className="text-sm text-muted-foreground">{list.rows.length === 0 ? "There is no mailbox yet." : "Nothing was measured yet. The first figures come within a day."}</p>
          ) : (
            <Ring
              label={shared ? "How full the mailboxes are, with shared ones" : "How full the mailboxes are"}
              // The figure at the top counts them apart, as the subscription does.
              unit={shared ? "with shared" : measured.length === 1 ? "mailbox" : "mailboxes"}
              parts={[
                { name: "Under 50%", value: between(0, 0.5) },
                { name: "50 to 80%", value: between(0.5, 0.8) },
                { name: "Nearly full", value: between(0.8, 1) },
                { name: "Full", value: between(1, Infinity) },
              ]}
            />
          )
        }
      </Loaded>
    </Card>
  );
}

/** What of the subscription is used. What it does not include is left out. */
function Plan({ usage }: { usage: NonNullable<Figures["usage"]> }) {
  const { subscription, plan } = useSummary().data ?? {};
  const word = planWord(useMe());
  const row = (key: string, title: string, used: number, most: number, show: (value: number) => string = number) =>
    most > 0 ? [{ key, title, used, most, text: `${show(used)} of ${show(most)}`, what: `${title}, used` }] : [];
  const items = [
    ...row("mailboxes", "Mailboxes", usage.mailboxes, usage.mailboxes_included),
    ...row("company", "Storage given to mailboxes", usage.storage_allotted_bytes, usage.storage_included_bytes ?? 0, bytes),
    ...row("storage", "Storage", usage.storage_used_bytes, usage.storage_allotted_bytes, bytes),
    ...row("shared", "Shared mailboxes", usage.shared_mailboxes, usage.shared_mailboxes_included),
  ];
  return (
    <Card title={`Your ${word}`} flush all={subscription || plan ? { href: "/subscription", label: `View ${word}` } : undefined}>
      {items.length > 0 ? <Limits items={items} /> : <ShortList items={[]} empty={`There is no ${word} yet.`} />}
    </Card>
  );
}

const works = (domain: Domain) => domain.status === "active" && Boolean(domain.sending_since) && domain.dns_ok !== false;

function Domains({ rows }: { rows: Domain[] }) {
  return (
    <Card title="Domains" flush all={{ href: "/domains", label: "View all domains" }}>
      <ShortList
        empty="No domain yet."
        items={rows.slice(0, 5).map((domain) => ({
          key: domain.id,
          title: <LinkTo to="domain" id={domain.id}><Name>{domain.name}</Name></LinkTo>,
          state: <DomainBadge domain={domain} />,
        }))}
      />
    </Card>
  );
}

/** Only while there is something: most companies bring their mail along once. */
function OldMail() {
  const list = useList("/api/v1/imports", { limit: 20 });
  const rows = list.rows.filter(({ state }) => state !== "ended" && state !== "stopped").slice(0, 4);
  if (rows.length === 0) return null;
  return (
    <Card title="Old mail being brought along" flush all={{ href: "/imports", label: "View all imports" }}>
      <ImportTable bare list={{ ...list, rows, more: null }} customers={false} empty="" />
    </Card>
  );
}

function NewestMailboxes() {
  const list = useList("/api/v1/mailboxes", { limit: 5 });
  return (
    <Card title="Newest mailboxes" flush all={list.rows.length > 0 ? { href: "/mailboxes", label: "View all mailboxes" } : undefined}>
      <DataTable
        // Five are enough here.
        list={{ ...list, rows: list.rows.slice(0, 5), more: null }}
        bare
        label="Newest mailboxes"
        empty="No mailbox yet. Create the first one under “Mailboxes”."
        columns={[
          { header: "Address", cell: (row) => <LinkTo to={row.kind === "shared" ? "sharedMailbox" : "mailbox"} id={row.id}><Name>{row.address}</Name></LinkTo> },
          { header: "Name", cell: (row) => row.display_name || "–" },
          { header: "Storage", right: true, cell: (row) => <span className="whitespace-nowrap">{typeof row.used_bytes === "number" ? `${bytes(row.used_bytes)} of ` : ""}{bytes(row.quota_bytes)}</span> },
          { header: "Created", cell: (row) => <span className="whitespace-nowrap">{date(row.created_at)}</span> },
          { header: "Status", cell: (row) => <MailboxBadge box={row} /> },
        ]}
      />
    </Card>
  );
}

/** The way of a new customer to the first email. Gone once everything works. */
function Begin({ figures, domains }: { figures: Figures; domains: Domain[] }) {
  const me = useMe();
  const { direct } = me;
  const { webmail_url } = useHome();
  const { subscription, usage, plan } = figures;
  const first = domains.find((domain) => domain.status !== "deleting");
  const next = (href: string, label: string) => ({ href, label });
  const steps: Step[] = [
    me.billing_elsewhere ? {
      title: "Get a plan",
      done: Boolean(plan || (subscription && subscription.status !== "pending")),
      text: "It decides how many mailboxes and how much storage you have.",
      link: me.selling_portal_url ? { href: me.selling_portal_url, label: "Choose a plan", external: true } : next("/support", "Contact your provider"),
    } : {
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

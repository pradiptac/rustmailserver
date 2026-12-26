"use client";

import { Cloud, RefreshCw } from "lucide-react";
import Link from "next/link";
import { useRouter } from "next/navigation";
import { useEffect, useRef, useState, type ReactNode } from "react";
import { FormDialog } from "../../components/dialog";
import { useNotice } from "../../components/notice";
import { useMe } from "../../components/shell";
import { Card, DetailHeader, DetailPage, Facts } from "../../components/ui";
import { api, type Data } from "../../lib/api";
import { ago, date, number, words } from "../../lib/format";
import { LinkTo, useLinks } from "../../lib/links";
import { may } from "../../lib/roles";
import { errorText } from "../../lib/session";
import { useApi } from "../../lib/use-api";
import { DmarcFigures } from "../abuse/dmarc";
import { CloudflareDialog } from "./cloudflare";
import { DnsRecord, RecommendedRecords } from "./dns-records";
import { useIsCustomer } from "./parts";
import { DomainBadge, MovingNote, REASONS } from "./states";
import { SuspendDialog } from "./suspend-dialog";

export type DomainDetail = Data<"/api/v1/domains/{id}">;
/** What only the portal of the platform shows: the mail server of the domain. */
type Place = (domain: DomainDetail, changed: (domain: DomainDetail) => void) => ReactNode;

/** The records that count now: first the proof, afterwards those for mail. */
const inQuestion = ({ status, records }: DomainDetail) =>
  records.filter((record) => (record.purpose === "ownership") === (status === "pending"));

const lastCheck = (domain: DomainDetail) =>
  inQuestion(domain).flatMap((record) => record.checked_at ?? []).sort().at(-1) ?? "";

/** Changes with every answer of DNS, and when it stops answering. */
const state = (domain: DomainDetail) =>
  `${domain.status} ${lastCheck(domain)} ${inQuestion(domain).some((record) => record.failing_since)}`;

/** What the last check found, in one sentence. */
function result(domain: DomainDetail) {
  const records = inQuestion(domain);
  const right = records.filter((record) => record.state === "verified").length;
  // `checked_at` is that of the last answer, so it can be missing after a check.
  if (records.some((record) => record.failing_since)) {
    return "DNS did not answer at the last check. We try again by ourselves.";
  }
  if (!lastCheck(domain)) return "Not checked yet.";
  if (records.length === 1) {
    const [record] = records;
    if (record?.state === "missing") return "The record was not found yet.";
    if (record?.state === "incorrect") return "The record was found, but it needs a change.";
    return "The record was found.";
  }
  return right === records.length ? "All records are right." : `${number(right)} of ${number(records.length)} records are right.`;
}

/** Steps of the setup that finish by themselves while somebody looks at the page. */
const finished = (domain: DomainDetail) =>
  domain.sending_since
    ? "The DNS records are right. Mailboxes of the domain can send now."
    : domain.status === "active"
      ? "The mail server is ready. Next, set the DNS records."
      : domain.status === "verified"
        ? "The ownership is proven."
        : null;

/** Everything about one domain, first what its owner has to do next. */
export function DomainDetails({ id, place }: { id: string; place?: Place }) {
  const links = useLinks();
  const notify = useNotice();
  // State before "Check again". Another one is the answer.
  const [waitingFrom, setWaitingFrom] = useState<string | null>(null);
  const domain = useApi("/api/v1/domains/{id}", { path: { id } }, (data) => {
    if (waitingFrom === state(data) || data.status === "verified" || data.status === "deleting") return 2000;
    return !data.being_prepared && !data.moving && data.records.every((record) => record.state === "verified") ? null : 15_000;
  });
  // A check can take long or fail; the page then goes on as usual.
  useEffect(() => {
    if (waitingFrom === null) return;
    const timer = setTimeout(() => setWaitingFrom(null), 30_000);
    return () => clearTimeout(timer);
  }, [waitingFrom]);
  const step = domain.data ? finished(domain.data) : undefined;
  const before = useRef(step);
  useEffect(() => {
    // The first state is no news.
    if (before.current !== undefined && step && step !== before.current && domain.data?.status !== "suspended") notify(step);
    before.current = step;
  }, [domain.data?.status, notify, step]);

  return (
    <DetailPage kind="Domain" back={links.domains ? { href: links.domains, label: "Domains" } : undefined} from={domain}>
      {(data) => (
        <Details
          domain={data}
          place={place}
          checking={waitingFrom === state(data)}
          changed={domain.set}
          checkStarted={() => {
            setWaitingFrom(state(data));
            void domain.reload();
          }}
        />
      )}
    </DetailPage>
  );
}

type Open = "cloudflare" | "suspend" | "restore" | "delete" | null;

function Details({ domain, place, checking, changed, checkStarted }: {
  domain: DomainDetail;
  place?: Place;
  checking: boolean;
  changed: (domain: DomainDetail) => void;
  checkStarted: () => void;
}) {
  const own = useIsCustomer();
  const manage = may(useMe(), "domains:manage");
  const links = useLinks();
  const [open, setOpen] = useState<Open>(null);
  const proof = domain.records.filter((record) => record.purpose === "ownership");
  const mail = domain.records.filter((record) => record.purpose !== "ownership");
  const pending = domain.status === "pending";
  const inUse = domain.status === "active" || domain.status === "suspended";
  const tools = manage && (
    <Tools domain={domain} checking={checking} checkStarted={checkStarted} cloudflare={() => setOpen("cloudflare")} />
  );

  return (
    <>
      <DetailHeader name={domain.name} hint={<DomainBadge domain={domain} />} back={links.domains ? { href: links.domains, label: "Domains" } : undefined}>
        {manage && !own && domain.status === "active" && (
          <button type="button" className="btn btn-sm" onClick={() => setOpen("suspend")}>Suspend</button>
        )}
        {manage && !own && domain.suspension_reason && (
          <button type="button" className="btn btn-sm" disabled={domain.moving} onClick={() => setOpen("restore")}>Restore</button>
        )}
        {manage && domain.status !== "deleting" && (
          <button type="button" className="btn btn-outline btn-error btn-sm" disabled={domain.moving} onClick={() => setOpen("delete")}>Delete</button>
        )}
      </DetailHeader>

      {domain.moving && domain.status !== "deleting" && <MovingNote suspend={manage && !own} />}
      <Situation domain={domain} />
      {(pending || domain.status === "verified" || (domain.status === "active" && !domain.sending_since)) && <Steps domain={domain} />}

      {pending && !domain.name_taken && !domain.being_prepared && (
        <Card title={own ? "Step 1: Prove that the domain is yours" : "Step 1: Prove who owns the domain"}>
          <div className="space-y-5">
            <HowTo />
            {proof.map((record) => <DnsRecord key={record.value} record={record} domain={domain.name} />)}
            <p className="text-muted-foreground">
              After the record is saved, nothing more is to do for the moment. We look for it every minute at first, later less often.
              {domain.expires_at && ` There is time until ${date(domain.expires_at)}; without the record, the domain then disappears from here.`}
            </p>
            {tools}
          </div>
        </Card>
      )}

      {inUse && mail.length > 0 && (
        <Card title={domain.sending_since ? "DNS records" : "Step 2: Set the DNS records for mail"}>
          <div className="space-y-5">
            {!domain.sending_since && (
              <>
                <p>
                  These records connect the domain with our mail server. Set them at the same place as the first one. Is email with this
                  domain in use elsewhere already? Then create the mailboxes here first, and change the record for receiving mail last: from
                  then on new mail arrives here.
                </p>
                <HowTo />
              </>
            )}
            {mail.map((record) => <DnsRecord key={`${record.name} ${record.value}`} record={record} domain={domain.name} />)}
            <RecommendedRecords records={domain.recommended} domain={domain.name} />
            {tools}
          </div>
        </Card>
      )}

      {inUse && <DmarcFigures domain={domain.id} />}

      {place?.(domain, changed)}

      <Card title="About this domain">
        <Facts
          items={[
            !own && ["Customer", <LinkTo key="customer" to="customer" id={domain.customer}>{domain.customer_name}</LinkTo>],
            ["Mailboxes", links.mailboxes ? <Link key="boxes" className="link" href={`${links.mailboxes}?domain=${domain.id}`}>{number(domain.mailboxes)}</Link> : number(domain.mailboxes)],
            ["Added", date(domain.created_at)],
            Boolean(domain.verified_at) && ["Ownership proven", date(domain.verified_at ?? "")],
            ["Sending", domain.sending_since ? `Possible since ${date(domain.sending_since)}` : "Not possible yet"],
            Boolean(domain.last_error) && !domain.being_prepared && ["Last error on the mail server", `${words(domain.last_error ?? "")}. It is tried again.`],
            Boolean(domain.unknown_mailboxes) && ["Mailboxes that only the mail server knows", number(domain.unknown_mailboxes ?? 0)],
          ]}
        />
      </Card>

      {open === "cloudflare" && <CloudflareDialog domain={domain} close={() => setOpen(null)} done={checkStarted} />}
      {open === "delete" && <DeleteDomain domain={domain} close={() => setOpen(null)} />}
      {open === "suspend" && (
        <SuspendDialog
          title={`Suspend ${domain.name}?`}
          submit="Suspend domain"
          choices={[
            ["admin", REASONS.admin, "For example at the request of the customer."],
            ["billing", REASONS.billing, "The customer owes money."],
            ["abuse", REASONS.abuse, "Spam or fraud is sent from this domain."],
          ]}
          close={() => setOpen(null)}
          action={async (reason) => changed(await api("post", "/api/v1/domains/{id}/suspend", { path: { id: domain.id }, body: { reason } }))}
        >
          <p>
            Nobody can sign in to its mailboxes ({number(domain.mailboxes)}) or send, and mail to all its addresses is refused: senders get
            an error. Mail that is there is kept. This is the same for every reason.
          </p>
        </SuspendDialog>
      )}
      {open === "restore" && (
        <FormDialog
          title={`Restore ${domain.name}?`}
          submit="Restore domain"
          close={() => setOpen(null)}
          action={async () => changed(await api("post", "/api/v1/domains/{id}/restore", { path: { id: domain.id } }))}
        >
          <p>Its mailboxes work again, except those that are suspended themselves. Mail that was refused meanwhile does not come back.</p>
        </FormDialog>
      )}
    </>
  );
}

/** Where to enter the records, for people who have never done it. */
function HowTo() {
  return (
    <details className="collapse-arrow collapse rounded-xl bg-muted">
      <summary className="collapse-title font-medium">Where do I enter this?</summary>
      <div className="collapse-content">
        <ol className="list-decimal space-y-2 pl-5">
          <li>
            Sign in where the domain was bought, for example at GoDaddy, Hostinger or BigRock. If somebody else set up the website, they
            may have the access: send them these values.
          </li>
          <li>Open the settings of the domain and look for “DNS”, “DNS records” or “Zone”.</li>
          <li>Choose “Add record”, then the type, and copy name and value from here with the buttons next to them.</li>
          <li>Leave a field called “TTL” as it is, and save.</li>
        </ol>
      </div>
    </details>
  );
}

function Tools({ domain, checking, checkStarted, cloudflare }: {
  domain: DomainDetail;
  checking: boolean;
  checkStarted: () => void;
  cloudflare: () => void;
}) {
  const [error, setError] = useState<string | null>(null);
  const checked = lastCheck(domain);
  const check = () => {
    setError(null);
    api("post", "/api/v1/domains/{id}/check", { path: { id: domain.id } }).then(
      checkStarted,
      (failure: unknown) => setError(errorText(failure)),
    );
  };
  return (
    <div className="space-y-2">
      <div className="flex flex-wrap items-center gap-2">
        <button type="button" className="btn btn-primary btn-sm" aria-disabled={checking} onClick={() => !checking && check()}>
          {checking ? <span className="loading loading-spinner loading-xs" aria-hidden /> : <RefreshCw className="size-4" aria-hidden />}
          Check again
        </button>
        <button type="button" className="btn btn-sm" disabled={domain.moving} onClick={cloudflare}>
          <Cloud className="size-4" aria-hidden />
          Set them at Cloudflare
        </button>
      </div>
      <p className="text-sm text-muted-foreground">
        <span role="status">{checking ? "Looking up the records…" : result(domain)}</span>
        {/* Not a part of what is read aloud: it changes with every look at the clock. */}
        {!checking && checked && ` Last answer ${ago(checked)}.`}
      </p>
      <p className="text-sm text-muted-foreground">If Cloudflare manages the DNS of this domain, we can enter the records for you.</p>
      {error && <p role="alert" className="text-sm text-destructive">{error}</p>}
    </div>
  );
}

/** What is special about the domain now, in plain words. */
function Situation({ domain }: { domain: DomainDetail }) {
  const own = useIsCustomer();
  if (domain.status === "deleting") {
    return <p className="alert alert-soft">The domain is being removed from the mail server. You can leave this page.</p>;
  }
  if (domain.status === "suspended") {
    return (
      <p className="alert alert-soft alert-error block">
        This domain is suspended{domain.suspension_reason && ` (${REASONS[domain.suspension_reason].toLowerCase()})`}. Nobody can sign in or
        send, and mail to it is refused. Mail that is there is kept.{own && " Your support can tell you more."}
      </p>
    );
  }
  if (domain.name_taken) {
    return (
      <p className="alert alert-soft alert-warning block">
        The ownership is proven, but another customer uses this domain here already. The operator has to decide
        {own ? ": please ask your support." : "."} Leave the record of the proof in place.
      </p>
    );
  }
  if (domain.being_prepared) {
    return (
      <p className="alert alert-soft alert-info block">
        The ownership is proven, and we are preparing the domain. {own ? "You have" : "The customer has"} nothing to do: this page goes on by
        itself as soon as the domain is ready. Leave the record of the proof in place.
      </p>
    );
  }
  if (domain.status === "verified") {
    return (
      <p className="alert alert-soft alert-info block">
        The ownership is proven. We are setting up the mail server; this usually takes less than a minute, and the page goes on by itself.
      </p>
    );
  }
  // Being moved: the sentence about that says all there is to say.
  if (domain.status !== "active" || domain.moving) return null;
  if (!domain.sending_since) {
    return (
      <p className="alert alert-soft alert-info block">
        Mailboxes can be created already. They can send as soon as the records for allowed senders (SPF) and signature (DKIM) are right: mail
        sent without them would land in the spam folder.
      </p>
    );
  }
  if (domain.dns_ok === false) {
    const wrong = domain.records.some((record) => record.state === "missing" || record.state === "incorrect");
    if (!wrong) {
      return (
        <p className="alert alert-soft alert-warning block">
          The DNS records could not be looked up for a while. Sending still works. If this stays, ask where the DNS is managed whether
          something is wrong there.
        </p>
      );
    }
    return (
      <p className="alert alert-soft alert-warning block">
        A DNS record has changed or is missing. Sending still works, but mail may get lost or land in the spam folder. See below what to correct.
      </p>
    );
  }
  return null;
}

function Steps({ domain }: { domain: DomainDetail }) {
  const at = domain.status === "pending" && !domain.being_prepared ? 1 : 2;
  const steps = ["Prove ownership", "Set DNS records", "Send and receive"];
  return (
    <ol className="steps w-full" aria-label="Setup of the domain">
      {steps.map((name, index) => (
        <li key={name} className={`step text-sm ${index < at ? "step-primary" : ""}`} aria-current={index + 1 === at ? "step" : undefined}>
          {name}
        </li>
      ))}
    </ol>
  );
}

function DeleteDomain({ domain, close }: { domain: DomainDetail; close: () => void }) {
  const links = useLinks();
  const router = useRouter();
  const notify = useNotice();
  return (
    <FormDialog
      title={`Delete ${domain.name}?`}
      submit="Delete domain"
      danger
      close={close}
      action={async () => {
        await api("delete", "/api/v1/domains/{id}", { path: { id: domain.id } });
        notify(`${domain.name} was deleted.`);
        if (links.domains) router.push(links.domains);
      }}
    >
      {domain.mailboxes > 0 ? (
        <p>
          This is only possible without mailboxes, and this domain has {number(domain.mailboxes)}. Delete them first, and its forwarding
          addresses too. Deleted mailboxes count until they are destroyed: choose “Destroy now” if you do not need their mail.
        </p>
      ) : (
        <p>Mail to it is no longer accepted here. You can add it again later, with a new proof of ownership.</p>
      )}
      <p>The DNS records stay as they are. Remove them where the DNS is managed.</p>
    </FormDialog>
  );
}

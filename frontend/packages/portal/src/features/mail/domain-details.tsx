"use client";

import { CirclePause, CirclePlay, Cloud, RefreshCw, Trash2 } from "lucide-react";
import Link from "next/link";
import { useRouter } from "next/navigation";
import { useEffect, useRef, useState, type ReactNode } from "react";
import { FormDialog } from "../../components/dialog";
import { useNotice } from "../../components/notice";
import { useMe } from "../../components/shell";
import { Card, DetailHeader, DetailPage, Facts } from "../../components/ui";
import { api } from "../../lib/api";
import { ago, date, number, words } from "../../lib/format";
import { LinkTo, useLinks } from "../../lib/links";
import { may } from "../../lib/roles";
import { errorText } from "../../lib/session";
import { useApi } from "../../lib/use-api";
import { Alert } from "../../ui/alert";
import { Button, buttonLook } from "../../ui/button";
import { Disclosure } from "../../ui/disclosure";
import { Spinner } from "../../ui/spinner";
import { Steps } from "../../ui/steps";
import { DmarcFigures } from "../abuse/dmarc";
import { UnknownAddresses } from "../reports/unknown-addresses";
import { mxHasToWait } from "./arrives";
import { CloudflareDialog } from "./cloudflare";
import { DnsRecord, RecommendedRecords } from "./dns-records";
import { useIsCustomer } from "./parts";
import { MailArrives, SecondNames, UnknownNames } from "./second-names";
import { DomainBadge, MovingNote, REASONS } from "./states";
import { SuspendDialog } from "./suspend-dialog";
import type { DomainDetail } from "../../lib/api-types";

export type { DomainDetail };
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
  const seconds = (domain.second_domains ?? []).map(({ name }) => name);
  const waits = mxHasToWait(domain);
  const inUse = domain.status === "active" || domain.status === "suspended";
  const tools = manage && (
    <Tools domain={domain} checking={checking} checkStarted={checkStarted} cloudflare={() => setOpen("cloudflare")} />
  );

  return (
    <>
      <DetailHeader name={domain.name} status={<DomainBadge domain={domain} />} back={links.domains ? { href: links.domains, label: "Domains" } : undefined}>
        {manage && !own && domain.status === "active" && (
          <Button variant="outline" onClick={() => setOpen("suspend")}><CirclePause aria-hidden />Suspend</Button>
        )}
        {manage && !own && domain.suspension_reason && (
          <Button variant="outline" disabled={domain.moving} onClick={() => setOpen("restore")}><CirclePlay aria-hidden />Restore</Button>
        )}
        {manage && domain.status !== "deleting" && (
          <Button variant="destructive" disabled={domain.moving} onClick={() => setOpen("delete")}><Trash2 aria-hidden />Delete</Button>
        )}
      </DetailHeader>

      {domain.moving && domain.status !== "deleting" && <MovingNote suspend={manage && !own} />}
      {(pending || domain.status === "verified" || (domain.status === "active" && !domain.sending_since)) && (
        <Steps
          label="Setup of the domain"
          names={["Prove ownership", "Set DNS records", "Send and receive"]}
          current={pending && !domain.being_prepared ? 0 : 1}
        />
      )}
      <Situation domain={domain} />
      <MailArrives domain={domain} />

      {pending && !domain.name_taken && !domain.being_prepared && (
        <Card title={own ? "Step 1: Prove that the domain is yours" : "Step 1: Prove who owns the domain"} flush>
          {tools}
          <div className="space-y-5 p-5 text-sm">
            <HowTo />
          </div>
          <div className="border-t">
            {proof.map((record) => <DnsRecord key={record.value} record={record} domain={domain.name} />)}
          </div>
          <div className="border-t p-5">
            <p className="max-w-prose text-sm text-muted-foreground">
              After the record is saved, nothing more is to do for the moment. We look for it every minute at first, later less often.
              {domain.expires_at && ` There is time until ${date(domain.expires_at)}; without the record, the domain then disappears from here.`}
            </p>
          </div>
        </Card>
      )}

      {inUse && mail.length > 0 && (
        <Card title={domain.sending_since ? "DNS records" : "Step 2: Set the DNS records for mail"} flush>
          {tools}
          {!domain.sending_since && (
            <div className="space-y-5 border-b p-5 text-sm">
              <p className="max-w-prose">
                These records connect the domain with our mail server. Set them at the same place as the first one. Is email with this
                domain in use elsewhere already? Then create the mailboxes here first, and change the record for receiving mail last: from
                then on new mail arrives here.
              </p>
              <HowTo />
            </div>
          )}
          {waits && (
            <div className="border-b p-5"><WaitForImport domain={domain} /></div>
          )}
          <div>
            {mail.map((record) => <DnsRecord key={`${record.name} ${record.value}`} record={record} domain={domain.name} wait={waits} />)}
            <RecommendedRecords records={domain.recommended} domain={domain.name} />
          </div>
        </Card>
      )}

      {inUse && <SecondNames domain={domain} changed={changed} />}
      {inUse && <UnknownNames domain={domain} changed={changed} />}

      {inUse && <DmarcFigures domain={domain.id} />}
      {/* Where they are collected, nothing is refused. */}
      {inUse && !domain.catch_all?.works && <UnknownAddresses domain={domain.id} arrives={domain.mail_arrives} />}

      {place?.(domain, changed)}

      <Card title="About this domain">
        <Facts
          items={[
            !own && ["Customer", <LinkTo key="customer" to="customer" id={domain.customer}>{domain.customer_name}</LinkTo>],
            ["Mailboxes", links.mailboxes ? <Link key="boxes" className="link" href={`${links.mailboxes}?domain=${domain.id}`}>{number(domain.mailboxes)}</Link> : number(domain.mailboxes)],
            !domain.main_domain && Boolean(links.sharedMailboxes && links.lists) && [
              "Also in this domain",
              <span key="also" className="flex flex-wrap gap-x-4">
                <Link className="link" href={`${links.sharedMailboxes}?domain=${domain.id}`}>Shared mailboxes</Link>
                <Link className="link" href={`${links.lists}?domain=${domain.id}`}>Lists</Link>
              </span>,
            ],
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
          {seconds.length > 0 && <p>Its second names are suspended with it: {seconds.join(", ")}.</p>}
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
          {seconds.length > 0 && <p>Second names that were suspended with it work again too: {seconds.join(", ")}.</p>}
        </FormDialog>
      )}
    </>
  );
}

/** The other records can be set now, and are needed before anybody can send. */
function WaitForImport({ domain }: { domain: DomainDetail }) {
  const links = useLinks();
  const page = domain.copying_import && links.import?.(domain.copying_import);
  return (
    <Alert tone="warning" action={page && <Link href={page} className={buttonLook({ variant: "outline", size: "sm" })}>Show the import</Link>}>
      <p className="font-medium">Do not change the MX record yet.</p>
      <p>Old mail for this domain is still being copied. You can set the other records now. We tell you by email when it is time for this one.</p>
    </Alert>
  );
}

/** Where to enter the records, for people who have never done it. */
function HowTo() {
  return (
    <Disclosure title="Where do I enter this?" className="rounded-lg bg-muted/40">
      <ol className="max-w-prose list-decimal space-y-2 pl-5 text-sm">
        <li>
          Sign in where the domain was bought, for example at GoDaddy, Hostinger or BigRock. If somebody else set up the website, they
          may have the access: send them these values.
        </li>
        <li>Open the settings of the domain and look for “DNS”, “DNS records” or “Zone”.</li>
        <li>Choose “Add record”, then the type, and copy name and value from here with the buttons next to them.</li>
        <li>Leave a field called “TTL” as it is, and save.</li>
      </ol>
    </Disclosure>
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
    <div className="flex flex-wrap items-center justify-between gap-x-6 gap-y-3 border-b px-5 py-4 text-sm">
      <div className="min-w-0 space-y-0.5">
        <p className="text-muted-foreground">
          <span role="status" className="font-medium text-foreground">{checking ? "Looking up the records…" : result(domain)}</span>
          {/* Not a part of what is read aloud: it changes with every look at the clock. */}
          {!checking && checked && ` Last answer ${ago(checked)}.`}
        </p>
        <p className="text-muted-foreground">If Cloudflare manages the DNS of this domain, we can enter the records for you.</p>
        {error && <p role="alert" className="text-destructive">{error}</p>}
      </div>
      <div className="flex flex-wrap gap-2">
        <Button variant={domain.sending_since ? "outline" : "default"} aria-disabled={checking} onClick={() => !checking && check()}>
          {checking ? <Spinner /> : <RefreshCw aria-hidden />}
          Check again
        </Button>
        <Button variant="outline" disabled={domain.moving} onClick={cloudflare}>
          <Cloud aria-hidden />
          Set them at Cloudflare
        </Button>
      </div>
    </div>
  );
}

/** What is special about the domain now, in plain words. */
function Situation({ domain }: { domain: DomainDetail }) {
  const own = useIsCustomer();
  if (domain.status === "deleting") {
    return <Alert>The domain is being removed from the mail server. You can leave this page.</Alert>;
  }
  if (domain.status === "suspended") {
    return (
      <Alert tone="error">
        This domain is suspended{domain.suspension_reason && ` (${REASONS[domain.suspension_reason].toLowerCase()})`}. Nobody can sign in or
        send, and mail to it is refused. Mail that is there is kept.{own && " Your support can tell you more."}
      </Alert>
    );
  }
  if (domain.name_taken) {
    return (
      <Alert tone="warning">
        The ownership is proven, but another customer uses this domain here already. The operator has to decide
        {own ? ": please ask your support." : "."} Leave the record of the proof in place.
      </Alert>
    );
  }
  if (domain.being_prepared) {
    return (
      <Alert tone="info">
        The ownership is proven, and we are preparing the domain. {own ? "You have" : "The customer has"} nothing to do: this page goes on by
        itself as soon as the domain is ready. Leave the record of the proof in place.
      </Alert>
    );
  }
  if (domain.status === "verified") {
    return (
      <Alert tone="info">
        The ownership is proven. We are setting up the mail server; this usually takes less than a minute, and the page goes on by itself.
      </Alert>
    );
  }
  // Being moved: the sentence about that says all there is to say.
  if (domain.status !== "active" || domain.moving) return null;
  if (!domain.sending_since) {
    return (
      <Alert tone="info">
        Mailboxes can be created already. They can send as soon as the records for allowed senders (SPF) and signature (DKIM) are right: mail
        sent without them would land in the spam folder.
      </Alert>
    );
  }
  if (domain.dns_ok === false) {
    const wrong = domain.records.filter((record) => record.state === "missing" || record.state === "incorrect");
    // It has to stay like this until the old mail is here.
    if (mxHasToWait(domain) && wrong.length > 0 && wrong.every((record) => record.purpose === "mx")) return null;
    if (wrong.length === 0) {
      return (
        <Alert tone="warning">
          The DNS records could not be looked up for a while. Sending still works. If this stays, ask where the DNS is managed whether
          something is wrong there.
        </Alert>
      );
    }
    return (
      <Alert tone="warning">
        A DNS record has changed or is missing. Sending still works, but mail may get lost or land in the spam folder. See below what to correct.
      </Alert>
    );
  }
  return null;
}

function DeleteDomain({ domain, close }: { domain: DomainDetail; close: () => void }) {
  const links = useLinks();
  const router = useRouter();
  const notify = useNotice();
  const seconds = (domain.second_domains ?? []).map(({ name }) => name);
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
      {seconds.length > 0 && <p>It has second names: {seconds.join(", ")}. First end them on their pages, or delete them.</p>}
      {domain.main_domain && <p>Its addresses from {domain.main_domain.name} end. Those of {domain.main_domain.name} itself, and all mail, stay.</p>}
      {domain.mailboxes > 0 ? (
        <p>
          This is only possible without mailboxes, and this domain has {number(domain.mailboxes)}. Delete them first, and its lists and
          forwarding addresses too. Deleted mailboxes count until they are destroyed. If you do not need their mail, choose “Destroy now”. That takes about 15 minutes.
        </p>
      ) : (
        <p>Mail to it is no longer accepted here. You can add it again later, with a new proof of ownership.</p>
      )}
      <p>The DNS records stay as they are. Remove them where the DNS is managed.</p>
    </FormDialog>
  );
}

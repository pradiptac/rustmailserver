"use client";

import { FormDialog } from "@resellermail/portal/components/dialog";
import { useNotice } from "@resellermail/portal/components/notice";
import { useMe } from "@resellermail/portal/components/shell";
import { DataTable } from "@resellermail/portal/components/table";
import { Badge, Card, DetailHeader, DetailPage, Facts, Loaded, Screen, StatusBadge } from "@resellermail/portal/components/ui";
import { api, type Data } from "@resellermail/portal/lib/api";
import type { MailMoveComparison, MailMoveDomain, MailMoveItem } from "@resellermail/portal/lib/api-types";
import { ago, dateTime, number } from "@resellermail/portal/lib/format";
import { LinkTo } from "@resellermail/portal/lib/links";
import { may } from "@resellermail/portal/lib/roles";
import { useApi } from "@resellermail/portal/lib/use-api";
import { Alert } from "@resellermail/portal/ui/alert";
import { Button } from "@resellermail/portal/ui/button";
import { useState } from "react";
import { NameEntries } from "../../mail-names/entries";
import { chosenTime, StartWorker, TimeFields } from "../parts";
import { isClosed, mayCancel, MOVE_STATUS, pace, whyCancelled, whyFailed, whyNot } from "../states";
import { Steps } from "./steps";

type Move = Data<"/api/v1/mail-moves/{id}">;

const BACK = { href: "/mail-moves", label: "Moves" };

export function MailMovePage({ id }: { id: string }) {
  const move = useApi("/api/v1/mail-moves/{id}", { path: { id } }, pace);
  return (
    <DetailPage kind="Move" back={BACK} from={move}>
      {(data) => (
        <>
          <Loaded from={move}>{() => null}</Loaded>
          <Details move={data} changed={move.set} />
        </>
      )}
    </DetailPage>
  );
}

function Details({ move, changed }: { move: Move; changed: (move: Move) => void }) {
  const manage = may(useMe(), "mail-nodes:manage");
  const notify = useNotice();
  const [open, setOpen] = useState<"time" | "cancel" | null>(null);
  const path = { id: move.id };
  const changeable = move.status === "planned" || move.status === "copying";
  const cancelled = move.status === "cancelled";
  return (
    <>
      <DetailHeader name={move.domain_name} status={<StatusBadge value={move.status} map={MOVE_STATUS} />} back={BACK}>
        {manage && changeable && <Button variant="outline" onClick={() => setOpen("time")}>Change time</Button>}
        {manage && mayCancel(move) && (
          <Button variant="destructive" onClick={() => setOpen("cancel")}>Cancel move</Button>
        )}
      </DetailHeader>

      {move.waits_for_worker && <StartWorker waiting={1} />}
      <Situation move={move} />
      {move.status === "opened" && move.dns_by_hand && move.domains.filter((domain) => domain.status === "opened").map((domain) => <ChangeEntry key={domain.id} move={move} domain={domain} />)}
      <div className={cancelled ? "" : "grid items-start gap-6 lg:grid-cols-2"}>
        {!cancelled && <Card title="Steps"><Steps move={move} /></Card>}
        <div className="space-y-6">
          <Card title="About this move">
            <Facts items={[
              ["Domain", <LinkTo key="domain" to="domain" id={move.domain}>{move.domain_name}</LinkTo>],
              ["Customer", <LinkTo key="customer" to="customer" id={move.customer}>{move.customer_name}</LinkTo>],
              ["From", <LinkTo key="source" to="mailNode" id={move.source.id}>{move.source.name}</LinkTo>],
              ["To", <LinkTo key="target" to="mailNode" id={move.target.id}>{move.target.name}</LinkTo>],
              ["Planned time", `${dateTime(move.close_at)}${move.short_notice ? " (short notice, the customer agreed)" : ""}`],
              ["Planned on", dateTime(move.created_at)],
              Boolean(move.closed_at) && ["Closed", dateTime(move.closed_at ?? "")],
              Boolean(move.opened_at) && ["Opened on the new server", dateTime(move.opened_at ?? "")],
              Boolean(move.ended_at) && [cancelled ? "Cancelled" : "Finished", dateTime(move.ended_at ?? "")],
            ]} />
          </Card>
          {move.domains.length > 1 && <Together move={move} />}
          {move.comparison && <Comparison of={move.comparison} opened={Boolean(move.opened_at)} />}
        </div>
      </div>
      {move.items.length > 0 && <Items move={move} />}

      {open === "time" && (
        <FormDialog
          title={`Another time for ${move.domain_name}`}
          submit="Change time"
          close={() => setOpen(null)}
          action={async (data) => {
            changed(await api("patch", "/api/v1/mail-moves/{id}", { path, body: chosenTime(data) }));
            notify("The time was changed.");
          }}
        >
          <p>The administrators of the customer get another email with the new time.</p>
          <TimeFields label="The domain is closed at" before={move} />
        </FormDialog>
      )}
      {open === "cancel" && (
        <FormDialog
          title={`Cancel the move of ${move.domain_name}?`}
          submit="Cancel move"
          cancel="Keep the move"
          danger
          close={() => setOpen(null)}
          action={async () => {
            changed(await api("post", "/api/v1/mail-moves/{id}/cancel", { path }));
            notify("The move was cancelled.");
          }}
        >
          <p>
            {move.status === "closing"
              ? `The mailboxes open again at once on ${move.source.name}, with all mail.`
              : `The domain stays on ${move.source.name}. Nobody notices anything.`}{" "}
            What was copied to {move.target.name} is deleted. The administrators of the customer get an email.
          </p>
        </FormDialog>
      )}
    </>
  );
}

/** What is special now, in plain words. */
function Situation({ move }: { move: Move }) {
  if (move.status === "cancelled") {
    return (
      <Alert>
        <p className="font-medium">This move was cancelled. The domain is on {move.source.name} as before, and nothing was lost.</p>
        {move.cancel_reason && <p>{whyCancelled(move.cancel_reason)}</p>}
        {move.clean_at && <p>The copy on {move.target.name} is not deleted yet. Until then the domain cannot be planned again.</p>}
      </Alert>
    );
  }
  if (move.failures > 0 && move.last_error) {
    const next = ago(move.next_run_at);
    return (
      <Alert role="status" tone={isClosed(move) ? "error" : "warning"}>
        <p className="font-medium">
          {move.failures === 1 ? "The last step failed." : `The last step failed ${number(move.failures)} times in a row.`} It is tried again
          by itself{next === "just now" ? " in a moment" : `, next ${next}`}.
        </p>
        <p>{whyFailed(move.last_error)}{isClosed(move) && " Until it works, the domain is closed: nobody can sign in or send."}</p>
      </Alert>
    );
  }
  if (isClosed(move)) {
    return (
      <Alert role="status" tone="warning">
        The domain is closed: nobody can sign in or send. Mail that arrives is kept.{" "}
        {move.status === "closing"
          ? "If this takes longer than an hour, the move is cancelled by itself."
          : "From here on the move only goes forward: a step that fails is repeated until it works."}
      </Alert>
    );
  }
  return null;
}

/** Second names go the same way until the domain is open. The old copies are deleted one by one. */
function Together({ move }: { move: Move }) {
  const opened = Boolean(move.opened_at);
  const situation = (domain: MailMoveDomain) => {
    if (domain.status === "cancelled" && domain.cancel_reason && move.status !== "cancelled") return `Does not go along. ${whyCancelled(domain.cancel_reason)}`;
    const kind = domain.main ? "Main domain." : "Second name.";
    if (domain.status === "finished") return `${kind} The old copy is deleted.`;
    return opened && domain.last_error ? `${kind} ${whyFailed(domain.last_error)}` : kind;
  };
  return (
    <Card title="Domains that move together">
      <p className="mb-4 text-sm text-muted-foreground">
        {opened ? "They opened on the new server together. The old copy of each is deleted by itself." : "They are closed and opened together, so each address works in all of them."}
      </p>
      <ul className="space-y-3 text-sm">
        {move.domains.map((domain) => (
          <li key={domain.id}>
            <LinkTo to="domain" id={domain.id}>{domain.name}</LinkTo>
            <span className="block text-muted-foreground">{situation(domain)}</span>
          </li>
        ))}
      </ul>
    </Card>
  );
}

/** The platform has no key for its own DNS zone, so mail programs still go to the old server. */
function ChangeEntry({ move, domain }: { move: Move; domain: MailMoveDomain }) {
  const names = useApi("/api/v1/mail-names", { query: { search: domain.name, limit: 200 } }, () => 30_000);
  const wrong = names.data?.entries.filter((entry) => entry.domain === domain.id && entry.state !== "verified") ?? [];
  if (names.data && wrong.length === 0) return null;
  return (
    <Screen title={domain.main ? "Change the DNS entry of the domain now" : `Change the DNS entry of ${domain.name} now`} section>
      <Alert tone="warning">
        {domain.main ? "The domain" : domain.name} works on {move.target.name} now, so its permanent name has to lead there. Change the entry below where the zone of the
        platform is managed. Until then mail programs reach {move.source.name}, where nobody can sign in. This note goes away when the
        platform sees the new entry.
      </Alert>
      <Loaded from={names}>{() => <NameEntries rows={wrong} byHand label="Entries to change" />}</Loaded>
    </Screen>
  );
}

function Comparison({ of, opened }: { of: MailMoveComparison; opened: boolean }) {
  const same = of.missing + of.different + of.extra === 0;
  return (
    <Card title="Comparison of both servers" action={same ? <Badge tone="success">Everything agrees</Badge> : <Badge tone="warning">Not equal yet</Badge>}>
      <p className="mb-4 text-sm text-muted-foreground">
        {same
          ? opened ? "Every message, folder and mark was the same on both servers before the domain was opened." : "Everything that was compared is the same on both servers."
          : "What differs is copied again. The domain does not open before everything agrees."}
      </p>
      <Facts items={[
        ["Messages", number(of.messages)],
        ["Folders", number(of.folders)],
        ["Filters, signatures, calendars, contacts and files", number(of.others)],
        ["Missing on the new server", number(of.missing)],
        ["Different", number(of.different)],
        ["Only on the new server", number(of.extra)],
      ]} />
    </Card>
  );
}

const KIND = { mailbox: "Mailbox", shared_mailbox: "Shared mailbox", forwarder: "Forwarding", list: "List" } as const;
const LINK = { mailbox: "mailbox", shared_mailbox: "sharedMailbox", list: "list" } as const;

function Items({ move }: { move: Move }) {
  const stored = (item: MailMoveItem) => item.kind === "mailbox" || item.kind === "shared_mailbox";
  const state = (item: MailMoveItem) => {
    if (item.problem) {
      return (
        <>
          <Badge tone="error">Cannot move</Badge>
          <span className="mt-1 block max-w-prose">{whyNot(item.problem)}</span>
          {item.problem_message && (
            <span className="block">ID of the message on the old server: <code className="font-mono break-all">{item.problem_message}</code></span>
          )}
        </>
      );
    }
    if (item.compared) return <Badge tone="success">Copied and compared</Badge>;
    if (!stored(item)) return <Badge>Goes along</Badge>;
    if (item.copied_at) return <><Badge tone="info">Copied</Badge><span className="mt-1 block text-muted-foreground">{ago(item.copied_at)}</span></>;
    return <Badge>{item.messages_copied > 0 ? "Being copied" : "Waiting"}</Badge>;
  };
  return (
    <Screen title="Mailboxes, lists and forwarding addresses" section>
      <DataTable
        list={{ rows: move.items, error: null, loading: false, more: null, loadingMore: false, reload: () => undefined }}
        label="Mailboxes, lists and forwarding addresses"
        empty=""
        columns={[
          { header: "Address", cell: (row) => <span className="break-words">{row.kind === "forwarder" ? row.address : <LinkTo to={LINK[row.kind]} id={row.id}>{row.address}</LinkTo>}</span> },
          { header: "Kind", cell: (row) => KIND[row.kind] },
          { header: "Messages copied", right: true, cell: (row) => (stored(row) ? `${number(row.messages_copied)} of ${number(row.messages_found)}` : "–") },
          { header: "State", cell: state },
        ]}
      />
    </Screen>
  );
}

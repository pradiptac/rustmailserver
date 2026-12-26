"use client";

import { Ban, Bot, CircleCheck, MessageSquareText, UserRound } from "lucide-react";
import { useRouter } from "next/navigation";
import { useState, type ComponentProps, type ReactNode } from "react";
import { Chart } from "../../components/chart";
import { FormDialog } from "../../components/dialog";
import { ErrorAlert, optional, text, TextArea, useSubmit } from "../../components/form";
import { useNotice } from "../../components/notice";
import { useMe } from "../../components/shell";
import { Card, DetailHeader, DetailPage, Facts, Loaded, StatusBadge } from "../../components/ui";
import { api } from "../../lib/api";
import type { AbuseCaseDetail } from "../../lib/api-types";
import { dateTime } from "../../lib/format";
import { LinkTo, useLinks } from "../../lib/links";
import { may } from "../../lib/roles";
import { useApi } from "../../lib/use-api";
import { Alert } from "../../ui/alert";
import { Button, type ButtonLook } from "../../ui/button";
import { Spinner } from "../../ui/spinner";
import { TENANT_STATUS } from "../tenants/labels";
import { AllowCustomerSending, AllowSending, BlockSending } from "./block";
import { blockedAbove, eventText, everyHour, KIND, SEVERITY, signsInWords, STATE } from "./words";

/** One case: why it is there, what happened, and what to do now. */
export function CaseDetails({ id }: { id: string }) {
  const links = useLinks();
  const found = useApi("/api/v1/abuse-cases/{id}", { path: { id } }, () => 30_000);
  const back = links.abuseCases ? { href: links.abuseCases, label: "Abuse" } : undefined;
  return (
    <DetailPage kind="Case of abuse" back={back} from={found}>
      {(data) => (
        <>
          <Details of={data} back={back} changed={found.set} reload={found.reload} />
          {found.error ? <Loaded from={found}>{() => null}</Loaded> : null}
        </>
      )}
    </DetailPage>
  );
}

type Open = "block" | "allow" | "close" | "decide" | null;

function Details({ of, back, changed, reload }: {
  of: AbuseCaseDetail;
  back?: { href: string; label: string };
  changed: (data: AbuseCaseDetail) => void;
  reload: () => Promise<void>;
}) {
  const me = useMe();
  const router = useRouter();
  const links = useLinks();
  const [open, setOpen] = useState<Open>(null);
  const close = () => setOpen(null);
  const { mailbox, customer } = of;
  const box = mailbox && !mailbox.deleted ? mailbox : null;
  const platform = me.tenant.kind === "platform";
  const manage = may(me, "abuse:manage");
  const above = !platform && (of.platform_only || blockedAbove(of.history));
  // A case without a mailbox is about the whole customer.
  const blocked = of.state === "blocked" && (box !== null || !mailbox);
  const allow = blocked && !above && (mailbox ? box?.password_changed : platform);
  const button = (what: Exclude<Open, null>, label: string, variant: ButtonLook["variant"] = "outline") => (
    <Button variant={variant} onClick={() => setOpen(what)}>{label}</Button>
  );
  const signs = signsInWords(of.signs);
  return (
    <>
      <DetailHeader
        name={mailbox?.address ?? `All mail of ${customer.name}`}
        back={back}
        status={<StatusBadge value={of.state} map={STATE} />}
        hint={KIND[of.kind][1]}
      >
        {manage && (
          <>
            {allow && button("allow", "Allow sending", "default")}
            {platform && mailbox && customer.reseller && of.kind === "sending" && of.state !== "closed" &&
              button("decide", of.platform_only ? "Let the reseller decide" : "Only the platform decides")}
            {of.state !== "closed" && box && !box.sending_blocked_at && button("block", "Block sending", "destructive")}
            {of.state !== "closed" && !blocked && button("close", "Close case")}
          </>
        )}
      </DetailHeader>

      <Now of={of} above={above} manage={manage} platform={platform} />

      <Card title="What was noticed">
        <div className="space-y-5 text-sm lg:[&>dl]:grid-cols-4">
          {signs.length > 0 ? (
            <ul className="list-disc space-y-1 pl-5 marker:text-muted-foreground">{signs.map((sign) => <li key={sign}>{sign}</li>)}</ul>
          ) : (
            <p>Nothing by the figures. A person blocked {mailbox ? "the mailbox" : "the customer"} and wrote the reason below.</p>
          )}
          <Facts items={[
            ["Mailbox", !mailbox ? "All of the customer" : mailbox.deleted ? `${mailbox.address} (destroyed)` : <LinkTo key="box" to="mailbox" id={mailbox.id}>{mailbox.address}</LinkTo>],
            ["Customer", (
              <span key="customer" className="inline-flex flex-wrap items-center gap-2">
                <LinkTo to="customer" id={customer.id}>{customer.name}</LinkTo>
                {customer.status !== "active" && <StatusBadge value={customer.status as keyof typeof TENANT_STATUS} map={TENANT_STATUS} />}
              </span>
            )],
            ["Severity", <StatusBadge key="severity" value={of.severity} map={SEVERITY} />],
            ["Opened", dateTime(of.opened_at)],
            of.closed_at && ["Closed", dateTime(of.closed_at)],
          ]} />
        </div>
      </Card>

      {mailbox && <Figures of={of} />}
      <History of={of} manage={manage} changed={changed} />

      {box && open === "block" && (
        <BlockSending box={box} direct={!customer.reseller} close={close} done={(opened) => {
          if (opened.id === of.id || !links.abuseCase) changed(opened);
          else router.push(links.abuseCase(opened.id));
        }} />
      )}
      {box && open === "allow" && <AllowSending box={box} close={close} done={reload} />}
      {!mailbox && open === "allow" && <AllowCustomerSending customer={customer} close={close} done={reload} />}
      {open === "close" && <CloseCase of={of} close={close} changed={changed} />}
      {open === "decide" && <Decide of={of} close={close} changed={changed} />}
    </>
  );
}

/** What has to happen next, and by whom. */
function Now({ of, above, manage, platform }: { of: AbuseCaseDetail; above: boolean; manage: boolean; platform: boolean }) {
  const { mailbox } = of;
  const note = (tone: ComponentProps<typeof Alert>["tone"], children: ReactNode) => <Alert tone={tone}>{children}</Alert>;
  if (of.state === "closed") return null;
  if (mailbox?.deleted) {
    return note("info", <p>This mailbox was destroyed, so the case can be closed. A new mailbox with the same address begins blocked.</p>);
  }
  if (of.state === "open") {
    return note(
      "warning",
      <p>
        Nothing is blocked yet. Ask the customer whether this mail is theirs. If it is not, or if you cannot reach anybody,{" "}
        {mailbox ? "block sending" : "suspend the customer or block single mailboxes"}. If all is well, close the case.
      </p>,
    );
  }
  if (!mailbox) {
    return note(
      "error",
      <p>
        No mailbox of this customer can send, and its forwarding addresses pass nothing on. Help the customer to set new passwords and to find
        out how somebody got the old ones.{" "}
        {platform ? "Then allow sending again." : "Then contact the platform, see “Support”: only the platform can allow sending again."}
      </p>,
    );
  }
  if (above) {
    return note(
      "error",
      <p>
        This mailbox cannot send. The platform has kept the decision for itself, for example because it is the third time within 30 days.
        {mailbox?.password_changed ? " It has a new password: now contact the platform, see “Support”." : " First a new password is needed, then contact the platform, see “Support”."}
      </p>,
    );
  }
  return note(
    "error",
    mailbox?.password_changed ? (
      <p>This mailbox cannot send. It has a new password since then{manage ? ", so you can allow it to send again" : ""}.</p>
    ) : (
      <p>
        This mailbox cannot send. Before it may, it needs a new password: the customer was told by email to set one, or you do it on{" "}
        <LinkTo to="mailbox" id={mailbox?.id}>the page of the mailbox</LinkTo>.
      </p>
    ),
  );
}

function Figures({ of }: { of: AbuseCaseDetail }) {
  const hours = everyHour(of.hours, 72);
  const values = (pick: (row: AbuseCaseDetail["hours"][number]) => number) => hours.map(([, row]) => (row ? pick(row) : 0));
  const failed = of.hours.reduce((sum, row) => sum + row.failed_sign_ins, 0);
  return (
    <Card title="The last three days">
      <div className="space-y-5 text-sm lg:[&>dl]:grid-cols-3">
        <Chart
          title="Recipients"
          unit="for each hour, and how many of them were refused"
          kind="bars"
          times={hours.map(([time]) => time)}
          lines={[
            { name: "Written to", values: values((row) => row.recipients) },
            { name: "Refused", values: values((row) => row.refused + row.unknown) },
          ]}
        />
        <Facts items={[
          ["Hours at a limit", String(of.hours.filter((row) => row.limit_reached).length)],
          ["Failed sign-ins", String(failed)],
          ["Networks of mail programs, the latest first", of.networks.length > 0 ? of.networks.join(", ") : "None"],
        ]} />
        <p className="text-muted-foreground">Sign-ins to the webmail are not among them.</p>
      </div>
    </Card>
  );
}

const QUIET = "bg-muted text-muted-foreground";
const EVENT: Record<string, readonly [icon: typeof Bot, look: string]> = {
  blocked: [Ban, "bg-destructive/10 text-destructive"],
  unblocked: [CircleCheck, "bg-success/10 text-success-foreground"],
  closed: [CircleCheck, "bg-success/10 text-success-foreground"],
  note: [MessageSquareText, QUIET],
};

function History({ of, manage, changed }: { of: AbuseCaseDetail; manage: boolean; changed: (data: AbuseCaseDetail) => void }) {
  return (
    <Card title="History">
      <div className="space-y-6">
        <ol className="text-sm">
          {of.history.map((event) => {
            const [Icon, look] = EVENT[event.kind] ?? [event.automatic ? Bot : UserRound, QUIET];
            return (
              <li key={event.id} className="group relative flex gap-4 pb-6 last:pb-0">
                <span className="absolute top-9 bottom-1 left-4 w-px bg-border group-last:hidden" aria-hidden />
                <span className={`grid size-8 shrink-0 place-items-center rounded-full ${look}`}>
                  <Icon className="size-4" aria-hidden />
                </span>
                <div className="min-w-0 flex-1 pt-1.5">
                  <div className="flex flex-wrap justify-between gap-x-6">
                    <p className="font-medium">{eventText(event)}</p>
                    <p className="text-muted-foreground tabular-nums">
                      {dateTime(event.at)}, {event.automatic ? "automatically" : (event.by ?? "the platform or somebody above you")}
                    </p>
                  </div>
                  {event.text && <p className="mt-1 max-w-prose break-words whitespace-pre-line">{event.text}</p>}
                  {event.kind !== "platform_only" && event.signs && (
                    <ul className="mt-1 max-w-prose space-y-0.5 text-muted-foreground">{signsInWords(event.signs).map((sign) => <li key={sign}>{sign}</li>)}</ul>
                  )}
                </div>
              </li>
            );
          })}
        </ol>
        {manage && <AddNote key={of.history.length} id={of.id} changed={changed} />}
      </div>
    </Card>
  );
}

function AddNote({ id, changed }: { id: string; changed: (data: AbuseCaseDetail) => void }) {
  const notify = useNotice();
  const { onSubmit, pending, fields, message } = useSubmit(async (data) => {
    changed(await api("patch", "/api/v1/abuse-cases/{id}", { path: { id }, body: { note: text(data, "note") } }));
    notify("The note was added.");
  });
  return (
    <form method="post" onSubmit={onSubmit} className="max-w-prose space-y-3 border-t pt-5">
      <TextArea label="New note" name="note" hint="Everybody who sees this case can read it. Customers cannot." error={fields.note} maxLength={2000} required />
      <ErrorAlert>{message}</ErrorAlert>
      {/* Not the main button of the page: that is what ends the block. */}
      <Button type="submit" variant="outline" aria-disabled={pending}>
        {pending && <Spinner />}
        Add note
      </Button>
    </form>
  );
}

type Change = { of: AbuseCaseDetail; close: () => void; changed: (data: AbuseCaseDetail) => void };

function CloseCase({ of, close, changed }: Change) {
  const notify = useNotice();
  return (
    <FormDialog title="Close this case?" submit="Close case" close={close} action={async (data) => {
      changed(await api("post", "/api/v1/abuse-cases/{id}/close", { path: { id: of.id }, body: { note: optional(data, "note") } }));
      notify("The case was closed.");
    }}>
      {(fields) => (
        <>
          <p>Do this when nothing more is to do. What was counted until now opens no new case; new signs do.</p>
          <TextArea label="What you found out (optional)" name="note" hint="For the history of the case." error={fields.note} maxLength={2000} />
        </>
      )}
    </FormDialog>
  );
}

function Decide({ of, close, changed }: Change) {
  const notify = useNotice();
  const back = of.platform_only;
  return (
    <FormDialog title={back ? "Let the reseller decide again?" : "Only the platform decides?"} submit={back ? "Let the reseller decide" : "Keep the decision"} close={close} action={async () => {
      changed(await api("patch", "/api/v1/abuse-cases/{id}", { path: { id: of.id }, body: { platform_only: !back } }));
      notify(back ? "The reseller can end the block now." : "Only the platform can end the block now.");
    }}>
      <p>
        {back
          ? "The reseller of this customer can then allow the mailbox to send again, as soon as it has a new password."
          : "The reseller of this customer can then no longer allow the mailbox to send again. It sees that the platform has kept the decision."}
      </p>
    </FormDialog>
  );
}

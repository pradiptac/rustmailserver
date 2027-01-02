"use client";

import { ChartPie } from "lucide-react";
import { useState } from "react";
import { ManageBilling } from "../../components/billing-elsewhere";
import { FormDialog } from "../../components/dialog";
import { optional } from "../../components/form";
import { useNotice } from "../../components/notice";
import { useMe } from "../../components/shell";
import { DataTable } from "../../components/table";
import { Badge, Card, Facts, gone, Loaded, PageHeader, Stat } from "../../components/ui";
import { api } from "../../lib/api";
import type { ResellerTotal, Share } from "../../lib/api-types";
import { bytes, date, number } from "../../lib/format";
import { LinkTo } from "../../lib/links";
import { may } from "../../lib/roles";
import { useApi, useList } from "../../lib/use-api";
import { Alert } from "../../ui/alert";
import { Button } from "../../ui/button";
import { Bar } from "../billing/my-subscription";
import { OldRecords } from "../billing/old-records";
import { AmountFields, amountsIn, both, leftOf } from "./amounts";
import { PlanSelect, usePlans } from "./plan-select";
import { ChangeShare, EndShare } from "./share";

/** The total of one reseller. `missing`: it has none, which is not an error. */
export function useTotal(reseller: string | null | undefined) {
  const me = useMe();
  const wanted = Boolean(reseller) && me.billing_elsewhere && may(me, "resellers:read");
  const found = useApi("/api/v1/resellers/{id}/total", wanted ? { path: { id: reseller ?? "" } } : null);
  const missing = gone(found.error);
  return { ...found, total: missing ? undefined : found.data, missing, error: missing ? undefined : found.error };
}

/** What a reseller can still give, for its dashboard. */
export function TotalStat() {
  const me = useMe();
  const { total, missing } = useTotal(me.tenant.id);
  if (!total && !missing) return null;
  const left = total && leftOf(total);
  return (
    <Stat
      label="Left of your total"
      icon={ChartPie}
      href="/total"
      tone={total?.blocked ? "error" : "default"}
      value={left ? number(left.mailboxes) : "–"}
      detail={!left ? "You have no total yet" : total.blocked ? "Blocked, not paid" : `mailboxes, and ${bytes(left.storage_bytes)}`}
    />
  );
}

/** The page of a reseller about its own total. */
export function OwnTotal() {
  const me = useMe();
  return (
    <>
      <PageHeader
        title="Total"
        hint={`How many mailboxes and how much storage you have for all customers${me.tenant.kind === "master" ? " and resellers" : ""}, and who has got what.`}
      >
        <ManageBilling me={me} />
      </PageHeader>
      <TotalOf reseller={me.tenant.id ?? ""} own />
      <OldRecords />
    </>
  );
}

/** The total of one reseller with its parts: for itself, for the master above it and for the platform. */
export function TotalOf({ reseller, name, own, closed }: { reseller: string; name?: string; own?: boolean; closed?: boolean }) {
  const me = useMe();
  const notify = useNotice();
  const found = useTotal(reseller);
  const shares = useList("/api/v1/resellers/{id}/shares", may(me, "customers:read") ? {} : null, { path: { id: reseller } });
  const [open, setOpen] = useState<"set" | "end" | { change: Share } | { end: Share } | null>(null);
  const platform = me.tenant.kind === "platform";
  const sets = !own && !closed && may(me, platform ? "plans:assign" : "resellers:manage");
  const { total, missing } = found;
  const dialog = {
    close: () => setOpen(null),
    done: async (said: string) => {
      await Promise.all([found.reload(), shares.reload()]);
      notify(said);
    },
  };
  const who = own ? "you" : (name ?? "this reseller");
  if (!total && !missing) return <Loaded from={{ ...found, data: undefined }}>{() => null}</Loaded>;
  if (!total) {
    return (
      <>
        <Alert tone="info" action={sets && <Button size="sm" onClick={() => setOpen("set")}>Give a total</Button>}>
          <p className="font-medium">{own ? "You have no total yet." : `${name ?? "This reseller"} has no total yet.`}</p>
          <p>
            {own
              ? "A total is the number of mailboxes and the storage that you can divide among your customers. You get it from whoever sells to you."
              : "A total is the number of mailboxes and the storage that a reseller can divide among its customers. Without one it can give them nothing."}
          </p>
        </Alert>
        {open === "set" && <SetTotal reseller={reseller} name={name ?? ""} {...dialog} />}
      </>
    );
  }
  const left = leftOf(total);
  return (
    <>
      {total.blocked && (
        <Alert tone="error">
          <p className="font-medium">{own ? "Your total is" : `The total of ${name} is`} not paid, so it is blocked.</p>
          <p>
            {own ? "You cannot" : "It cannot"} give anything more away: no new shares and no larger ones. Everything else goes on: customers
            keep what they have, their mail works, and shares can be made smaller or taken back.
          </p>
          {own && <p>It is open again as soon as it is paid{me.selling_portal_url ? " in the portal where you buy" : ". Ask your provider"}.</p>}
        </Alert>
      )}
      <Card
        title={own ? "Your total" : "Total"}
        action={sets && (
          <span className="flex flex-wrap gap-2">
            <Button variant="outline" onClick={() => setOpen("set")}>Change the total</Button>
            <Button variant="destructive" onClick={() => setOpen("end")}>End the total</Button>
          </span>
        )}
      >
        <div className="space-y-6">
          <div className="grid gap-x-10 gap-y-6 md:grid-cols-2">
            <Bar label="Mailboxes given away" used={total.given.mailboxes} limit={total.mailboxes} note={`${number(left.mailboxes)} left.`} />
            <Bar label="Storage given away" used={total.given.storage_bytes} limit={total.storage_bytes} show={bytes} note={`${bytes(left.storage_bytes)} left.`} />
          </div>
          <Facts
            items={[
              ["Plan of every customer", total.plan.name],
              ["Status", <Badge key="status" tone={total.blocked ? "error" : "success"}>{total.blocked ? "Blocked, not paid" : "Active"}</Badge>],
              ["Since", date(total.since)],
            ]}
          />
          <p className="max-w-prose text-sm text-muted-foreground">
            What counts is what {who} gave away, not what is used of it. The plan says how large one mailbox may be, how many domains and aliases a customer may have, and so on.
          </p>
        </div>
      </Card>
      {may(me, "customers:read") && (
        <section className="space-y-4">
          <h2 className="text-lg font-semibold tracking-tight">Who has got what</h2>
          <DataTable
            list={shares}
            label="Shares"
            empty={own ? "You have given nothing away yet. Open a customer and give it a share." : "Nothing was given away yet."}
            columns={[
              {
                header: "Name",
                cell: (row) => (
                  <>
                    <LinkTo to={row.kind} id={row.id}>{row.name}</LinkTo>
                    <span className="block text-sm font-normal text-muted-foreground">{row.kind === "reseller" ? "Reseller" : "Customer"}</span>
                  </>
                ),
              },
              { header: "Mailboxes", right: true, cell: (row) => <Part given={number(row.mailboxes)} used={number(row.use.mailboxes)} kind={row.kind} /> },
              { header: "Storage", right: true, cell: (row) => <Part given={bytes(row.storage_bytes)} used={bytes(row.use.storage_bytes)} kind={row.kind} /> },
              {
                header: "Actions",
                actions: true,
                cell: (row) => !closed && may(me, row.kind === "customer" ? "customers:manage" : platform ? "plans:assign" : "resellers:manage") && (
                  <span className="flex flex-wrap justify-end gap-1">
                    <Button variant="outline" size="sm" onClick={() => setOpen({ change: row })}>Change<span className="sr-only"> what {row.name} has</span></Button>
                    <Button variant="ghost" size="sm" onClick={() => setOpen({ end: row })}>Take back<span className="sr-only"> what {row.name} has</span></Button>
                  </span>
                ),
              },
            ]}
          />
        </section>
      )}
      {open === "set" && <SetTotal reseller={reseller} name={name ?? ""} total={total} {...dialog} />}
      {open === "end" && <EndTotal reseller={reseller} name={name ?? ""} total={total} {...dialog} />}
      {open && typeof open === "object" && "change" in open && (open.change.kind === "customer"
        ? <ChangeShare customer={open.change} start={open.change} least={open.change.use} total={total} {...dialog} />
        : <SetPart part={open.change} parent={total} {...dialog} />)}
      {open && typeof open === "object" && "end" in open && (open.end.kind === "customer"
        ? <EndShare customer={open.end} {...dialog} />
        : <EndTotal reseller={open.end.id} name={open.end.name} {...dialog} />)}
    </>
  );
}

const Part = ({ given, used, kind }: { given: string; used: string; kind: Share["kind"] }) => (
  <>
    {given}
    <span className="block text-sm text-muted-foreground">{used} {kind === "customer" ? "in use" : "given on"}</span>
  </>
);

type Dialog = { close: () => void; done: (said: string) => Promise<unknown> };

/** A reseller below: its own total has the plan, which the row does not have. */
function SetPart({ part, parent, ...dialog }: Dialog & { part: Share; parent: ResellerTotal }) {
  const { total, missing, error, reload } = useTotal(part.id);
  if (!total && !missing && !error) return null;
  return error ? <FormDialog title={part.name} submit="Try again" close={dialog.close} action={async () => { await reload(); return false; }}><p>The total of {part.name} could not be read.</p></FormDialog>
    : <SetTotal reseller={part.id} name={part.name} total={total ?? undefined} parent={parent} {...dialog} />;
}

/** Gives a reseller its total, or changes it. A master takes it out of its own. */
function SetTotal({ reseller, name, total, parent, close, done }: Dialog & { reseller: string; name: string; total?: ResellerTotal; parent?: ResellerTotal }) {
  const me = useMe();
  const platform = me.tenant.kind === "platform";
  const own = useTotal(platform || parent ? null : me.tenant.id);
  const above = parent ?? own.total;
  const left = above && leftOf(above);
  return (
    <FormDialog title={total ? `Change the total of ${name}` : `Give ${name} a total`} submit={total ? "Save the total" : "Give the total"} close={close} action={async (data) => {
      const body = { ...amountsIn(data, total), plan: optional(data, "plan") };
      await api("put", "/api/v1/resellers/{id}/total", { path: { id: reseller }, body });
      await done(total ? `The total of ${name} was changed.` : `${name} can now give shares to its customers.`);
    }}>
      {(fields) => (
        <>
          <p>{name} divides this among its customers. It counts at once, and what was given away stays.{!platform && " It is taken out of your own total."}</p>
          {platform ? (
            <PlanOfTotal start={total?.plan} error={fields.plan} />
          ) : (
            above && <p className="text-muted-foreground">The plan is that of your own total: {total?.plan.name ?? above.plan.name}.</p>
          )}
          {platform && total && <p className="text-muted-foreground">Another plan changes all its customers at once. It is refused if one of them uses more than the plan allows.</p>}
          <AmountFields
            fields={fields}
            start={total}
            least={total?.given}
            most={left && { mailboxes: left.mailboxes + (total?.mailboxes ?? 0), storage_bytes: left.storage_bytes + (total?.storage_bytes ?? 0) }}
          />
        </>
      )}
    </FormDialog>
  );
}

function PlanOfTotal(props: { start?: ResellerTotal["plan"]; error?: string }) {
  return <PlanSelect list={usePlans()} {...props} />;
}

function EndTotal({ reseller, name, total, close, done }: Dialog & { reseller: string; name: string; total?: ResellerTotal }) {
  const given = total && (total.given.mailboxes > 0 || total.given.storage_bytes > 0);
  return (
    <FormDialog title={`End the total of ${name}?`} submit="End the total" danger close={close} action={async () => {
      await api("delete", "/api/v1/resellers/{id}/total", { path: { id: reseller } });
      await done(`${name} has no total any more.`);
    }}>
      <p>{name} can then give its customers nothing. This is possible only while nothing of it is given away.</p>
      {given && <Alert tone="warning">{both(total.given)} are given away at the moment. They have to be taken back first, or this is refused.</Alert>}
    </FormDialog>
  );
}

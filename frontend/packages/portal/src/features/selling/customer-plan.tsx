"use client";

import { useState } from "react";
import { FormDialog } from "../../components/dialog";
import { Field, text } from "../../components/form";
import { useNotice } from "../../components/notice";
import { useMe } from "../../components/shell";
import { Badge, Card, Facts, gone, Loaded } from "../../components/ui";
import { api } from "../../lib/api";
import type { Customer, GivenPlan } from "../../lib/api-types";
import { bytes, date, number } from "../../lib/format";
import { LinkTo } from "../../lib/links";
import { may } from "../../lib/roles";
import { useApi } from "../../lib/use-api";
import { Alert } from "../../ui/alert";
import { Button } from "../../ui/button";
import { Bar } from "../billing/my-subscription";
import { wrong } from "../billing/parts";
import { inGigabytes } from "../mail/parts";
import { PlanSelect, usePlans } from "./plan-select";
import { ChangeShare, EndShare } from "./share";
import { useTotal } from "./total";

/** Of the whole company. Empty: only each mailbox has a limit. `before` stays exact if nobody changed it. */
function companyStorage(data: FormData, before?: number | null) {
  const typed = text(data, "storage_gb").trim();
  if (!typed) return null;
  if (before != null && typed === inGigabytes(before)) return before;
  const size = Number(typed);
  if (!Number.isFinite(size) || size <= 0) throw wrong("storage_bytes", "Enter a size in GB, such as 50, or leave it empty.");
  return Math.round(size * 1024 ** 3);
}
/** The body of `PUT /customers/{id}/plan` from `PlanFields`, or null if no plan was chosen. */
export function planIn(data: FormData, before?: GivenPlan) {
  const plan = text(data, "plan");
  if (!plan) return null;
  const extra = Number(text(data, "extra_mailboxes") || 0);
  if (!Number.isInteger(extra) || extra < 0) throw wrong("extra_mailboxes", "Enter a whole number, or leave it empty.");
  return { plan, extra_mailboxes: extra, storage_bytes: companyStorage(data, before?.storage_bytes) };
}

export function PlanFields({ fields, start, none }: { fields: Record<string, string>; start?: GivenPlan; none?: string }) {
  const list = usePlans();
  const included = list.rows.find(({ id }) => id === start?.plan.id)?.mailboxes;
  // The answer has only the sum, and an empty field would take the extra ones away.
  const extra = start && included !== undefined ? Math.max(start.mailboxes - included, 0) : 0;
  return (
    <>
      <PlanSelect list={list} start={start?.plan} error={fields.plan} none={none} />
      {(!start || included !== undefined) && <div className="grid gap-4 sm:grid-cols-2">
        <Field label="Extra mailboxes (optional)" name="extra_mailboxes" type="number" min={0} max={10_000} step={1} inputMode="numeric" defaultValue={extra || ""} hint="Beyond those in the plan." error={fields.extra_mailboxes ?? fields.mailboxes} autoComplete="off" />
        <Field label="Storage in GB (optional)" name="storage_gb" type="number" min="0.01" step="0.01" inputMode="decimal" defaultValue={start?.storage_bytes != null ? inGigabytes(start.storage_bytes) : ""} hint="Of all mailboxes together. Empty: only each mailbox has a limit." error={fields.storage ?? fields.storage_bytes} autoComplete="off" />
      </div>}
    </>
  );
}

/** The plan of one customer if another portal sells, with what its seller and the platform can do. */
export function CustomerPlan({ customer, changed }: { customer: Customer; changed: () => unknown }) {
  const me = useMe();
  const notify = useNotice();
  const path = { id: customer.id };
  const found = useApi("/api/v1/customers/{id}/plan", { path });
  const [open, setOpen] = useState<"plan" | "end-plan" | "share" | "end-share" | null>(null);
  const total = useTotal(open === "share" ? customer.reseller : null);
  const none = gone(found.error);
  const plan = none ? undefined : (found.data ?? undefined);
  const live = customer.status !== "closed" && !me.opened;
  const assigns = live && may(me, "plans:assign");
  // Whoever has a plan right from the platform has no share of anybody.
  const shares = live && Boolean(customer.reseller) && may(me, "customers:manage") && plan?.from !== "platform";
  const dialog = {
    close: () => setOpen(null),
    done: async (said: string) => {
      await Promise.all([found.reload(), changed()]);
      notify(said);
    },
  };
  const seller = customer.reseller === me.tenant.id ? "you" : (customer.reseller_name ?? "its reseller");
  return (
    <Card
      title="Plan"
      action={(plan || none) && (
        <span className="flex flex-wrap gap-2">
          {shares && <Button variant={plan ? "outline" : "default"} size="sm" onClick={() => setOpen("share")}>{plan ? "Change the share" : "Give a share"}</Button>}
          {shares && plan && <Button variant="destructive" size="sm" onClick={() => setOpen("end-share")}>Take the share back</Button>}
          {assigns && <Button variant={plan || shares ? "outline" : "default"} size="sm" onClick={() => setOpen("plan")}>{plan?.from === "platform" ? "Change the plan" : "Give a plan"}</Button>}
          {assigns && plan?.from === "platform" && <Button variant="destructive" size="sm" onClick={() => setOpen("end-plan")}>End the plan</Button>}
        </span>
      )}
    >
      {plan ? (
        <div className="space-y-6">
          <Facts
            items={[
              ["Plan", plan.plan.name],
              ["Given by", plan.from === "platform" ? "The platform" : plan.reseller === me.tenant.id ? "You, out of your total" : <LinkTo key="reseller" to="reseller" id={plan.reseller}>{customer.reseller_name ?? "Its reseller"}</LinkTo>],
              ["Status", <Badge key="status" tone={plan.blocked ? "error" : "success"}>{plan.blocked ? "Blocked, not paid" : "Active"}</Badge>],
              ["Since", date(plan.since)],
            ]}
          />
          <div className="grid gap-x-10 gap-y-6 md:grid-cols-2">
            <Bar label="Mailboxes" used={plan.use.mailboxes} limit={plan.mailboxes} note="Deleted ones count for as long as they can be restored." />
            {plan.storage_bytes != null ? (
              <Bar label="Storage of the company" used={plan.use.storage_bytes} limit={plan.storage_bytes} show={bytes} note="What counts is the size that each mailbox may have, not what is in it." />
            ) : (
              <p className="text-sm">
                <span className="font-medium">Storage of the company</span>
                <span className="mt-1.5 block">No limit for all together. The mailboxes may hold {bytes(plan.use.storage_bytes)}.</span>
              </p>
            )}
          </div>
          <p className="text-sm text-muted-foreground">{number(plan.use.domains)} {plan.use.domains === 1 ? "domain counts" : "domains count"} towards the plan.</p>
          {plan.from === "platform" && !assigns && live && may(me, "customers:manage") && (
            <p className="text-sm text-muted-foreground">The platform gave this plan itself, so it is not taken out of a total. Only the platform can change it.</p>
          )}
        </div>
      ) : none ? (
        <div className="space-y-2 text-sm">
          <p className="font-medium">{customer.plan_name ? `${customer.plan_name}, ordered here before.` : "This customer has no plan yet."}</p>
          <p className="max-w-prose text-muted-foreground">
            {customer.plan_name
              ? "It goes on without an end until the customer gets a plan in the new way."
              : `Without one it cannot create mailboxes, and nobody there can send. ${customer.reseller ? `A share comes out of the total of ${seller === "you" ? "yours" : seller}.` : "It is given by your other portal, or here."}`}
          </p>
        </div>
      ) : (
        <Loaded from={found}>{() => null}</Loaded>
      )}
      {open === "plan" && (
        <FormDialog title={plan?.from === "platform" ? `Change the plan of ${customer.name}` : `Give ${customer.name} a plan`} submit={plan?.from === "platform" ? "Change the plan" : "Give the plan"} close={dialog.close} action={async (data) => {
          const body = planIn(data, plan);
          if (!body) throw wrong("plan", "Choose a plan.");
          await api("put", "/api/v1/customers/{id}/plan", { path, body });
          await dialog.done(`The plan of ${customer.name} was saved.`);
        }}>
          {(fields) => (
            <>
              <p>It counts at once. Your other portal should do this, so that both say the same. Do it here only if that is not possible.</p>
              {plan?.from === "reseller" && <Alert tone="warning">This takes the place of the share that {customer.reseller_name ?? "the reseller"} gave. The reseller cannot change the plan then.</Alert>}
              <PlanFields fields={fields} start={plan?.from === "platform" ? plan : undefined} />
            </>
          )}
        </FormDialog>
      )}
      {open === "end-plan" && (
        <FormDialog title={`End the plan of ${customer.name}?`} submit="End the plan" danger close={dialog.close} action={async () => {
          await api("delete", "/api/v1/customers/{id}/plan", { path });
          await dialog.done(`${customer.name} has no plan any more.`);
        }}>
          <ul className="list-disc space-y-1 pl-5">
            <li>Nobody of the customer can open or send mail from then on. New mail still arrives and is kept.</li>
            <li>Nothing is deleted. Give it a plan again, and everything works as before.</li>
          </ul>
        </FormDialog>
      )}
      {open === "share" && <ChangeShare customer={customer} start={plan && { mailboxes: plan.mailboxes, storage_bytes: plan.storage_bytes ?? 0 }} least={plan?.use} total={total.total} loading={!total.total && !total.missing && !total.error && may(me, "resellers:read")} {...dialog} />}
      {open === "end-share" && <EndShare customer={customer} {...dialog} />}
    </Card>
  );
}

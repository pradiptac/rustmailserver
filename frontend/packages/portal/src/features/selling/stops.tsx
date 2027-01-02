"use client";

import { useState } from "react";
import { FormDialog } from "../../components/dialog";
import { useNotice } from "../../components/notice";
import { useMe } from "../../components/shell";
import { Badge, Card, ShortList } from "../../components/ui";
import { api } from "../../lib/api";
import type { Customer, Reseller } from "../../lib/api-types";
import { date } from "../../lib/format";
import { may } from "../../lib/roles";
import { Button } from "../../ui/button";
import { REASONS } from "../mail/states";

type Of = { kind: "customer"; data: Customer } | { kind: "reseller"; data: Reseller };

const no = <Badge>No</Badge>;
const since = (day: string) => <Badge tone="error">Since {date(day)}</Badge>;

/**
 * What stops a customer or reseller, if another portal sells. Three things that have nothing to do
 * with each other: whoever pays is not freed from a block for abuse, and the other way round.
 */
export function Stops({ of, changed }: { of: Of; changed: () => Promise<unknown> }) {
  const me = useMe();
  const notify = useNotice();
  const [open, setOpen] = useState<"block" | "free" | null>(null);
  const { kind, data } = of;
  const blocked = data.billing_blocked_at;
  const act = may(me, "plans:assign") && data.status !== "closed";
  const path = { id: data.id };
  const done = async (said: string) => {
    await changed();
    notify(said);
  };
  if (data.status === "closed") return null;
  return (
    <Card title="Is anything stopped?" hint="Each of these is set and ended by itself. Ending one does not end another." flush>
      <ShortList
        empty=""
        items={[
          {
            key: "unpaid",
            title: <span className="font-medium">Not paid</span>,
            hint: kind === "customer"
              ? "Nobody can open or send mail, and nothing can be added. New mail is kept. Ends when it is paid."
              : "Nothing more of the total can be given away. Its customers go on. Ends when it is paid.",
            state: (
              <span className="flex flex-wrap items-center gap-2">
                {blocked ? since(blocked) : no}
                {act && (
                  <Button size="sm" variant={blocked ? "default" : "outline"} onClick={() => setOpen(blocked ? "free" : "block")}>
                    {blocked ? "It is paid" : "Block for not paying"}
                  </Button>
                )}
              </span>
            ),
          },
          {
            key: "suspended",
            title: <span className="font-medium">Suspended by a person</span>,
            hint: kind === "customer" ? "For another reason than a bill. See “Suspend” above." : "Its people cannot sign in. See “Suspend” above.",
            state: data.status === "suspended" ? <Badge tone="error">{data.suspension_reason ? REASONS[data.suspension_reason] : "Yes"}</Badge> : no,
          },
          ...(of.kind === "customer"
            ? [{
                key: "abuse",
                title: <span className="font-medium">Sending stopped for abuse</span>,
                hint: "Somebody else seems to use its mailboxes. Paying does not end this.",
                state: of.data.sending_blocked_at ? since(of.data.sending_blocked_at) : no,
              }]
            : []),
        ]}
      />
      {open === "block" && (
        <FormDialog title={`Block ${data.name} for not paying?`} submit="Block for not paying" danger close={() => setOpen(null)} action={async () => {
          await (kind === "customer" ? api("put", "/api/v1/customers/{id}/billing-block", { path }) : api("put", "/api/v1/resellers/{id}/billing-block", { path }));
          await done(`${data.name} is blocked until it has paid.`);
        }}>
          {kind === "customer" ? (
            <ul className="list-disc space-y-1 pl-5">
              <li>Nobody of the customer can open or send mail, and nothing new can be created.</li>
              <li>New mail still arrives and is kept. Nothing is deleted.</li>
              <li>Its people can still sign in to the portal and see why.</li>
            </ul>
          ) : (
            <ul className="list-disc space-y-1 pl-5">
              <li>It can give no new shares and no larger ones.</li>
              <li>Its customers keep what they have, and their mail goes on.</li>
              <li>To stop a customer, block that customer.</li>
            </ul>
          )}
          <p>Your other portal usually does this by itself. Do it here only if that is not possible.</p>
        </FormDialog>
      )}
      {open === "free" && (
        <FormDialog title={`Has ${data.name} paid?`} submit="End the block" close={() => setOpen(null)} action={async () => {
          await (kind === "customer" ? api("delete", "/api/v1/customers/{id}/billing-block", { path }) : api("delete", "/api/v1/resellers/{id}/billing-block", { path }));
          await done(`The block of ${data.name} has ended.`);
        }}>
          <p>{kind === "customer" ? "Mail works again within a minute, unless the customer is also suspended or stopped for abuse." : "It can give shares to its customers again."}</p>
        </FormDialog>
      )}
    </Card>
  );
}

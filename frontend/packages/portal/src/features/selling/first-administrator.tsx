"use client";

import { useState } from "react";
import { FormDialog } from "../../components/dialog";
import { Field, optional, text } from "../../components/form";
import { useNotice } from "../../components/notice";
import { useMe } from "../../components/shell";
import { api } from "../../lib/api";
import { may } from "../../lib/roles";
import { useList } from "../../lib/use-api";
import { Alert } from "../../ui/alert";
import { Button } from "../../ui/button";
import { scopeQuery, type Scope } from "../tenants/labels";

/** On the page of a customer or reseller that nobody administers yet: the first invitation. */
export function FirstAdministrator({ of, name }: { of: Scope; name: string }) {
  const me = useMe();
  const notify = useNotice();
  const [open, setOpen] = useState(false);
  const allowed = me.billing_elsewhere && may(me, "plans:assign", "users:read");
  const people = useList("/api/v1/users", allowed ? { ...scopeQuery(of), limit: 50 } : null);
  const admins = people.rows.filter(({ role }) => !role.endsWith("_STAFF"));
  if (!allowed || people.loading || people.error || admins.some(({ status }) => status !== "invited")) return null;
  const [waiting] = admins;
  return (
    <Alert tone="info" action={<Button size="sm" variant={waiting ? "outline" : "default"} onClick={() => setOpen(true)}>{waiting ? "Invite again" : "Invite the first administrator"}</Button>}>
      <p className="font-medium">{waiting ? `${waiting.email} was invited and has not accepted yet.` : `Nobody administers ${name} yet.`}</p>
      <p>{waiting ? "You can send a new link, or invite somebody else in this person’s place." : "The first administrator gets an email with a link to choose a password, and can then invite colleagues."}</p>
      {open && (
        <FormDialog title={`First administrator of ${name}`} submit="Send invitation" close={() => setOpen(false)} action={async (data) => {
          const body = { email: text(data, "email").trim(), display_name: optional(data, "display_name") };
          const user = of.kind === "customer"
            ? await api("post", "/api/v1/customers/{id}/first-administrator", { path: { id: of.id }, body })
            : await api("post", "/api/v1/resellers/{id}/first-administrator", { path: { id: of.id }, body });
          notify(`${user.email} gets an email with a link to choose a password.`);
          await people.reload();
        }}>
          {(fields) => (
            <>
              <Field label="Email" name="email" type="email" defaultValue={waiting?.email} hint={waiting ? "The same address gets a new link. With another one, the first invitation stops working." : "The address to sign in with."} error={fields.email} maxLength={254} autoComplete="off" required />
              <Field label="Name (optional)" name="display_name" defaultValue={waiting?.display_name} error={fields.display_name} maxLength={100} autoComplete="off" />
            </>
          )}
        </FormDialog>
      )}
    </Alert>
  );
}

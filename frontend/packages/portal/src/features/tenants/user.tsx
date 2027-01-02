"use client";

import { useRouter } from "next/navigation";
import { useState } from "react";
import { FormDialog } from "../../components/dialog";
import { Checkbox, ErrorAlert, Field, Select, SubmitButton, text, useSubmit } from "../../components/form";
import { useNotice } from "../../components/notice";
import { useMe } from "../../components/shell";
import { Tabs } from "../../components/tabs";
import { Badge, Card, DetailHeader, DetailPage, gone, Loaded, StatusBadge } from "../../components/ui";
import { api } from "../../lib/api";
import type { Permission, Role, User } from "../../lib/api-types";
import { date, dateTime } from "../../lib/format";
import { LinkTo, useLinks } from "../../lib/links";
import { may, outranks, ROLES } from "../../lib/roles";
import { useApi } from "../../lib/use-api";
import { Alert } from "../../ui/alert";
import { Button, type ButtonLook } from "../../ui/button";
import { ApiKeys } from "../security/api-keys";
import { AuditLog } from "../security/audit-log";
import { USER_STATUS } from "./labels";
import { Overview } from "./overview";
import { permissionText } from "./permissions";
import { roleHint } from "./staff";

type Action = "rename" | "role" | "block" | "restore" | "again" | "cancel" | "mfa" | "sessions";

function UserDialog({ open, user, close, done }: { open: Action; user: User; close: () => void; done: () => unknown }) {
  const notify = useNotice();
  const router = useRouter();
  const links = useLinks();
  const where = { path: { id: user.id } };
  const name = user.display_name;
  /** Says it, then shows the new state. */
  const run = (action: () => Promise<unknown>, message: string) => async () => {
    await action();
    await done();
    notify(message);
  };
  const common = { close };
  switch (open) {
    case "rename":
      return (
        <FormDialog {...common} title={`Change the name of ${name}`} submit="Save name" action={(data) =>
          run(() => api("patch", "/api/v1/users/{id}", { ...where, body: { display_name: text(data, "display_name") } }), "The name was changed.")()
        }>
          {(fields) => <Field label="Name" name="display_name" defaultValue={name} error={fields.display_name} maxLength={100} autoComplete="off" required />}
        </FormDialog>
      );
    case "role":
      return <ChangeRole user={user} close={close} done={done} />;
    case "block":
      return (
        <FormDialog {...common} title={`Block ${name}?`} submit="Block user" danger action={run(() => api("post", "/api/v1/users/{id}/block", where), `${name} is blocked.`)}>
          <p>{user.email} is signed out at once and cannot sign in again. API keys of this person stop working for good. You can lift the block later.</p>
        </FormDialog>
      );
    case "restore":
      return (
        <FormDialog {...common} title={`Lift the block of ${name}?`} submit="Lift block" action={run(() => api("post", "/api/v1/users/{id}/restore", where), `${name} can sign in again.`)}>
          <p>{user.email} can sign in again. Open invitations and API keys stay invalid.</p>
        </FormDialog>
      );
    case "again":
      return (
        <FormDialog {...common} title={`Invite ${name} again?`} submit="Send invitation" action={run(() => api("post", "/api/v1/users/{id}/invitation", where), `A new invitation is on its way to ${user.email}.`)}>
          <p>{user.email} gets a new link. The old one stops working.</p>
        </FormDialog>
      );
    case "cancel":
      return (
        <FormDialog {...common} title={`Cancel the invitation of ${name}?`} submit="Cancel invitation" cancel="Keep it" danger action={async () => {
          await api("delete", "/api/v1/users/{id}", where);
          notify(`The invitation of ${user.email} was cancelled.`);
          router.replace(links.users ?? "/");
        }}>
          <p>The link in the email stops working, and {user.email} is removed. You can invite the address again.</p>
        </FormDialog>
      );
    case "mfa":
      return (
        <FormDialog {...common} title={`Reset two-step sign-in of ${name}?`} submit="Reset" danger action={run(() => api("post", "/api/v1/users/{id}/mfa/reset", where), "Two-step sign-in was reset.")}>
          <p>Do this only if you are sure who is asking, for example after a call back: until it is set up again, the password alone protects the account.</p>
          <p>All sessions end, API keys are revoked, and {user.email} is told by email.</p>
        </FormDialog>
      );
    case "sessions":
      return (
        <FormDialog {...common} title={`Sign ${name} out everywhere?`} submit="End all sessions" action={async () => {
          const { ended } = await api("delete", "/api/v1/users/{id}/sessions", where);
          notify(ended === 1 ? "One session was ended." : `${ended} sessions were ended.`);
        }}>
          <p>{user.email} has to sign in again on every device.</p>
        </FormDialog>
      );
  }
}

function ChangeRole({ user, close, done }: { user: User; close: () => void; done: () => unknown }) {
  const me = useMe();
  const notify = useNotice();
  const { kind, id } = user.tenant;
  const query = kind === "customer" ? { customer: id ?? undefined } : kind === "platform" ? {} : { reseller: id ?? undefined };
  const roles = useApi("/api/v1/roles", { query });
  const [role, setRole] = useState<Role>(user.role);
  return (
    <FormDialog title={`Change the role of ${user.display_name}`} submit="Change role" close={close} action={async () => {
      if (role !== user.role) {
        await api("put", "/api/v1/users/{id}/role", { path: { id: user.id }, body: { role } });
        await done();
        notify(`${user.display_name} is now ${ROLES[role]}.`);
      }
    }}>
      {(fields) => (
        <Loaded from={roles}>
          {(all) => (
            <>
              <Select label="Role" value={role} error={fields.role} hint={roleHint(role, me)} onChange={(event) => setRole(event.target.value as Role)}>
                {all.map((entry) => <option key={entry.role} value={entry.role}>{ROLES[entry.role]}</option>)}
              </Select>
              <p>All sessions of this person end, and permissions given one by one are removed.</p>
            </>
          )}
        </Loaded>
      )}
    </FormDialog>
  );
}

/** What a member of staff may do besides the role. */
function Permissions({ user, done }: { user: User; done: () => unknown }) {
  const me = useMe();
  const permissions = useApi("/api/v1/users/{id}/permissions", { path: { id: user.id } });
  return (
    <Loaded from={permissions}>
      {({ granted, grantable }) =>
        grantable.length === 0 && granted.length === 0 ? null : (
          <Card title="Permissions" hint={grantable.length > 0 ? roleHint(user.role, me) : "Besides what the role includes, this person may:"}>
            {grantable.length === 0 ? (
              <ul className="list-disc space-y-1 pl-5 text-sm">
                {granted.map((permission) => <li key={permission}>{permissionText(permission, me)}</li>)}
              </ul>
            ) : (
              <PermissionForm key={granted.join()} user={user} granted={granted} grantable={grantable} done={async () => { await permissions.reload(); await done(); }} />
            )}
          </Card>
        )
      }
    </Loaded>
  );
}

function PermissionForm({ user, granted, grantable, done }: {
  user: User;
  granted: Permission[];
  grantable: Permission[];
  done: () => unknown;
}) {
  const me = useMe();
  const notify = useNotice();
  const { onSubmit, pending, message, fields } = useSubmit(async (data) => {
    const chosen = grantable.filter((permission) => data.has(permission));
    await api("put", "/api/v1/users/{id}/permissions", { path: { id: user.id }, body: { permissions: chosen } });
    await done();
    notify("The permissions were changed. They apply at once.");
  });
  return (
    <form method="post" onSubmit={onSubmit} className="space-y-4">
      <ErrorAlert>{message ?? fields.permissions}</ErrorAlert>
      <fieldset className="grid min-w-0 gap-x-8 gap-y-3 sm:grid-cols-2">
        <legend className="mb-3 max-w-full text-sm font-medium break-words">{user.display_name} may also</legend>
        {grantable.map((permission) => (
          <Checkbox key={permission} name={permission} label={permissionText(permission, me)} defaultChecked={granted.includes(permission)} />
        ))}
      </fieldset>
      <p className="text-sm text-muted-foreground">Whoever has at least one of them needs two-step sign-in.</p>
      <SubmitButton pending={pending} small>Save permissions</SubmitButton>
    </form>
  );
}

export function UserDetails({ id }: { id: string }) {
  const me = useMe();
  const links = useLinks();
  const user = useApi("/api/v1/users/{id}", { path: { id } });
  const [open, setOpen] = useState<Action | null>(null);
  const back = links.users ? { href: links.users, label: "Staff" } : undefined;
  if (!user.data || gone(user.error)) return <DetailPage kind="Person" back={back} from={user}>{() => null}</DetailPage>;
  const data = user.data;
  const above = outranks(me, data);
  const manage = above && may(me, "users:manage");
  const support = above && may(me, "users:support") && data.status !== "invited";
  const button = (action: Action, label: string, variant: ButtonLook["variant"] = "outline") => (
    <Button variant={variant} onClick={() => setOpen(action)}>{label}</Button>
  );
  const keys = manage && may(me, "api-keys:manage") && data.status !== "invited";
  const history = may(me, "audit:read") && data.status !== "invited";
  return (
    <>
      <DetailHeader name={data.display_name} back={back}>
        {manage && (
          <>
            {button("rename", "Change name")}
            {data.status !== "blocked" && button("role", "Change role")}
            {data.status === "invited" && button("again", "Invite again", "default")}
            {data.status === "invited" && button("cancel", "Cancel invitation", "destructive")}
          </>
        )}
        {support && data.status === "active" && button("sessions", "End sessions")}
        {support && data.mfa_enabled && button("mfa", "Reset two-step sign-in")}
        {manage && data.status === "active" && button("block", "Block", "destructive")}
        {manage && data.status === "blocked" && button("restore", "Lift block", "default")}
      </DetailHeader>
      <Loaded from={user}>{() => null}</Loaded>
      <Overview items={[
          ["Status", <StatusBadge key="status" value={data.status} map={USER_STATUS} />],
          ["Role", ROLES[data.role]],
          ["Email", <span key="email" className="break-all">{data.email}</span>],
          ["Belongs to", (
            <LinkTo key="tenant" to={data.tenant.kind === "customer" ? "customer" : "reseller"} id={data.tenant.id}>
              {data.tenant_name ?? "Platform"}
            </LinkTo>
          )],
          ["Two-step sign-in", data.mfa_enabled ? <Badge key="mfa" tone="success">On</Badge> : <Badge key="mfa">Off</Badge>],
          ["Last sign-in", data.last_sign_in_at ? dateTime(data.last_sign_in_at) : "Never"],
          ["Invited", date(data.created_at)],
      ]} />
      {data.id === me.id && <Alert>This is you. Your name, password and sessions are in the menu at the top right.</Alert>}
      <Permissions user={data} done={user.reload} />
      {(keys || history) && (
        <Tabs label="More about this person" tabs={[
          history && { id: "history", label: "Activity", content: <AuditLog actor={id} section /> },
          keys && { id: "keys", label: "API keys", content: <ApiKeys user={id} /> },
        ]} />
      )}
      {open && <UserDialog open={open} user={data} close={() => setOpen(null)} done={user.reload} />}
    </>
  );
}

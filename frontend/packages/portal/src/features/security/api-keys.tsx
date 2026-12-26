"use client";

import { ChevronDown, Plus } from "lucide-react";
import { useState } from "react";
import { FormDialog, SecretDialog } from "../../components/dialog";
import { Checkbox, Field, Select, text, TextArea } from "../../components/form";
import { useNotice } from "../../components/notice";
import { useMe } from "../../components/shell";
import { DataTable } from "../../components/table";
import { Badge, CopyButton, Screen } from "../../components/ui";
import { api } from "../../lib/api";
import type { ApiKey, CreatedApiKey, Permission } from "../../lib/api-types";
import { ago, date } from "../../lib/format";
import { ApiFailure } from "../../lib/session";
import { useList } from "../../lib/use-api";
import { Button } from "../../ui/button";
import { PERMISSIONS } from "../tenants/permissions";

/** The others never work with a key: people, money and other keys need somebody who is signed in. */
const FOR_KEYS: readonly Permission[] = [
  "resellers:read", "resellers:manage", "customers:read", "customers:manage", "domains:read", "domains:manage",
  "mailboxes:read", "mailboxes:manage", "billing:read", "audit:read", "mail-nodes:read",
];

const VALID: readonly (readonly [days: string, label: string])[] = [
  ["30", "30 days"], ["90", "90 days"], ["180", "6 months"], ["365", "One year"],
];

function state(key: ApiKey, now: number) {
  if (key.revoked_at) return <Badge>Revoked</Badge>;
  if (new Date(key.expires_at).getTime() <= now) return <Badge>Expired</Badge>;
  return <Badge tone="success">Active</Badge>;
}

function CreateKey({ close, created }: { close: () => void; created: (key: CreatedApiKey) => void }) {
  const me = useMe();
  return (
    <FormDialog title="New API key" submit="Create key" close={close} action={async (data) => {
      const permissions = FOR_KEYS.filter((permission) => data.has(permission));
      if (permissions.length === 0) throw new ApiFailure(0, "INVALID", "Choose at least one thing that the key may do.");
      const expires = new Date(Date.now() + Number(text(data, "days")) * 86_400_000 - 60_000);
      created(await api("post", "/api/v1/api-keys", {
        body: {
          name: text(data, "name"),
          permissions,
          networks: text(data, "networks").split(/[\s,]+/).filter(Boolean),
          expires_at: expires.toISOString(),
          password: text(data, "password"),
          code: me.mfa_enabled ? text(data, "code") : undefined,
        },
      }));
    }}>
      {(fields) => (
        <>
          <Field label="Name" name="name" hint="What uses it, such as “Billing system”." error={fields.name} maxLength={100} autoComplete="off" required />
          <fieldset className="space-y-2">
            <legend className="mb-2 text-sm font-medium">The key may</legend>
            {FOR_KEYS.filter((permission) => me.permissions.includes(permission)).map((permission) => (
              <Checkbox key={permission} name={permission} label={PERMISSIONS[permission]} />
            ))}
            {fields.permissions && <p role="alert" className="text-sm text-destructive">{fields.permissions}</p>}
          </fieldset>
          <Select label="Works for" name="days" defaultValue="90" error={fields.expires_at}>
            {VALID.map(([days, label]) => <option key={days} value={days}>{label}</option>)}
          </Select>
          <TextArea label="Only from these addresses" name="networks" rows={2} hint="IP addresses or networks, such as 192.0.2.7 or 192.0.2.0/24. Empty: from everywhere." error={fields.networks} />
          <Field label="Current password" name="password" type="password" autoComplete="current-password" error={fields.password} required />
          {me.mfa_enabled && (
            <Field label="Code from your app" name="code" autoComplete="one-time-code" inputMode="numeric" error={fields.code} required />
          )}
        </>
      )}
    </FormDialog>
  );
}

/** Keys of a user, or the own ones. */
export function ApiKeys({ user }: { user?: string }) {
  const notify = useNotice();
  const list = useList("/api/v1/api-keys", { user });
  const [creating, setCreating] = useState(false);
  const [made, setMade] = useState<CreatedApiKey | null>(null);
  const [revoking, setRevoking] = useState<ApiKey | null>(null);
  const [now] = useState(() => Date.now());
  const me = useMe();
  const possible = FOR_KEYS.some((permission) => me.permissions.includes(permission));
  const usable = (key: ApiKey) => !key.revoked_at && new Date(key.expires_at).getTime() > now;
  return (
    <Screen
      title="API keys"
      section={user !== undefined}
      hint="For programs that work on your behalf, such as your own shop. A key can never do more than you."
      actions={!user && possible && (
        <Button onClick={() => setCreating(true)}>
          <Plus aria-hidden />
          New API key
        </Button>
      )}
    >
      <DataTable
        list={list}
        label="API keys"
        empty={user ? "This person has no API keys." : !possible ? "You cannot create a key: you have no permission that a key could use. An administrator decides under “Staff” what you may do." : "No API keys yet. Create one if a program should use the API for you."}
        columns={[
          { header: "Name", cell: (row) => row.name },
          { header: "Begins with", cell: (row) => <code className="font-mono text-sm">{row.prefix}…</code> },
          { header: "May", cell: (row) => <PermissionList of={row.permissions} /> },
          { header: "From", cell: (row) => (row.networks.length > 0 ? <span className="break-all sm:inline-block sm:min-w-28">{row.networks.join(", ")}</span> : "Everywhere") },
          { header: "Last used", cell: (row) => (row.last_used_at ? ago(row.last_used_at) : "Never") },
          { header: "Expires", cell: (row) => <span className="whitespace-nowrap tabular-nums">{date(row.expires_at)}</span> },
          { header: "Status", cell: (row) => state(row, now) },
          {
            header: "Actions",
            actions: true,
            cell: (row) => usable(row) && (
              <Button variant="destructive" size="sm" onClick={() => setRevoking(row)}>
                Revoke<span className="sr-only"> {row.name}</span>
              </Button>
            ),
          },
        ]}
      />
      {creating && (
        <CreateKey close={() => setCreating(false)} created={(key) => { setMade(key); void list.reload(); }} />
      )}
      {made && (
        <SecretDialog title={`Your key “${made.name}”`} close={() => setMade(null)}>
          <p>Send it as <code className="font-mono text-sm">Authorization: Bearer …</code>. Whoever has it can use it, so keep it like a password.</p>
          <div className="flex items-center gap-2 rounded-lg border bg-muted/60 py-2 ps-4 pe-2">
            <code className="min-w-0 flex-1 font-mono text-sm break-all">{made.key}</code>
            <CopyButton value={made.key} label="key" />
          </div>
        </SecretDialog>
      )}
      {revoking && (
        <FormDialog title={`Revoke “${revoking.name}”?`} submit="Revoke key" danger close={() => setRevoking(null)} action={async () => {
          await api("delete", "/api/v1/api-keys/{id}", { path: { id: revoking.id } });
          await list.reload();
          notify("The key no longer works.");
        }}>
          <p>Programs that use it are refused from now on. This cannot be undone.</p>
        </FormDialog>
      )}
    </Screen>
  );
}

function PermissionList({ of }: { of: Permission[] }) {
  if (of.length === 1) return <>{PERMISSIONS[of[0] as Permission]}</>;
  return (
    <details className="group">
      <summary className="flex min-h-6 list-none items-center gap-1 max-sm:justify-end">
        {of.length} things
        <ChevronDown className="size-4 shrink-0 text-muted-foreground transition-transform group-open:rotate-180" aria-hidden />
      </summary>
      <ul className="mt-1 list-disc space-y-1 pl-5 text-left">
        {of.map((permission) => <li key={permission}>{PERMISSIONS[permission]}</li>)}
      </ul>
    </details>
  );
}

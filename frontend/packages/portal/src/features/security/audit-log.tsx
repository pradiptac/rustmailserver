"use client";

import { useId, useState } from "react";
import { Dialog, DialogActions } from "../../components/dialog";
import { ExportButton } from "../../components/export";
import { useMe } from "../../components/shell";
import { DataTable, DateFilter, FilterBar, SelectFilter } from "../../components/table";
import { Facts, Screen } from "../../components/ui";
import type { AuditCategory, AuditEntry } from "../../lib/api-types";
import { dateTime, words } from "../../lib/format";
import { LinkTo, type PortalLinks } from "../../lib/links";
import type { Viewer } from "../../lib/support";
import { useList } from "../../lib/use-api";
import { useFilters } from "../../lib/use-filters";
import { Button } from "../../ui/button";
import { NativeSelect } from "../../ui/input";
import { actionsFor, actionText } from "./actions";

const CATEGORIES: readonly AuditCategory[] = ["security", "admin"];
const NAMES: Record<AuditCategory, string> = { security: "Safety of accounts", admin: "Changes" };

/** What an entry is about: a word for it, and the page it has, if any. */
const SUBJECTS: Record<string, readonly [word: string, page?: "reseller" | "customer" | "user" | "domain" | "mailbox" | "plan" | "subscription" | "mailNode" | "mailMove" | "abuseCase" | "import"]> = {
  user: ["Person", "user"],
  reseller: ["Reseller", "reseller"],
  customer: ["Customer", "customer"],
  domain: ["Domain", "domain"],
  mailbox: ["Mailbox", "mailbox"],
  mailbox_import: ["Import of mailboxes"],
  mail_import: ["Import of old mail", "import"],
  forwarder: ["Forwarding address"],
  platform: ["Platform"],
  plan: ["Plan", "plan"],
  subscription: ["Subscription", "subscription"],
  api_key: ["API key"],
  abuse_case: ["Case of abuse", "abuseCase"],
  mail_node: ["Mail server", "mailNode"],
  mail_move: ["Move of a domain", "mailMove"],
};
const NOBODY = /^[0-]+$/;

function About({ entry }: { entry: AuditEntry }) {
  const [word, page] = SUBJECTS[entry.resource_type] ?? [words(entry.resource_type)];
  const detail = entry.detail as Record<string, unknown>;
  const name = [detail.name, detail.address, detail.email, detail.domain].find((value) => typeof value === "string");
  const own = entry.resource_id === entry.actor_user_id ? entry.actor_name : null;
  const text = name ?? own ?? word;
  if (!page || NOBODY.test(entry.resource_id)) return <>{text}</>;
  return <LinkTo to={page satisfies keyof PortalLinks} id={entry.resource_id}>{text}</LinkTo>;
}

/** Whoever reads this may not know everybody who did something. */
const who = (entry: AuditEntry, me: Viewer) =>
  entry.actor_name ?? (!entry.actor_user_id ? "Automatic" : me.opened ? "Somebody outside the customer" : "Your provider");

/** Why support staff looked: the most important of such an entry. */
const reasonOf = (entry: AuditEntry) => {
  const { reason } = entry.detail as { reason?: unknown };
  return entry.action.startsWith("support.") && typeof reason === "string" ? reason : null;
};

/** Values as people can read them, also nested ones. */
function plain(value: unknown): string {
  if (value === null || value === undefined || value === "") return "none";
  if (Array.isArray(value)) return value.length === 0 ? "none" : value.map(plain).join(", ");
  if (typeof value === "object") {
    return Object.entries(value).map(([name, inner]) => `${words(name)}: ${plain(inner)}`).join("; ");
  }
  return typeof value === "boolean" ? (value ? "yes" : "no") : String(value);
}

function Entry({ entry, close }: { entry: AuditEntry; close: () => void }) {
  const me = useMe();
  const detail = Object.entries(entry.detail as Record<string, unknown>);
  return (
    <Dialog title={actionText(entry.action) ?? words(entry.action)} close={close}>
      <Facts items={[
        ["Time", dateTime(entry.created_at)],
        ["By", entry.actor_email ? `${entry.actor_name} (${entry.actor_email})` : who(entry, me)],
        ["About", <About key="about" entry={entry} />],
        entry.customer_id && ["Customer", <LinkTo key="customer" to="customer" id={entry.customer_id}>Open customer</LinkTo>],
        entry.reseller_id && !NOBODY.test(entry.reseller_id) && ["Reseller", <LinkTo key="reseller" to="reseller" id={entry.reseller_id}>Open reseller</LinkTo>],
        entry.ip && ["IP address", entry.ip],
        ...detail.map(([name, value]) => [words(name), plain(value)] as const),
        entry.request_id && ["Request", <span key="request" className="break-all">{entry.request_id}</span>],
      ]} />
      <DialogActions>
        <Button variant="outline" onClick={close}>Close</Button>
      </DialogActions>
    </Dialog>
  );
}

/** Local midnight of a day in the address, moved by some days. */
function midnight(day: string | undefined, plus: number) {
  if (!day || !/^\d{4}-\d{2}-\d{2}$/.test(day)) return undefined;
  const [year, month, date] = day.split("-").map(Number) as [number, number, number];
  const moment = new Date(year, month - 1, date + plus);
  return Number.isNaN(moment.getTime()) ? undefined : moment.toISOString();
}

/** Who did what and when, newest first; of everything in reach, or only what the props say. */
export function AuditLog({ customer, reseller, actor, resource, section }: {
  customer?: string;
  reseller?: string;
  actor?: string;
  /** Only what happened to this one thing. */
  resource?: string;
  section?: boolean;
}) {
  const me = useMe();
  const id = useId();
  const filters = useFilters();
  const [shown, setShown] = useState<AuditEntry | null>(null);
  const action = filters.get("action");
  const query = {
    customer,
    reseller,
    actor,
    resource,
    category: filters.choice("category", CATEGORIES),
    action: action && actionText(action) ? action : undefined,
    from: midnight(filters.get("from"), 0),
    to: midnight(filters.get("to"), 1),
  };
  const list = useList("/api/v1/audit-logs", query);
  const kind = customer ? "customer" : reseller || me.tenant.kind === "master" ? "reseller" : me.tenant.kind;
  return (
    <Screen title={section ? "What happened" : "Audit log"} section={section} hint="Who did what and when. Nobody can change or delete these entries." actions={
      <ExportButton path="/api/v1/audit-logs/export" query={query} section={section} />
    }>
      <FilterBar>
        <SelectFilter filters={filters} name="category" label="Kind" options={CATEGORIES.map((value) => [value, NAMES[value]])} />
        <div>
          <label htmlFor={id} className="sr-only">Action</label>
          <NativeSelect id={id} look="sm" className="w-auto max-w-full" value={action ?? ""} onChange={(event) => filters.set("action", event.target.value)}>
            <option value="">Action: all</option>
            {actionsFor(kind).map(([group, actions]) => (
              <optgroup key={group} label={group}>
                {actions.map(([value, text]) => <option key={value} value={value}>{text}</option>)}
              </optgroup>
            ))}
          </NativeSelect>
        </div>
        <DateFilter filters={filters} name="from" label="From" />
        <DateFilter filters={filters} name="to" label="To" />
      </FilterBar>
      <DataTable
        list={list}
        label="Audit log"
        empty="Nothing found. Entries appear by themselves when somebody signs in or changes something."
        columns={[
          {
            header: "What",
            cell: (row) => (
              <>
                {actionText(row.action) ?? words(row.action)}
                {reasonOf(row) && <span className="block max-w-md font-normal break-words text-muted-foreground">Reason: {reasonOf(row)}</span>}
              </>
            ),
          },
          !resource && { header: "About", cell: (row) => <span className="break-all sm:inline-block sm:min-w-36"><About entry={row} /></span> },
          !actor && { header: "By", cell: (row) => who(row, me) },
          { header: "Time", cell: (row) => <span className="whitespace-nowrap tabular-nums">{dateTime(row.created_at)}</span> },
          {
            header: "Details",
            actions: true,
            cell: (row) => (
              <Button variant="ghost" size="sm" onClick={() => setShown(row)}>
                Details<span className="sr-only"> of: {actionText(row.action)}, {dateTime(row.created_at)}</span>
              </Button>
            ),
          },
        ]}
      />
      {shown && <Entry entry={shown} close={() => setShown(null)} />}
    </Screen>
  );
}

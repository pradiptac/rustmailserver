"use client";

import { FormDialog } from "@resellermail/portal/components/dialog";
import { Field, optional } from "@resellermail/portal/components/form";
import { useNotice } from "@resellermail/portal/components/notice";
import { useMe } from "@resellermail/portal/components/shell";
import { Card, DetailHeader, DetailPage, Facts, Loaded, Screen } from "@resellermail/portal/components/ui";
import { DataTable } from "@resellermail/portal/components/table";
import { ImportsOfNode } from "@resellermail/portal/features/imports/platform";
import { inGigabytes } from "@resellermail/portal/features/mail/parts";
import { DomainBadge } from "@resellermail/portal/features/mail/states";
import { api } from "@resellermail/portal/lib/api";
import type { MailNode, MailNodeDrained, MailNodeStatus } from "@resellermail/portal/lib/api-types";
import { bytes, number } from "@resellermail/portal/lib/format";
import { LinkTo } from "@resellermail/portal/lib/links";
import { may } from "@resellermail/portal/lib/roles";
import { isSupport } from "@resellermail/portal/lib/support";
import { ApiFailure } from "@resellermail/portal/lib/session";
import { useApi, useList } from "@resellermail/portal/lib/use-api";
import { Alert } from "@resellermail/portal/ui/alert";
import { Button, type ButtonLook } from "@resellermail/portal/ui/button";
import { Progress } from "@resellermail/portal/ui/progress";
import { CircleAlert, CircleCheck } from "lucide-react";
import Link from "next/link";
import { useRouter } from "next/navigation";
import { useState } from "react";
import { DrainDialog, DrainResult } from "../../mail-moves/drain";
import { MovesTable, useMoves } from "../../mail-moves/moves-table";
import { SecretsShown } from "../../mail-moves/parts";
import { against, hasAddress, Health, Use, UseBadge } from "../parts";

const BACK = { href: "/mail-nodes", label: "Mail servers" };
type Open = MailNodeStatus | "edit" | "remove" | "drain" | null;

export function MailNodePage({ id }: { id: string }) {
  const node = useApi("/api/v1/mail-nodes/{id}", { path: { id } }, () => 20_000);
  return (
    <DetailPage kind="Mail server" back={BACK} from={node}>
      {(data) => (
        <>
          <Loaded from={node}>{() => null}</Loaded>
          <Details node={data} changed={node.set} />
        </>
      )}
    </DetailPage>
  );
}

/** What each change of the use is called, and what it does. */
const CHANGES: Record<Exclude<MailNodeStatus, "new">, { submit: string; title: (name: string) => string; effect: string; done: string }> = {
  active: {
    submit: "Put into use",
    title: (name) => `Put ${name} into use?`,
    effect: "New domains are placed on it from now on, as long as it has room. The platform tells you when it is down.",
    done: "is in use.",
  },
  maintenance: {
    submit: "Start maintenance",
    title: (name) => `Start maintenance of ${name}?`,
    effect: "It takes no new domains, and is not reported when it is down. Its mailboxes work as long as the server itself runs.",
    done: "is in maintenance.",
  },
  draining: {
    submit: "Empty server",
    title: (name) => `Empty ${name}?`,
    effect: "It takes no new domains. Nothing moves yet: afterwards you plan the moves of its domains, all at once or one by one.",
    done: "takes no domains any more. Now plan the moves.",
  },
};

function Details({ node, changed }: { node: MailNode; changed: (node: MailNode) => void }) {
  const me = useMe();
  const manage = may(me, "mail-nodes:manage");
  const notify = useNotice();
  const router = useRouter();
  const [open, setOpen] = useState<Open>(null);
  const [result, setResult] = useState<MailNodeDrained | null>(null);
  // Both tell which customers there are.
  const tenants = !isSupport(me);
  const moves = useMoves(tenants ? { node: node.id } : null);
  const close = () => setOpen(null);
  const { status } = node;
  const emptying = status === "draining" && node.domains > 0;
  const action = (what: Open, label: string, look: ButtonLook = {}) => (
    <Button variant="outline" {...look} onClick={() => setOpen(what)}>{label}</Button>
  );
  const next = open && open in CHANGES ? (open as keyof typeof CHANGES) : null;

  return (
    <>
      <DetailHeader name={node.name} hint={node.hostname} status={<UseBadge node={node} />} back={BACK}>
        {manage && (
          <>
            {(status === "new" || status === "maintenance") && action("active", "Put into use", { variant: "default" })}
            {status === "active" && action("maintenance", "Start maintenance")}
            {status === "maintenance" && action("draining", "Empty server")}
            {status === "draining" && action("maintenance", "Stop emptying")}
            {(status === "new" || status === "draining") && action("remove", "Remove", { variant: "destructive" })}
          </>
        )}
      </DetailHeader>

      <SecretsShown nodes={[node]} manage={manage} />
      {status === "new" && <Checklist node={node} manage={manage} />}
      {status === "draining" && (
        <Alert role="status" tone="warning" action={manage && emptying && action("drain", "Plan the moves", { variant: "default" })}>
          <p>
            {emptying
              ? `This server is being emptied. ${number(node.domains)} ${node.domains === 1 ? "domain is" : "domains are"} still on it.`
              : "This server is empty. It can be removed when its last moves are finished and no mail waits in its queue."}
          </p>
        </Alert>
      )}
      {result && <DrainResult result={result} />}

      <div className="grid gap-6 lg:grid-cols-2">
        <Card title="State">
          <Facts items={[
            ["Use", <Use key="use" node={node} />],
            ["Health", <Health key="health" node={node} />],
            node.last_check?.response_ms != null && ["Answers in", `${number(node.last_check.response_ms)} ms`],
            node.last_check?.queue_length != null && ["Waiting messages", <Queue key="queue" node={node} allowed={may(me, "mail-queue:manage")} />],
          ]} />
        </Card>
        <Card title="Load">
          <div className="space-y-4">
            <Load label="Domains" used={node.domains} limit={node.max_domains} />
            <Load label="Mailboxes" used={node.mailboxes} limit={node.max_mailboxes} />
            <Load label="Storage" used={node.used_bytes} limit={node.storage_bytes} show={bytes} />
          </div>
          <p className="mt-4 text-sm text-muted-foreground">
            Storage is what the mailboxes use, against the capacity that was entered here. It is not measured on the disk of the server.
          </p>
        </Card>
      </div>

      <Card title="Settings" action={manage && action("edit", "Edit", { size: "sm" })}>
        <Facts items={[
          ["Region", node.region],
          ["Host name", node.hostname],
          ["Public IPv4 address", node.ipv4],
          ["Public IPv6 address", node.ipv6],
          ["Most domains", node.max_domains == null ? "No limit" : number(node.max_domains)],
          ["Most mailboxes", node.max_mailboxes == null ? "No limit" : number(node.max_mailboxes)],
          ["Storage capacity", node.storage_bytes == null ? "Not entered" : bytes(node.storage_bytes)],
        ]} />
      </Card>

      {tenants && may(me, "domains:read") && <DomainsOn node={node} />}

      {tenants && <ImportsOfNode node={node.id} />}
      {tenants && (
        <Screen title="Moves from and to this server" section>
          <MovesTable list={moves} empty="No domain was moved from or to this server yet." />
        </Screen>
      )}

      {open === "edit" && <Edit node={node} close={close} changed={changed} />}
      {open === "drain" && (
        <DrainDialog
          node={node}
          close={close}
          done={(drained) => {
            setResult(drained);
            void moves.reload();
          }}
        />
      )}
      {next && (
        <FormDialog
          title={status === "draining" ? `Stop emptying ${node.name}?` : CHANGES[next].title(node.name)}
          submit={status === "draining" ? "Stop emptying" : CHANGES[next].submit}
          close={close}
          action={async () => {
            changed(await api("patch", "/api/v1/mail-nodes/{id}", { path: { id: node.id }, body: { status: next } }));
            notify(`${node.name} ${CHANGES[next].done}`);
          }}
        >
          <p>{CHANGES[next].effect}</p>
          {status === "draining" && <p>Moves that are planned stay planned. Cancel them one by one if the domains are to stay.</p>}
          {status === "new" && !hasAddress(node) && (
            <p>It has no public address yet. Until you enter one, its domains get no permanent mail name.</p>
          )}
        </FormDialog>
      )}
      {open === "remove" && (
        <FormDialog
          title={`Remove ${node.name}?`}
          submit="Remove server"
          danger
          close={close}
          action={async () => {
            await api("delete", "/api/v1/mail-nodes/{id}", { path: { id: node.id } });
            notify(`${node.name} was removed.`);
            router.push(BACK.href);
          }}
        >
          <p>
            This is only possible when no domain, no unfinished move and no waiting message needs the server. Its history stays, and its name
            cannot be used again.
          </p>
          <p>The server itself goes on running. Take it out of the settings of the platform, then switch it off.</p>
        </FormDialog>
      )}
    </>
  );
}

/** Those that live there now, newest first. */
function DomainsOn({ node }: { node: MailNode }) {
  const list = useList("/api/v1/domains", { mail_node: node.id }, { refresh: () => 60_000 });
  return (
    <Screen title="Domains on this server" section>
      <DataTable
        list={list}
        label="Domains on this server"
        empty="There is no domain on this server."
        columns={[
          { header: "Domain", cell: (row) => <LinkTo to="domain" id={row.id}>{row.name}</LinkTo> },
          { header: "Customer", cell: (row) => <LinkTo to="customer" id={row.customer}>{row.customer_name}</LinkTo> },
          { header: "Status", cell: (row) => <DomainBadge domain={row} /> },
          { header: "Mailboxes", right: true, cell: (row) => number(row.mailboxes) },
        ]}
      />
    </Screen>
  );
}

function Queue({ node, allowed }: { node: MailNode; allowed: boolean }) {
  const count = number(node.last_check?.queue_length ?? 0);
  if (!allowed || !node.queue_available) return count;
  return <Link href={`/mail-queue?node=${node.id}`} className="link">{count}, show the queue</Link>;
}

function Load({ label, used, limit, show = number }: {
  label: string;
  used: number;
  limit: number | null | undefined;
  show?: (value: number) => string;
}) {
  // Nearly full is said in words by "Use".
  const share = limit ? used / limit : 0;
  return (
    <div className="space-y-1.5">
      <p className="flex justify-between gap-4 text-sm">
        <span className="text-muted-foreground">{label}</span>
        <span className="font-medium tabular-nums">{against(used, limit, show)}{limit == null && ", no limit"}</span>
      </p>
      {limit != null && (
        <Progress
          tone={share >= 0.9 ? "warning" : "default"}
          value={Math.min(used, limit)}
          max={limit || 1}
          aria-label={label}
        />
      )}
    </div>
  );
}

/** What a person looks at before customers come to a new server. */
function Checklist({ node, manage }: { node: MailNode; manage: boolean }) {
  const seen = [
    [node.state === "up", "It runs and answers", node.state === "up" ? "The last check found it, and it accepts our key." : "Wait until a check succeeds. If none does, look at its address and key in the settings."],
    [hasAddress(node), "Public address", "It goes into the DNS entries of the platform. Without it, domains there get no permanent mail name."],
    [node.max_domains != null || node.max_mailboxes != null || node.storage_bytes != null, "Limits", "Without a limit it takes domains until its disk is full."],
  ] as const;
  return (
    <Card
      title="Before you put it into use"
      hint={manage ? "This server is new and takes no domains yet." : "This server is new and takes no domains yet. An administrator has to put it into use."}
    >
      <ul className="space-y-4 text-sm">
        {seen.map(([right, title, text]) => (
          <li key={title} className="flex gap-3">
            {right ? <CircleCheck className="size-5 shrink-0 text-success-foreground" role="img" aria-label="Done" /> : <CircleAlert className="size-5 shrink-0 text-warning-foreground" role="img" aria-label="Open" />}
            <span>
              <span className="block font-medium">{title}</span>
              <span className="block text-muted-foreground">{text}</span>
            </span>
          </li>
        ))}
      </ul>
      <p className="mt-4 max-w-prose text-sm">
        The platform cannot see the rest, so please check it yourself: the certificate covers {node.hostname} and the permanent mail names,
        the reverse DNS name of its address is {node.hostname}, and port 25 is open to and from all other mail servers.
      </p>
    </Card>
  );
}

const GIB = 1024 ** 3;
function Edit({ node, close, changed }: { node: MailNode; close: () => void; changed: (node: MailNode) => void }) {
  const notify = useNotice();
  return (
    <FormDialog
      title={`Edit ${node.name}`}
      submit="Save changes"
      close={close}
      action={async (data) => {
        const count = (name: string) => {
          const value = optional(data, name);
          return value === undefined ? null : Number(value);
        };
        const capacity = optional(data, "storage_bytes");
        const size = capacity === undefined ? null : Math.round(Number(capacity) * GIB);
        if (size !== null && !(size > 0)) throw new ApiFailure(0, "INVALID", "", { storage_bytes: "Enter a size in GB, such as 500." });
        const body = {
          region: optional(data, "region") ?? null,
          ipv4: optional(data, "ipv4") ?? null,
          ipv6: optional(data, "ipv6") ?? null,
          max_domains: count("max_domains"),
          max_mailboxes: count("max_mailboxes"),
          // Rounded for people: only a new number replaces the exact one.
          storage_bytes: node.storage_bytes != null && capacity === inGigabytes(node.storage_bytes) ? node.storage_bytes : size,
        };
        changed(await api("patch", "/api/v1/mail-nodes/{id}", { path: { id: node.id }, body }));
        notify("Your changes were saved.");
      }}
    >
      {(fields) => (
        <>
          <Field label="Region (optional)" name="region" maxLength={100} defaultValue={node.region ?? ""} error={fields.region} hint="Where it stands, for people. Such as Mumbai." />
          <Field label="Public IPv4 address (optional)" name="ipv4" defaultValue={node.ipv4 ?? ""} error={fields.ipv4} hint="Customers’ mail programs reach the server here. A change goes into the DNS entries of all its domains." />
          <Field label="Public IPv6 address (optional)" name="ipv6" defaultValue={node.ipv6 ?? ""} error={fields.ipv6} />
          <Field label="Most domains (optional)" name="max_domains" type="number" min={0} max={2147483647} defaultValue={node.max_domains ?? ""} error={fields.max_domains} hint="Limits decide whether new domains go here. Domains that are there already are not affected." />
          <Field label="Most mailboxes (optional)" name="max_mailboxes" type="number" min={0} max={2147483647} defaultValue={node.max_mailboxes ?? ""} error={fields.max_mailboxes} />
          <Field label="Storage capacity in GB (optional)" name="storage_bytes" inputMode="decimal" defaultValue={node.storage_bytes == null ? "" : inGigabytes(node.storage_bytes)} error={fields.storage_bytes} hint="What this server may hold in mail." />
        </>
      )}
    </FormDialog>
  );
}

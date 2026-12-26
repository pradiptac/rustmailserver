"use client";

import { useMe } from "@resellermail/portal/components/shell";
import { DataTable } from "@resellermail/portal/components/table";
import { PageHeader } from "@resellermail/portal/components/ui";
import type { MailNode } from "@resellermail/portal/lib/api-types";
import { number } from "@resellermail/portal/lib/format";
import { LinkTo } from "@resellermail/portal/lib/links";
import { may } from "@resellermail/portal/lib/roles";
import { useList } from "@resellermail/portal/lib/use-api";
import { Alert } from "@resellermail/portal/ui/alert";
import Link from "next/link";
import { SecretsShown } from "../mail-moves/parts";
import { against, Health, storage, Use } from "./parts";

function Waiting({ node: { id, queue_available, last_check: check } }: { node: MailNode }) {
  const allowed = may(useMe(), "mail-queue:manage");
  if (check?.queue_length == null) return "–";
  const count = number(check.queue_length);
  if (!allowed || !queue_available) return count;
  return <Link href={`/mail-queue?node=${id}`} className="link">{count}<span className="sr-only"> waiting messages, show them</span></Link>;
}

export function MailNodes() {
  const manage = may(useMe(), "mail-nodes:manage");
  const list = useList("/api/v1/mail-nodes", undefined, { refresh: () => 20_000 });
  const fresh = list.rows.filter((node) => node.status === "new");
  return (
    <>
      <PageHeader
        title="Mail servers"
        hint="The servers that keep the mailboxes. Each is checked twice a minute, and is down after three failed checks in a row."
      />
      <SecretsShown nodes={list.rows} manage={manage} />
      {fresh.length > 0 && (
        <Alert role="status" tone="info">
          <p className="font-medium">
            {fresh.length === 1 ? `${fresh[0]?.name} is new and not in use yet.` : `${number(fresh.length)} mail servers are new and not in use yet.`}
          </p>
          <p>
            {manage ? (
              <>
                Look at what is still to be checked, then put {fresh.length === 1 ? "it" : "them"} into use:{" "}
                {fresh.map((node, index) => (
                  <span key={node.id}>{index > 0 && ", "}<Link href={`/mail-nodes/${node.id}`} className="link">{node.name}</Link></span>
                ))}
              </>
            ) : (
              "An administrator has to check and put them into use. Until then they take no domains."
            )}
          </p>
        </Alert>
      )}
      <DataTable
        list={list}
        label="Mail servers"
        empty="There is no mail server yet. Servers are entered in the settings of the platform, and appear here by themselves within a minute."
        columns={[
          {
            header: "Server",
            cell: (row) => (
              <>
                <LinkTo to="mailNode" id={row.id}>{row.name}</LinkTo>
                <span className="block font-normal wrap-break-word text-muted-foreground">{row.hostname}</span>
                {row.region && <span className="block font-normal text-muted-foreground">{row.region}</span>}
              </>
            ),
          },
          { header: "Use", cell: (row) => <Use node={row} /> },
          { header: "Health", cell: (row) => <Health node={row} /> },
          { header: "Domains", right: true, cell: (row) => <span className="whitespace-nowrap">{against(row.domains, row.max_domains)}</span> },
          { header: "Mailboxes", right: true, cell: (row) => <span className="whitespace-nowrap">{against(row.mailboxes, row.max_mailboxes)}</span> },
          { header: "Storage", right: true, cell: (row) => <span className="whitespace-nowrap">{storage(row)}</span> },
          { header: "Waiting mail", right: true, cell: (row) => <Waiting node={row} /> },
        ]}
      />
    </>
  );
}

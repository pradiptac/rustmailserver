"use client";

import { FormDialog } from "@resellermail/portal/components/dialog";
import { Select, text } from "@resellermail/portal/components/form";
import { useNotice } from "@resellermail/portal/components/notice";
import { useMe } from "@resellermail/portal/components/shell";
import { Card, Loaded } from "@resellermail/portal/components/ui";
import { DomainDetails, type DomainDetail } from "@resellermail/portal/features/mail/domain-details";
import { api } from "@resellermail/portal/lib/api";
import type { MailNode } from "@resellermail/portal/lib/api-types";
import { dateTime } from "@resellermail/portal/lib/format";
import { LinkTo } from "@resellermail/portal/lib/links";
import { may } from "@resellermail/portal/lib/roles";
import { isSupport } from "@resellermail/portal/lib/support";
import { useApi } from "@resellermail/portal/lib/use-api";
import { Alert } from "@resellermail/portal/ui/alert";
import { Button } from "@resellermail/portal/ui/button";
import Link from "next/link";
import { useState } from "react";
import { useMoves } from "../../mail-moves/moves-table";
import { PlanMove } from "../../mail-moves/plan-move";
import { MOVE_STATUS } from "../../mail-moves/states";

type Props = { domain: DomainDetail; changed: (domain: DomainDetail) => void };

/** The page of a domain with what only the platform sees and decides. */
export function PlatformDomain({ id }: { id: string }) {
  const me = useMe();
  // Inside a customer the API names no server.
  const read = may(me, "mail-nodes:read") && !isSupport(me);
  return <DomainDetails id={id} place={read ? (domain, changed) => <Place domain={domain} changed={changed} /> : undefined} />;
}

function Place({ domain, changed }: Props) {
  const manage = may(useMe(), "mail-nodes:manage");
  const nodes = useApi("/api/v1/mail-nodes");
  const [last] = useMoves({ domain: domain.id, limit: 1 }).rows;
  const [open, setOpen] = useState<"choose" | "move" | null>(null);
  const name = (id: string | null | undefined) => nodes.data?.find((node) => node.id === id)?.name;
  const placed = Boolean(domain.mail_node);
  const running = last && last.status !== "finished" && last.status !== "cancelled";
  const button = (what: "choose" | "move", label: string) => (
    <Button variant="outline" size="sm" onClick={() => setOpen(what)}>{label}</Button>
  );
  return (
    <Card
      title="Mail server"
      action={manage && (placed ? domain.status === "active" && !running && button("move", "Plan a move") : domain.status === "pending" && button("choose", "Choose a server"))}
    >
      <Loaded from={nodes}>
        {(all) => (
          <div className="space-y-3 text-sm">
            {placed ? (
              <p>This domain is on <LinkTo to="mailNode" id={domain.mail_node}>{name(domain.mail_node) ?? "a removed server"}</LinkTo>.</p>
            ) : (
              <>
                <p>
                  {domain.wanted_mail_node
                    ? <>It goes to <LinkTo to="mailNode" id={domain.wanted_mail_node}>{name(domain.wanted_mail_node) ?? "a removed server"}</LinkTo> if that has room, otherwise to another one.</>
                    : domain.being_prepared ? "It is on no server yet." : "It is on no server yet. The platform chooses one when the ownership is proven."}
                </p>
                {domain.being_prepared && (
                  <Alert tone="warning">
                    It waits because no mail server that is in use and answers has room. Put another <Link href="/mail-nodes" className="link">mail server</Link> into
                    use, or raise a limit. The domain then goes on by itself.
                  </Alert>
                )}
              </>
            )}
            {last && (
              <p>
                {running ? "Its move" : "Its last move"} from {last.source.name} to {last.target.name}:{" "}
                <LinkTo to="mailMove" id={last.id}>{MOVE_STATUS[last.status][1]}</LinkTo>
                {last.status === "planned" || last.status === "copying" ? `. The domain is closed on ${dateTime(last.close_at)}` : ""}.
              </p>
            )}
            {open === "choose" && <Choose domain={domain} nodes={all} changed={changed} close={() => setOpen(null)} />}
            {open === "move" && <PlanMove domain={domain} close={() => setOpen(null)} />}
          </div>
        )}
      </Loaded>
    </Card>
  );
}

function Choose({ domain, nodes, changed, close }: Props & { nodes: MailNode[]; close: () => void }) {
  const notify = useNotice();
  return (
    <FormDialog
      title={`Mail server for ${domain.name}`}
      submit="Save choice"
      close={close}
      action={async (data) => {
        const body = { mail_node: text(data, "mail_node") || null };
        changed(await api("put", "/api/v1/domains/{id}/mail-node", { path: { id: domain.id }, body }));
        notify("Your choice was saved.");
      }}
    >
      {(fields) => (
        <>
          <Select label="Mail server" name="mail_node" defaultValue={domain.wanted_mail_node ?? ""} error={fields.mail_node}>
            <option value="">Let the platform choose</option>
            {nodes.map((node) => (
              <option key={node.id} value={node.id} disabled={node.status !== "active"}>
                {node.name}{node.status !== "active" ? " (not in use)" : node.has_room ? "" : " (full)"}
              </option>
            ))}
          </Select>
          <p>
            The platform prefers a server where the customer already has domains. If the chosen server has no room or does not answer when the
            ownership is proven, it takes another one.
          </p>
        </>
      )}
    </FormDialog>
  );
}

"use client";

import { FormDialog } from "@resellermail/portal/components/dialog";
import { Select, text } from "@resellermail/portal/components/form";
import { useNotice } from "@resellermail/portal/components/notice";
import { Picker } from "@resellermail/portal/components/picker";
import { Loaded } from "@resellermail/portal/components/ui";
import { api } from "@resellermail/portal/lib/api";
import type { Domain } from "@resellermail/portal/lib/api-types";
import { Alert } from "@resellermail/portal/ui/alert";
import { useRouter } from "next/navigation";
import { useRef, useState } from "react";
import { chosenTime, Impossible, TimeFields, useTargets } from "./parts";

type Subject = Pick<Domain, "id" | "name" | "mail_node" | "main_domain">;

/** One domain to another server. Without `domain` it is chosen here. */
export function PlanMove({ domain: given, close }: { domain?: Subject; close: () => void }) {
  const router = useRouter();
  const notify = useNotice();
  const found = useRef<Domain[]>([]);
  const [domain, setDomain] = useState<Subject | undefined>(given);
  const { nodes, source, possible, impossible } = useTargets(domain?.mail_node);
  return (
    <FormDialog
      title={given ? `Move ${given.name}` : "Plan a move"}
      submit="Plan move"
      close={close}
      action={async (data) => {
        const move = await api("post", "/api/v1/mail-moves", {
          body: { domain: given?.id ?? text(data, "domain"), mail_node: text(data, "mail_node"), ...chosenTime(data) },
        });
        notify(`The move of ${move.domain_name} is planned. The administrators of the customer get an email.`);
        router.push(`/mail-moves/${move.id}`);
      }}
    >
      {(fields) => (
        <>
          <p>
            All mail is copied while people go on working. At the chosen time the domain is closed for up to an hour: nobody can sign in or
            send, and mail that arrives is kept. The customer changes nothing in its DNS. Passwords stay, but app passwords and passkeys have to be created again. The email to
            the customer says all this.
          </p>
          {!given && (
            <Picker
              label="Domain"
              name="domain"
              error={fields.domain}
              find={async (search) => {
                const rows = await api("get", "/api/v1/domains", { query: { search, status: "active", limit: 50 } });
                found.current = rows;
                return rows.map((row) => ({ id: row.id, name: row.name, detail: row.customer_name }));
              }}
              onChoose={(choice) => setDomain(found.current.find((row) => row.id === choice?.id))}
            />
          )}
          {domain?.main_domain ? (
            <Alert role="status" tone="warning">
              {domain.name} is a second name of {domain.main_domain.name} and moves together with it. Choose {domain.main_domain.name}.
            </Alert>
          ) : (
            <p className="text-sm text-muted-foreground">Second names of the domain, shared mailboxes and lists go along.</p>
          )}
          <Loaded from={nodes}>
            {() => (
              <>
                {source && <p>It is on {source.name} now.</p>}
                <Select
                  label="New mail server"
                  name="mail_node"
                  required
                  defaultValue=""
                  error={fields.mail_node}
                  hint={possible.length === 0 ? "No other server can take a domain at the moment." : undefined}
                >
                  <option value="" disabled>Choose a server</option>
                  {possible.map((node) => <option key={node.id} value={node.id}>{node.name}{node.region ? `, ${node.region}` : ""}{node.state === "down" ? " (does not answer)" : ""}</option>)}
                </Select>
                <Impossible reasons={impossible} />
              </>
            )}
          </Loaded>
          <TimeFields label="The domain is closed at" />
        </>
      )}
    </FormDialog>
  );
}

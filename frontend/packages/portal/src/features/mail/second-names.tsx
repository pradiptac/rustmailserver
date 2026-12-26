"use client";

import Link from "next/link";
import { useState } from "react";
import { Dialog, DialogActions, FormDialog } from "../../components/dialog";
import { Select, text } from "../../components/form";
import { useNotice } from "../../components/notice";
import { Picker } from "../../components/picker";
import { useMe } from "../../components/shell";
import { Badge, Card } from "../../components/ui";
import { api, request } from "../../lib/api";
import { LinkTo, useLinks } from "../../lib/links";
import { may } from "../../lib/roles";
import { Alert } from "../../ui/alert";
import { Button, buttonLook } from "../../ui/button";
import { useActiveDomains, useIsCustomer } from "./parts";
import type { Domain, DomainDetail, Mailbox } from "../../lib/api-types";

type Part = { domain: DomainDetail; changed: (domain: DomainDetail) => void };

/** Where mail goes now. Only worth a word while another provider still gets it. */
export function MailArrives({ domain }: { domain: DomainDetail }) {
  const own = useIsCustomer();
  const links = useLinks();
  const imports = may(useMe(), "mailboxes:manage", "domains:read") && !domain.main_domain && links.newImport;
  if (domain.status !== "active" || domain.moving) return null;
  if (domain.mail_arrives === "elsewhere") {
    return (
      <Alert
        tone="info"
        action={imports && <Link href={imports(domain.id)} className={buttonLook({ variant: "outline", size: "sm" })}>Bring old mail</Link>}
      >
        Mail still goes to {own ? "your" : "the"} old provider. That changes with the MX record.
      </Alert>
    );
  }
  if (domain.mail_arrives === "split") {
    return (
      <Alert tone="warning">
        Some mail arrives here already, the rest still goes to {own ? "your" : "the"} old provider. Look into both mailboxes until the MX
        record is changed.
      </Alert>
    );
  }
  return null;
}

/** A domain that has every address of another one as well. */
export function SecondNames({ domain, changed }: Part) {
  const manage = may(useMe(), "domains:manage") && !domain.moving;
  const [open, setOpen] = useState<"choose" | "end" | null>(null);
  const names = domain.second_domains ?? [];
  const main = domain.main_domain;
  // What the API refuses anyway: only a domain that stands for itself can become a second name.
  const possible = manage && domain.status === "active" && !main && names.length === 0 && !domain.catch_all;
  if (!main && names.length === 0 && !possible) return null;
  return (
    <Card
      title={main ? `Second name of ${main.name}` : "Second names"}
      action={
        main
          ? manage && <Button variant="outline" size="sm" onClick={() => setOpen("end")}>End</Button>
          : possible && <Button variant="outline" size="sm" onClick={() => setOpen("choose")}>Make it a second name</Button>
      }
    >
      <div className="max-w-prose space-y-3 text-sm">
        {main ? (
          <>
            <p>
              Every address of <LinkTo to="domain" id={main.id}>{main.name}</LinkTo> exists here too: mail to name@{domain.name} arrives in the
              mailbox of name@{main.name}, and people can write from both.
            </p>
            <p className="text-muted-foreground">
              New mailboxes, lists and other addresses are made in {main.name}. Mail to unknown names is treated as there. Names that this
              domain had before stay with whoever has them.
            </p>
          </>
        ) : names.length > 0 ? (
          <>
            <p>Every address of {domain.name} exists in these domains too:</p>
            <ul className="divide-y rounded-lg border">
              {names.map(({ id, name }) => <li key={id} className="px-3 py-2 break-all"><LinkTo to="domain" id={id}>{name}</LinkTo></li>)}
            </ul>
          </>
        ) : (
          <p>
            This domain has addresses of its own. It can also be a second name of another domain here, such as your-company.in for
            your-company.com: then every address of that one works with both, without new mailboxes.
          </p>
        )}
      </div>
      {open === "choose" && <ChooseMain domain={domain} changed={changed} close={() => setOpen(null)} />}
      {open === "end" && main && (
        <FormDialog
          title={`End ${domain.name} as a second name?`}
          submit="End second name"
          cancel="Keep it"
          danger
          close={() => setOpen(null)}
          action={async () => changed(await api("delete", "/api/v1/domains/{id}/main", { path: { id: domain.id } }))}
        >
          <p>
            Mail to the addresses that {domain.name} has from {main.name} is then refused, and nobody can write from them. Mail that has
            arrived stays where it is. The domain stays, and you can create addresses of its own in it.
          </p>
        </FormDialog>
      )}
    </Card>
  );
}

function ChooseMain({ domain, changed, close }: Part & { close: () => void }) {
  const notify = useNotice();
  const domains = useActiveDomains(useIsCustomer() ? undefined : domain.customer);
  const choices = domains.rows.filter((row) => row.id !== domain.id && row.customer === domain.customer);
  if (!domains.loading && choices.length === 0) {
    return (
      <Dialog title={`Make ${domain.name} a second name`} close={close}>
        <p>There is no other domain in use that could be the main one. First add it and set it up.</p>
        <DialogActions><Button variant="outline" onClick={close}>Close</Button></DialogActions>
      </Dialog>
    );
  }
  return (
    <FormDialog
      title={`Make ${domain.name} a second name`}
      submit="Make it a second name"
      close={close}
      action={async (data) => {
        const now: DomainDetail = await api("put", "/api/v1/domains/{id}/main", { path: { id: domain.id }, body: { main: text(data, "main") } });
        changed(now);
        notify(`${domain.name} is now a second name of ${now.main_domain?.name ?? "the other domain"}.`);
      }}
    >
      {(fields) => (
        <>
          <Select label="Main domain" name="main" defaultValue="" error={fields.main} required>
            <option value="" disabled>Choose a domain</option>
            {choices.map((row: Domain) => <option key={row.id} value={row.id}>{row.name}</option>)}
          </Select>
          <ul className="list-disc space-y-1 pl-5 text-muted-foreground">
            <li>Every address of the main domain, also later ones, works with {domain.name} too.</li>
            <li>New addresses can then be made in the main domain only.</li>
            <li>Names that {domain.name} has already stay with whoever has them.</li>
          </ul>
          {!domain.sending_since && (
            <p className="text-muted-foreground">Set the DNS records of {domain.name} as well. Until they are right, nobody can write from its addresses.</p>
          )}
        </>
      )}
    </FormDialog>
  );
}

/** Mail to names that nobody has. */
export function UnknownNames({ domain, changed }: Part) {
  const me = useMe();
  const notify = useNotice();
  const manage = may(me, "domains:manage") && domain.status === "active" && !domain.moving;
  const [open, setOpen] = useState<"choose" | "end" | null>(null);
  const now = domain.catch_all;
  // A second name follows its main domain.
  if (domain.main_domain) return null;
  return (
    <Card
      title="Mail to unknown names"
      hint={`Mail to addresses of ${domain.name} that do not exist, for example with a typing error.`}
      action={
        manage && (
          <span className="flex flex-wrap gap-2">
            {now && <Button variant="outline" size="sm" onClick={() => setOpen("end")}>Refuse it</Button>}
            {may(me, "mailboxes:read") && <Button variant="outline" size="sm" onClick={() => setOpen("choose")}>{now ? "Change mailbox" : "Collect it in a mailbox"}</Button>}
          </span>
        )
      }
    >
      <div className="max-w-prose space-y-3 text-sm">
        {!now ? (
          <p>It is refused, and senders get an error. So they notice a typing error at once. We recommend this.</p>
        ) : (
          <>
            <p className="flex flex-wrap items-center gap-x-2 gap-y-1">
              <span>It arrives in <LinkTo to="mailbox" id={now.mailbox}>{now.address}</LinkTo>.</span>
              {!now.works && <Badge tone="warning">Refused now</Badge>}
            </p>
            {now.works ? (
              <p className="text-muted-foreground">Most of it is junk, and it counts towards the size of that mailbox.</p>
            ) : (
              <p>That mailbox is suspended or deleted, so this mail is refused until the mailbox is restored{manage ? " or you choose another one." : "."}</p>
            )}
          </>
        )}
      </div>
      {open === "choose" && (
        <FormDialog
          title={`Mail to unknown names of ${domain.name}`}
          submit="Collect it there"
          close={() => setOpen(null)}
          action={async (data) => {
            const after: DomainDetail = await api("put", "/api/v1/domains/{id}/catch-all", { path: { id: domain.id }, body: { mailbox: text(data, "mailbox") } });
            changed(after);
            notify(`Mail to unknown names now arrives in ${after.catch_all?.address ?? "the mailbox"}.`);
          }}
        >
          {(fields) => (
            <>
              <Alert tone="warning">
                <p>Junk mail is often sent to invented names. The mailbox then gets a lot of it, and all of it counts towards its size.</p>
                <p>Senders with a typing error in the address get no error any more, so they do not notice it.</p>
              </Alert>
              <Picker
                label="Mailbox"
                name="mailbox"
                hint="Better one that nobody uses for something else."
                error={fields.mailbox}
                find={async (typed) => {
                  const { data } = await request("get", "/api/v1/mailboxes", { query: { domain: domain.id, status: "active", search: typed || undefined, limit: 20 } });
                  return data.map((box: Mailbox) => ({ id: box.id, name: box.address, detail: box.kind === "shared" ? "Shared" : box.display_name }));
                }}
              />
            </>
          )}
        </FormDialog>
      )}
      {open === "end" && (
        <FormDialog
          title="Refuse mail to unknown names?"
          submit="Refuse it"
          cancel="Go on collecting"
          close={() => setOpen(null)}
          action={async () => changed(await api("delete", "/api/v1/domains/{id}/catch-all", { path: { id: domain.id } }))}
        >
          <p>From then on, mail to addresses of {domain.name} that do not exist is refused, and senders get an error. Mail that has arrived stays in {now?.address}.</p>
        </FormDialog>
      )}
    </Card>
  );
}

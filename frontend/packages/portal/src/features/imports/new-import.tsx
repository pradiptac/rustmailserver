"use client";

import { useRouter } from "next/navigation";
import { useState } from "react";
import { Checkbox, ErrorAlert, Select, SubmitButton, text, useSubmit } from "../../components/form";
import { Picker } from "../../components/picker";
import { Card, Loaded, Loading, PageHeader } from "../../components/ui";
import { api } from "../../lib/api";
import { useLinks } from "../../lib/links";
import { useMe } from "../../components/shell";
import { useApi, useAttempt } from "../../lib/use-api";
import { useFilters } from "../../lib/use-filters";
import { Disclosure } from "../../ui/disclosure";
import { Steps } from "../../ui/steps";
import { NoDomain } from "../mail/mailbox-list";
import { Choice, useActiveDomains, useIsCustomer } from "../mail/parts";
import { MailboxFields, readMailboxes } from "./mailboxes";
import { MicrosoftConnection } from "./microsoft";
import { OwnServer, Server } from "./server";
import type { ImportProvider } from "../../lib/api-types";
import { STEPS } from "./words";

type Chosen = { id: string; name: string; customer: string };

/** Which old mailboxes come along, and from where. Passwords are only in the fields of this page. */
export function NewImport() {
  const links = useLinks();
  const wanted = useFilters().get("domain");
  const known = useApi("/api/v1/domains/{id}", wanted && /^[0-9a-f-]{36}$/.test(wanted) ? { path: { id: wanted } } : null);
  return (
    <>
      <PageHeader
        title="New import"
        hint="We copy mail and folders from the old mailboxes into the new ones. The old ones stay as they are."
        back={links.imports ? { href: links.imports, label: "Bring old mail" } : undefined}
      />
      <Steps label="Steps of the import" names={STEPS} current={0} />
      {known.loading ? <Loading /> : <Form first={known.data?.status === "active" ? known.data : null} />}
    </>
  );
}

/** The provider here is not the old one, so it is said who is meant. */
const NOT_YET = {
  customer: "Not available yet. Ask your provider here, not Microsoft.",
  reseller: "Not available yet. Ask the operator of this platform.",
  platform: "Not available yet. The platform has no app at Microsoft.",
};

function Form({ first }: { first: Chosen | null }) {
  const own = useIsCustomer();
  const me = useMe();
  const links = useLinks();
  const router = useRouter();
  const attempt = useAttempt();
  const providers = useApi("/api/v1/import-providers");
  const [domain, setDomain] = useState<Chosen | null>(first);
  // After the way to Microsoft and back, that is what people want to go on with.
  const wanted = useFilters().get("provider");
  const [picked, setPicked] = useState<ImportProvider | null>(null);
  const provider = picked ?? providers.data?.find((one) => one.id === wanted && one.available) ?? null;
  const [server, setServer] = useState(0);
  const [sent, setSent] = useState<readonly string[]>([]);
  const chosen = provider?.servers[server] ?? provider?.servers[0];
  const microsoft = provider?.sign_in === "microsoft";
  const { onSubmit, pending, fields, message } = useSubmit(async (data) => {
    if (!domain || !provider || !chosen) return;
    const { rows, body } = await readMailboxes(data, microsoft);
    setSent(rows);
    const choice = {
      domain: domain.id,
      provider: provider.id,
      server: provider.enter_server
        ? { protocol: chosen.protocol, host: text(data, "host").trim(), port: Number(text(data, "port")) }
        : { protocol: chosen.protocol, host: chosen.host ?? "", port: chosen.port },
      recent_mail: text(data, "recent_mail") === "now" ? ("now" as const) : ("after_switch" as const),
      include_junk: data.has("include_junk"),
      include_trash: data.has("include_trash"),
      pop3_read: chosen.protocol === "pop3" ? data.has("pop3_read") : undefined,
      ...body,
    };
    const made = await api("post", "/api/v1/imports", { body: choice, idempotencyKey: attempt.keyFor(choice) });
    // It remembered what was sent, with the passwords.
    attempt.done();
    router.push(links.import?.(made.id) ?? links.imports ?? "/");
  });
  const cells = Object.keys(fields).some((key) => /^\d+\./.test(key));
  return (
    <form method="post" onSubmit={onSubmit} className="space-y-6">
      <Card title="From where to where">
        <div className="space-y-6">
          <div className="max-w-md">
            {own ? <OwnDomain first={first} choose={setDomain} error={fields.domain} /> : <AnyDomain first={first} choose={setDomain} error={fields.domain} />}
          </div>
          <Loaded from={providers}>
            {(all) => (
              <fieldset className="space-y-2">
                <legend className="mb-1.5 text-sm font-medium">Where is the old mail?</legend>
                <div className="grid gap-2 sm:grid-cols-2 xl:grid-cols-3">
                  {all.map((one) => (
                    <Choice
                      key={one.id}
                      name="provider"
                      value={one.id}
                      label={one.name}
                      hint={one.available ? undefined : NOT_YET[me.tenant.kind === "customer" ? "customer" : me.tenant.kind === "platform" ? "platform" : "reseller"]}
                      disabled={!one.available}
                      checked={one.id === provider?.id}
                      onChange={() => {
                        setPicked(one);
                        setServer(0);
                      }}
                      required
                    />
                  ))}
                </div>
                {fields.provider && <p className="text-sm text-destructive">{fields.provider}</p>}
              </fieldset>
            )}
          </Loaded>
        </div>
      </Card>
      {provider && chosen && (
        <Card key={provider.id} title={`Prepare: ${provider.name}`}>
          <div className="space-y-5 text-sm">
            <Prepare provider={provider} />
            {microsoft && (domain ? <MicrosoftConnection key={domain.customer} customer={own ? undefined : domain.customer} /> : <p>First choose a domain above.</p>)}
            {provider.enter_server
              ? <OwnServer protocol={chosen.protocol} fields={fields} />
              : provider.servers.length > 1 && <Server servers={provider.servers} index={server} choose={setServer} error={fields["server.host"]} />}
          </div>
        </Card>
      )}
      {provider && domain && (
        <Card title="Which mailboxes">
          <div className="space-y-6">
            <MailboxFields key={`${domain.id} ${microsoft}`} domain={domain.id} domainName={domain.name} microsoft={microsoft} sent={sent} fields={fields} />
            <Options pop3={chosen?.protocol === "pop3"} />
            <div className="space-y-4 border-t pt-5 text-sm">
              {!microsoft && (
                <p className="max-w-prose text-muted-foreground">
                  We keep the old passwords encrypted, show them to nobody, and delete them when the import ends, after 60 days at the latest.
                </p>
              )}
              <ErrorAlert>{message ?? (cells && "Nothing was taken over yet. Correct what is marked and try again.")}</ErrorAlert>
              <SubmitButton pending={pending} small>Check the sign-ins</SubmitButton>
              <p className="text-muted-foreground">Nothing is copied yet. First you see which sign-ins work.</p>
            </div>
          </div>
        </Card>
      )}
    </form>
  );
}

type DomainChoice = { first: Chosen | null; choose: (domain: Chosen | null) => void; error?: string };

function OwnDomain({ first, choose, error }: DomainChoice) {
  const domains = useActiveDomains();
  if (domains.loading) return <Loading />;
  if (domains.rows.length === 0) return <div className="text-sm"><NoDomain /></div>;
  return (
    <Select
      label="Your domain"
      name="domain"
      hint="Old mail goes into mailboxes of this domain."
      error={error}
      defaultValue={first?.id ?? ""}
      required
      onChange={(event) => choose(domains.rows.find((row) => row.id === event.target.value) ?? null)}
    >
      <option value="">Choose a domain</option>
      {domains.rows.map((row) => (
        <option key={row.id} value={row.id} disabled={row.moving}>{row.name}{row.moving && " (being moved)"}</option>
      ))}
    </Select>
  );
}

/** For people who look after many customers. */
function AnyDomain({ first, choose, error }: DomainChoice) {
  const [found, setFound] = useState<readonly Chosen[]>([]);
  return (
    <Picker
      label="Domain of the customer"
      name="domain"
      hint="Old mail goes into mailboxes of this domain."
      error={error}
      initial={first ?? undefined}
      find={async (search) => {
        const rows = (await api("get", "/api/v1/domains", { query: { search, status: "active", customer_active: true, limit: 50 } })).filter((row) => !row.moving);
        setFound(rows);
        return rows.map((row) => ({ id: row.id, name: row.name, detail: row.customer_name }));
      }}
      onChoose={(choice) => choose((choice && found.find((row) => row.id === choice.id)) ?? null)}
    />
  );
}

function Prepare({ provider }: { provider: ImportProvider }) {
  return (
    <div className="max-w-prose space-y-3">
      {provider.sign_in === "app_password" && (
        <p className="font-medium">This provider usually wants an app password for each mailbox, not the usual password. An app password is a second one that people make at the provider, only for one program.</p>
      )}
      <ol className="list-decimal space-y-2 pl-5">
        {provider.steps.map((step) => <li key={step}>{step}</li>)}
      </ol>
      {provider.note && <p className="text-muted-foreground">{provider.note}</p>}
      {provider.help_url && (
        <p>
          <a href={provider.help_url} target="_blank" rel="noopener noreferrer" className="link">
            Help of the provider<span className="sr-only"> (opens in a new tab)</span>
          </a>
        </p>
      )}
    </div>
  );
}

function Options({ pop3 }: { pop3: boolean }) {
  return (
    <Disclosure title="More choices" hint="Mail of the last days, junk and trash. Most people leave this as it is." className="rounded-lg bg-transparent">
      <div className="space-y-5">
        <fieldset className="space-y-2">
          <legend className="mb-1.5 text-sm font-medium">Mail of the last 7 days</legend>
          <Choice
            name="recent_mail"
            value="after_switch"
            defaultChecked
            label="Bring it when the MX record points here"
            hint="The MX record of a domain says where new mail goes. People go on reading it at the old provider until then. Otherwise it would lie here as unread."
          />
          <Choice name="recent_mail" value="now" label="Bring it now" hint="Good if nobody uses the old mailboxes any more." />
        </fieldset>
        <Checkbox name="include_junk" label="Also bring the junk folder" />
        <Checkbox name="include_trash" label="Also bring the trash" />
        {pop3 && <Checkbox name="pop3_read" defaultChecked label="Mark the old mail as read" hint="With POP3 nobody knows what was read." />}
      </div>
    </Disclosure>
  );
}

"use client";

import { useRouter } from "next/navigation";
import { useState } from "react";
import { Checkbox, ErrorAlert, Field, Select, SubmitButton, text, useSubmit } from "../../components/form";
import { Picker } from "../../components/picker";
import { Card, Loaded, Loading, PageHeader } from "../../components/ui";
import { api } from "../../lib/api";
import { useLinks } from "../../lib/links";
import { useApi, useAttempt } from "../../lib/use-api";
import { useFilters } from "../../lib/use-filters";
import { Alert } from "../../ui/alert";
import { Disclosure } from "../../ui/disclosure";
import { Steps } from "../../ui/steps";
import { NoDomain } from "../mail/mailbox-list";
import { Choice, useActiveDomains, useIsCustomer } from "../mail/parts";
import { MailboxFields, readMailboxes } from "./mailboxes";
import { MicrosoftConnection } from "./microsoft";
import type { ImportProvider, ImportServer } from "../../lib/api-types";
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

function Form({ first }: { first: Chosen | null }) {
  const own = useIsCustomer();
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
      <Card title="1. From where to where">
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
                      hint={one.available ? undefined : (one.note ?? "Not available here.")}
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
        <Card key={provider.id} title={`2. Prepare: ${provider.name}`}>
          <div className="space-y-5 text-sm">
            <Prepare provider={provider} />
            {microsoft && (domain ? <MicrosoftConnection key={domain.customer} customer={own ? undefined : domain.customer} /> : <p>First choose a domain above.</p>)}
            {provider.enter_server
              ? <OwnServer server={chosen} fields={fields} />
              : provider.servers.length > 1 && <Server servers={provider.servers} index={server} choose={setServer} error={fields["server.host"]} />}
          </div>
        </Card>
      )}
      {provider && domain && (
        <Card title="3. Choose the mailboxes">
          <div className="space-y-6">
            <MailboxFields key={`${domain.id} ${microsoft}`} domain={domain.id} domainName={domain.name} microsoft={microsoft} sent={sent} fields={fields} />
            <Options pop3={chosen?.protocol === "pop3"} />
            <div className="space-y-4 border-t pt-5 text-sm">
              {!microsoft && (
                <p className="max-w-prose text-muted-foreground">
                  We keep the old passwords encrypted, show them to nobody, and delete them when the import ends, after 60 days at the latest.
                </p>
              )}
              {!own && <Alert tone="info">The administrators of the customer get an email about this import.</Alert>}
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
        const rows = (await api("get", "/api/v1/domains", { query: { search, status: "active", limit: 50 } })).filter((row) => !row.moving);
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
        <p className="font-medium">This provider usually wants an app password for each mailbox, not the usual password.</p>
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

function Server({ servers, index, choose, error }: { servers: ImportServer[]; index: number; choose: (index: number) => void; error?: string }) {
  return (
    <div className="max-w-md">
      <Select label="Server" hint="If you are not sure, leave the first one." error={error} value={index} onChange={(event) => choose(Number(event.target.value))}>
        {servers.map((one, at) => <option key={`${one.host} ${one.port}`} value={at}>{one.label}: {one.host}</option>)}
      </Select>
    </div>
  );
}

const PORTS = {
  imap: [[993, "993, SSL/TLS (usual)"], [143, "143, STARTTLS"]],
  pop3: [[995, "995, SSL/TLS (usual)"], [110, "110, STARTTLS"]],
} as const;

function OwnServer({ server, fields }: { server: ImportServer; fields: Record<string, string> }) {
  return (
    <div className="grid gap-4 sm:max-w-xl sm:grid-cols-2">
      <Field
        label="Server for incoming mail"
        name="host"
        placeholder={server.protocol === "pop3" ? "pop.example.com" : "imap.example.com"}
        hint="Only the name, without https://"
        error={fields["server.host"]}
        autoCapitalize="none"
        autoComplete="off"
        spellCheck={false}
        maxLength={253}
        required
      />
      <Select label="Port" name="port" error={fields["server.port"]}>
        {PORTS[server.protocol].map(([port, label]) => <option key={port} value={port}>{label}</option>)}
      </Select>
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
            hint="People go on reading it at the old provider until then. Otherwise it would lie here as unread."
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

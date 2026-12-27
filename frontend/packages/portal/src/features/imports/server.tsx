"use client";

import { useState } from "react";
import { FormDialog } from "../../components/dialog";
import { Field, Select, text } from "../../components/form";
import { api } from "../../lib/api";
import type { ImportProvider, ImportServer, MailImportDetail } from "../../lib/api-types";

export function Server({ servers, index, choose, error }: { servers: ImportServer[]; index: number; choose: (index: number) => void; error?: string }) {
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

export function OwnServer({ protocol, host, port, fields }: {
  protocol: ImportServer["protocol"];
  host?: string;
  port?: number;
  fields: Record<string, string>;
}) {
  return (
    <div className="grid gap-4 sm:max-w-xl sm:grid-cols-2">
      <Field
        label="Server for incoming mail"
        name="host"
        placeholder={protocol === "pop3" ? "pop.example.com" : "imap.example.com"}
        hint="Only the name, without https://"
        error={fields["server.host"]}
        defaultValue={host}
        autoCapitalize="none"
        autoComplete="off"
        spellCheck={false}
        maxLength={253}
        required
      />
      <Select label="Port" key={protocol} name="port" error={fields["server.port"]} defaultValue={port}>
        {PORTS[protocol].map(([port, label]) => <option key={port} value={port}>{label}</option>)}
      </Select>
    </div>
  );
}

/** Another server for an import in which no sign-in worked yet. */
export function ChangeServer({ item, provider, close, done }: {
  item: MailImportDetail;
  provider: ImportProvider;
  close: () => void;
  done: () => Promise<void>;
}) {
  const [protocol, setProtocol] = useState(item.protocol === "pop3" ? ("pop3" as const) : ("imap" as const));
  const [index, setIndex] = useState(() => Math.max(0, provider.servers.findIndex((one) => one.host === item.host && one.port === item.port)));
  const several = item.mailboxes.filter((box) => !box.ended_at).length > 1;
  return (
    <FormDialog title="Change the server" submit="Save and check" close={close} action={async (data) => {
      const one = provider.servers[index];
      const server = provider.enter_server || !one
        ? { protocol, host: text(data, "host").trim(), port: Number(text(data, "port")) }
        : { protocol: one.protocol, host: one.host ?? "", port: one.port };
      await api("patch", "/api/v1/imports/{id}", { path: { id: item.id }, body: { server } });
      await done();
    }}>
      {(fields) => (
        <>
          {provider.enter_server ? (
            <>
              <OwnServer protocol={protocol} host={item.host} port={protocol === item.protocol ? item.port : undefined} fields={fields} />
              <Select label="Kind" error={fields["server.protocol"]} value={protocol} onChange={(event) => setProtocol(event.target.value === "pop3" ? "pop3" : "imap")}>
                <option value="imap">IMAP, with all folders</option>
                <option value="pop3">POP3, only the inbox</option>
              </Select>
            </>
          ) : (
            <Server servers={provider.servers} index={index} choose={setIndex} error={fields["server.host"]} />
          )}
          <p>
            We check {several ? "all sign-ins" : "the sign-in"} again. Passwords that you entered are kept. One that somebody else entered has to
            be entered again if the name of the server changes.
          </p>
        </>
      )}
    </FormDialog>
  );
}

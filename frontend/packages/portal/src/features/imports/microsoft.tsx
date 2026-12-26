"use client";

import { Plug } from "lucide-react";
import { useEffect, useState } from "react";
import { Dialog, DialogActions, FormDialog } from "../../components/dialog";
import { ErrorAlert } from "../../components/form";
import { useNotice } from "../../components/notice";
import { Card, CopyButton, Loaded } from "../../components/ui";
import { api } from "../../lib/api";
import { date, dateTime } from "../../lib/format";
import { errorText } from "../../lib/session";
import { useApi } from "../../lib/use-api";
import { Button, buttonLook } from "../../ui/button";
import { Spinner } from "../../ui/spinner";
import { CopyValue } from "../mail/parts";
import type { MicrosoftTenant } from "../../lib/api-types";

type Link = { url: string; expires_at: string };

/** Only a page of Microsoft is opened, whatever the answer says. */
const atMicrosoft = (url: string) => URL.canParse(url) && new URL(url).origin === "https://login.microsoftonline.com";

/** Connects the company of the customer at Microsoft, and shows that it is connected. */
export function MicrosoftConnection({ customer }: {
  /** Only for people who look after several customers. */
  customer?: string;
}) {
  const notify = useNotice();
  const [link, setLink] = useState<Link | null>(null);
  const [forgetting, setForgetting] = useState<MicrosoftTenant | null>(null);
  // Somebody else may be at Microsoft at the moment, so it is looked up while the window is open.
  const tenants = useApi("/api/v1/microsoft-tenants", { query: { customer } }, () => (link ? 4000 : null));
  const arrived = link !== null && (tenants.data?.length ?? 0) > 0;
  useEffect(() => {
    if (arrived) notify("Microsoft 365 is connected.");
  }, [arrived, notify]);
  const [pending, setPending] = useState(false);
  const [message, setMessage] = useState<string | null>(null);
  // Not a form of its own: it stands inside another one.
  const connect = async () => {
    if (pending) return;
    setPending(true);
    setMessage(null);
    try {
      setLink(await api("post", "/api/v1/microsoft-tenants/consent", { body: { customer } }));
    } catch (error) {
      setMessage(errorText(error));
    } finally {
      setPending(false);
    }
  };
  return (
    <div className="space-y-3">
      <Loaded from={tenants}>
        {(rows) =>
          rows.length === 0 ? (
            <div className="space-y-3">
              <p>An administrator of the company at Microsoft has to allow it once.</p>
              <ErrorAlert>{message}</ErrorAlert>
              <Button variant="outline" aria-disabled={pending} onClick={() => void connect()}>
                {pending ? <Spinner /> : <Plug aria-hidden />}
                Connect Microsoft 365
              </Button>
            </div>
          ) : (
            <ul className="divide-y rounded-lg border">
              {rows.map((row) => (
                <li key={row.id} className="flex flex-wrap items-center justify-between gap-x-4 gap-y-2 px-3.5 py-2.5">
                  <span className="min-w-0">
                    <span className="block font-medium">Microsoft 365 is connected</span>
                    <span className="block break-all text-muted-foreground">Company {row.tenant}, since {date(row.consented_at)}</span>
                  </span>
                  <Button variant="ghost" size="sm" onClick={() => setForgetting(row)}>Disconnect</Button>
                </li>
              ))}
            </ul>
          )
        }
      </Loaded>
      {link && !arrived && <Consent link={link} close={() => setLink(null)} />}
      {forgetting && (
        <FormDialog
          title="Disconnect Microsoft 365?"
          submit="Disconnect"
          danger
          close={() => setForgetting(null)}
          action={async () => {
            await api("delete", "/api/v1/microsoft-tenants/{id}", { path: { id: forgetting.id } });
            setLink(null);
            notify("Microsoft 365 is disconnected.");
            await tenants.reload();
          }}
        >
          <p>We then no longer read mailboxes there. In the admin center of Microsoft the app stays in the list until somebody removes it.</p>
        </FormDialog>
      )}
    </div>
  );
}

function Consent({ link, close }: { link: Link; close: () => void }) {
  const right = atMicrosoft(link.url);
  return (
    <Dialog title="Allow it at Microsoft" close={close}>
      {right ? (
        <>
          <p>
            Sign in there as an administrator of the company and accept. If somebody else is the administrator, send them this link. It works
            once, until {dateTime(link.expires_at)}.
          </p>
          <CopyValue label="Link for the administrator" value={link.url} />
          <p role="status" className="flex items-center gap-2 text-muted-foreground">
            <Spinner />
            Waiting for Microsoft. This window closes by itself.
          </p>
        </>
      ) : (
        <ErrorAlert>The answer had no link to Microsoft. Please ask your support.</ErrorAlert>
      )}
      <DialogActions>
        <Button variant="outline" onClick={close}>Close</Button>
        {right && (
          <a href={link.url} target="_blank" rel="noopener noreferrer" className={buttonLook()}>
            Open Microsoft
            <span className="sr-only">(opens in a new tab)</span>
          </a>
        )}
      </DialogActions>
    </Dialog>
  );
}

/** What the administrator runs at Microsoft, so that the app can read exactly these mailboxes. */
export function MicrosoftCommands({ tenant, customer, item }: {
  /** Absent: the only one there is. */
  tenant?: string | null;
  customer?: string;
  /** ID of the import. */
  item: string;
}) {
  const tenants = useApi("/api/v1/microsoft-tenants", tenant ? null : { query: { customer } });
  const id = tenant ?? tenants.data?.[0]?.id;
  const commands = useApi("/api/v1/microsoft-tenants/{id}/commands", id ? { path: { id }, query: { import: item } } : null);
  if (!id && !tenants.error) return null;
  return (
    <Card title="Commands for Microsoft" hint="They let us read exactly the mailboxes of this import, and no others.">
      <Loaded from={id ? commands : { ...tenants, data: undefined }}>
        {(data) => (
          <div className="space-y-4 text-sm">
            <ol className="max-w-prose list-decimal space-y-1 pl-5">
              <li>An administrator opens Windows PowerShell on a computer.</li>
              <li>They copy the commands, paste them there and sign in when they are asked.</li>
              <li>Microsoft can need up to an hour. Then choose “Check again” on this page.</li>
            </ol>
            <div className="flex items-start gap-1 rounded-lg border bg-muted/60 pr-0.5">
              <pre className="max-h-72 min-w-0 flex-1 overflow-auto p-3.5 font-mono text-[13px]" role="region" aria-label="Commands" tabIndex={0}>
                {data.commands}
              </pre>
              <CopyButton value={data.commands} label="the commands" />
            </div>
            {data.note && <p className="max-w-prose text-muted-foreground">{data.note}</p>}
          </div>
        )}
      </Loaded>
    </Card>
  );
}

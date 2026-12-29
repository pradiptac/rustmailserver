"use client";

import { useState } from "react";
import { FormDialog } from "../../../components/dialog";
import { Checkbox, ErrorAlert, Field, Select, SubmitButton, text, useSubmit } from "../../../components/form";
import type { CreatedAppPassword } from "../../../lib/api-types";
import { date } from "../../../lib/format";
import { ownerCall } from "../../../lib/session";
import { Alert } from "../../../ui/alert";
import { Button } from "../../../ui/button";
import { Disclosure } from "../../../ui/disclosure";
import { CopyValue } from "../../../features/mail/parts";
import { Proof, proofOf, Step, within, type Part, type State } from "./parts";

const MOST = 20;

/** One for each phone and mail program, because those cannot ask for a code. */
export function AppPasswords(props: Part) {
  const { state, changed, go, expired } = props;
  const [making, setMaking] = useState(false);
  const [made, setMade] = useState<CreatedAppPassword | null>(null);
  const [removing, setRemoving] = useState<State["app_passwords"][number] | "all" | null>(null);
  if (made) return <Made made={made} done={() => { changed(made.state); setMade(null); setMaking(false); }} />;
  if (making) return <Make {...props} back={() => setMaking(false)} done={setMade} />;
  const { imap, pop3, dav, sending } = state.may_use;
  const none = !imap && !pop3 && !dav && !sending;
  const list = state.app_passwords;
  return (
    <Step title="App passwords" hint="For phones and mail programs, such as Outlook. They cannot ask for a code, so each gets a password of its own." back={() => go("main")}>
      {list.length > 0 ? (
        <ul className="divide-y rounded-lg border text-sm">
          {list.map((item, index) => (
            <li key={item.id ?? index} className="flex items-center justify-between gap-3 px-3 py-2.5">
              <span className="min-w-0">
                <span className="block font-medium break-words">{item.description || "Without a name"}</span>
                <span className="block text-muted-foreground">
                  {[item.kind === "api_key" && "API key", item.created_at && `made on ${date(item.created_at)}`, item.expires_at && `works until ${date(item.expires_at)}`].filter(Boolean).join(", ")}
                </span>
              </span>
              {item.id && <Button variant="outline" size="sm" onClick={() => setRemoving(item)}>Remove<span className="sr-only"> {item.description || "the one without a name"}</span></Button>}
            </li>
          ))}
        </ul>
      ) : (
        <p className="text-sm">You have none yet.</p>
      )}
      {!state.app_passwords_allowed ? (
        <div className="space-y-3">
          <Alert tone="warning">Set up two-step sign-in first. Then you can make app passwords.</Alert>
          <Button size="lg" className="w-full" onClick={() => go("two-step")}>Set up two-step sign-in</Button>
        </div>
      ) : none ? (
        <Alert tone="info">Your company allows this mailbox only in webmail, so an app password would open nothing.</Alert>
      ) : list.length >= MOST ? (
        <Alert tone="info">{MOST} are the most. Remove one that you do not use any more.</Alert>
      ) : (
        <Button size="lg" className="w-full" onClick={() => setMaking(true)}>Make an app password</Button>
      )}
      {list.length > 1 && <Button variant="destructive" className="w-full" onClick={() => setRemoving("all")}>Remove all of them</Button>}
      {removing && (
        <FormDialog
          title={removing === "all" ? "Remove all app passwords?" : `Remove “${removing.description || "Without a name"}”?`}
          submit={removing === "all" ? "Remove all" : "Remove"}
          danger
          close={() => setRemoving(null)}
          action={async () => changed(await within(expired, () => ownerCall<State>("DELETE", removing === "all" ? "/app-passwords" : `/app-passwords/${encodeURIComponent(removing.id ?? "")}`)))}
        >
          <p>{removing === "all" ? "All phones and mail programs that use one are" : "The phone or program that uses it is"} signed out within seconds. You can make a new one at any time.</p>
        </FormDialog>
      )}
    </Step>
  );
}

function Make({ state, expired, back, done }: Part & { back: () => void; done: (made: CreatedAppPassword) => void }) {
  const { onSubmit, pending, fields, message } = useSubmit(async (data) => {
    const days = Number(text(data, "days")) || null;
    done(await within(expired, () => ownerCall<CreatedAppPassword>("POST", "/app-passwords", { description: text(data, "description").trim(), days, ...proofOf(data) })));
  });
  return (
    <Step title="Make an app password" back={pending ? undefined : back}>
      <form method="post" onSubmit={onSubmit} className="space-y-4">
        <ErrorAlert>{message}</ErrorAlert>
        <Field label="Where will you use it?" name="description" placeholder="My phone" hint="So that you know later which one to remove." maxLength={60} autoComplete="off" error={fields.description} required />
        <Select label="How long does it work?" name="days" error={fields.days} defaultValue="">
          <option value="">Until I remove it</option>
          <option value="365">One year</option>
          <option value="90">90 days</option>
          <option value="7">One week</option>
        </Select>
        <Proof code={state.two_step} fields={fields} address={state.address} />
        <SubmitButton pending={pending}>{pending ? "Making it, up to 20 seconds…" : "Make the password"}</SubmitButton>
      </form>
    </Step>
  );
}

const Steps = ({ children }: { children: string[] }) => <ol className="list-decimal space-y-1.5 pl-5">{children.map((line) => <li key={line}>{line}</li>)}</ol>;

function Made({ made, done }: { made: CreatedAppPassword; done: () => void }) {
  const { mail_server: server, may_use: use } = made.state;
  const mail = use.imap || use.pop3;
  const { onSubmit, pending } = useSubmit(async () => done());
  return (
    <Step title="Your app password" hint="Enter it now on the phone or in the program. You will not see it again.">
      <CopyValue label="User name" value={made.address} />
      <CopyValue label="App password" value={made.password} hint="Where a password is asked for, enter this one and not that of your mailbox." />
      <div className="space-y-2">
        <h2 className="text-sm font-medium">Where do I type it?</h2>
        {mail && (
          <>
            <Disclosure name="where" title="iPhone or iPad" className="text-sm">
              <Steps>{["Open Settings, then Apps, Mail, Mail Accounts, Add Account, Other.", "Choose Add Mail Account.", "Enter your name, the user name above as email address, and the app password.", "If the mailbox is there already: open it in the list, press the address again and replace the password."]}</Steps>
            </Disclosure>
            <Disclosure name="where" title="Android phone" className="text-sm">
              <Steps>{["Open the Gmail app and press your picture at the top.", "Choose Add another account, then Other.", "Enter the user name above, choose Personal (IMAP), and enter the app password.", "If the mailbox is there already: the app asks for the password by itself. Enter the app password."]}</Steps>
            </Disclosure>
            <Disclosure name="where" title="Outlook, Thunderbird or another program" className="text-sm">
              <Steps>{["Add an account, or open the settings of the one that is there.", "Enter the user name above and, as password, the app password.", "Let the program save the password."]}</Steps>
            </Disclosure>
          </>
        )}
        {use.dav && (
          <Disclosure name="where" title="Calendar and contacts" className="text-sm">
            <Steps>{["On an iPhone: Settings, Apps, Calendar, Calendar Accounts, Add Account, Other, Add CalDAV Account. For contacts the same under Contacts, with CardDAV.", "On Android an extra app is needed, such as DAVx5.", `Enter ${server ? `the server ${server},` : "the name of the server,"} the user name above and the app password.`]}</Steps>
          </Disclosure>
        )}
        <Disclosure name="where" title="It asks for a server" className="text-sm">
          {server ? (
            <div className="space-y-3">
              <CopyValue label="Server, for incoming and outgoing mail" value={server} />
              <ul className="list-disc space-y-1 pl-5">
                {use.imap && <li>Incoming mail (IMAP): port 993, with SSL/TLS</li>}
                {use.pop3 && <li>Incoming mail (POP3): port 995, with SSL/TLS</li>}
                {use.sending && <li>Outgoing mail (SMTP): port 465, with SSL/TLS, same user name and password</li>}
              </ul>
            </div>
          ) : (
            <p>The administrator of your company can tell you its name: it is on the page of your mailbox under “Set up a mail program”.</p>
          )}
        </Disclosure>
      </div>
      <form method="post" onSubmit={onSubmit} className="space-y-4">
        <Checkbox label="I have entered it or saved it" required />
        <SubmitButton pending={pending}>Done</SubmitButton>
      </form>
    </Step>
  );
}

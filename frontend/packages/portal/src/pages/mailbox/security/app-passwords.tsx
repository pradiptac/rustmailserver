"use client";

import { useState, type ReactNode } from "react";
import { FormDialog } from "../../../components/dialog";
import { Checkbox, ErrorAlert, Field, Select, SubmitButton, text, useSubmit } from "../../../components/form";
import type { CreatedAppPassword } from "../../../lib/api-types";
import { date } from "../../../lib/format";
import { ownerCall } from "../../../lib/session";
import { Alert } from "../../../ui/alert";
import { Button } from "../../../ui/button";
import { Disclosure } from "../../../ui/disclosure";
import { CopyValue } from "../../../features/mail/parts";
import { AndroidByHand, IphoneByHand, phonesCan, Steps } from "../../../features/mail/phone-help";
import { Proof, proofOf, Step, within, type Part, type State } from "./parts";

export const MOST = 20;

/** One for each phone and mail program, because those cannot ask for a code. */
export function AppPasswords(props: Part) {
  const { state, changed, go, expired } = props;
  const [making, setMaking] = useState(false);
  const [made, setMade] = useState<CreatedAppPassword | null>(null);
  const [removing, setRemoving] = useState<State["app_passwords"][number] | "all" | null>(null);
  if (made) return <Made made={made} done={() => { changed(made.state); setMade(null); setMaking(false); }} />;
  if (making) return <Make {...props} back={() => setMaking(false)} done={setMade} />;
  const { imap, pop3, dav, active_sync, sending } = state.may_use;
  const none = !imap && !pop3 && !dav && !active_sync && !sending;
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

export function Make({ state, expired, title = "Make an app password", hint, name, exchange = false, back, done }: Part & {
  title?: string;
  hint?: ReactNode;
  /** What stands there at first as the place where it is used. */
  name?: string;
  /** For an account of the kind "Exchange": no other app password works there. */
  exchange?: boolean;
  back: () => void;
  done: (made: CreatedAppPassword) => void | Promise<void>;
}) {
  const { onSubmit, pending, fields, message } = useSubmit(async (data) => {
    const days = Number(text(data, "days")) || null;
    await done(await within(expired, () => ownerCall<CreatedAppPassword>("POST", "/app-passwords", { description: text(data, "description").trim(), days, active_sync: exchange, ...proofOf(data) })));
  });
  return (
    <Step title={title} hint={hint} back={pending ? undefined : back}>
      <form method="post" onSubmit={onSubmit} className="space-y-4">
        <ErrorAlert>{message}</ErrorAlert>
        <Field label="Where will you use it?" name="description" defaultValue={name} placeholder="My phone" hint="So that you know later which one to remove." maxLength={60} autoComplete="off" error={fields.description} required />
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

function Made({ made, done }: { made: CreatedAppPassword; done: () => void }) {
  const { mail_server: server, may_use: use, phones } = made.state;
  const mail = use.imap || use.pop3;
  // This one does not work for Exchange. "Set up a phone" makes one that does.
  const others = { ...phones, active_sync: null };
  const { onSubmit, pending } = useSubmit(async () => done());
  return (
    <Step title="Your app password" hint="Enter it now on the phone or in the program. You will not see it again.">
      <CopyValue label="User name" value={made.address} />
      <CopyValue label="App password" value={made.password} hint="Where a password is asked for, enter this one and not that of your mailbox." />
      <div className="space-y-2">
        <h2 className="text-sm font-medium">Where do I type it?</h2>
        {phonesCan(others) && (
          <>
            <Disclosure name="where" title="iPhone or iPad" className="text-sm"><IphoneByHand phones={others} named /></Disclosure>
            <Disclosure name="where" title="Android phone" className="text-sm"><AndroidByHand phones={others} named /></Disclosure>
          </>
        )}
        {mail && (
          <Disclosure name="where" title="Outlook, Thunderbird or another program" className="text-sm">
            <Steps>{["Add an account, or open the settings of the one that is there.", "Enter the user name above and, as password, the app password.", "Let the program save the password."]}</Steps>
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

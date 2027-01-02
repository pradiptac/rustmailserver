"use client";

import { Copy, Download, Printer, Smartphone } from "lucide-react";
import { QRCodeSVG } from "qrcode.react";
import { useEffect, useState } from "react";
import { Checkbox, ErrorAlert, SubmitButton, useSubmit } from "../../../components/form";
import type { MailboxRecoveryCodes, SentTo, TwoStepToSetUp } from "../../../lib/api-types";
import { dateTime, longDate } from "../../../lib/format";
import { codeOf } from "../../../lib/failure";
import { ownerCall } from "../../../lib/session";
import { Alert } from "../../../ui/alert";
import { Button, buttonLook } from "../../../ui/button";
import { Disclosure } from "../../../ui/disclosure";
import { CopyValue } from "../../../features/mail/parts";
import { CodeList } from "../../mfa-setup";
import { CodeField, digits, Name, NewPassword, newPasswordOf, Proof, proofOf, Step, within, wrong, type Part } from "./parts";

const TITLE = "Set up two-step sign-in";
/** With the new password after a lost phone, the API ends all app passwords: they may be on that phone. */
const endingWith = (state: Part["state"]) => (state.recovering ? state.app_passwords.length : 0);

function AppPasswordsEnd({ count }: { count: number }) {
  return (
    <Alert tone="warning">
      {count === 1 ? "Your app password ends" : `Your ${count} app passwords end`} as well when you turn it on. Mail programs and phones that use {count === 1 ? "it" : "them"} then stop until you
      make new ones. That is the last step here.
    </Alert>
  );
}

/** With a phone that the owner has at hand; the API says what else it wants to see. */
export function SetUp(props: Part) {
  const { state, go, changed } = props;
  const [setup, setSetup] = useState<TwoStepToSetUp | null>(null);
  const [codes, setCodes] = useState<MailboxRecoveryCodes | null>(null);
  const [saved, setSaved] = useState(false);
  const [over, setOver] = useState(false);
  // Afterwards the API knows nothing of them any more.
  const [ended] = useState(() => endingWith(state));
  if (codes && !saved) return <Codes address={state.address} codes={codes.recovery_codes} step="Step 3 of 3" done={() => { setSaved(true); changed(codes.state); }} />;
  if (codes) return <Ready {...props} ended={ended} />;
  if (setup) return <Scan {...props} setup={setup} done={setCodes} again={(late) => { setOver(late); setSetup(null); }} />;
  const back = () => go("main");
  if (state.proof === "administrator") {
    return (
      <Step title={TITLE} back={back}>
        <div className="space-y-3 text-sm">
          <p>For your safety the password alone is not enough to do this now, and we know no private address of yours.</p>
          <p className="font-medium">Ask the administrator of your company for a link.</p>
          <p className="text-muted-foreground">You get it by email or in a message. Open it, enter the password of your mailbox, and go on here. Mail for you still arrives and is kept.</p>
        </div>
      </Step>
    );
  }
  if (state.proof === "mailbox" || state.proof === "private") return <AskForLink {...props} />;
  return <Begin {...props} back={back} late={over} started={setSetup} />;
}

function AskForLink({ state, go, expired }: Part) {
  const [sent, setSent] = useState<SentTo | null>(null);
  const { onSubmit, pending, message } = useSubmit(async () => setSent(await within(expired, () => ownerCall<SentTo>("POST", "/two-step/link", {}))));
  const there = state.proof === "private" ? state.recovery_hint ?? "your private address" : state.address;
  const back = () => go("main");
  if (sent) {
    return (
      <Step key="sent" title="Look into your email" back={back}>
        <Alert tone="success">We sent an email to {sent.hint ?? there}.</Alert>
        <div className="space-y-2 text-sm">
          <p>{sent.to === "private" ? "Open your private mail" : "Open your webmail or your mail program"} and press the link in this email. It works for one hour, and only once.</p>
          <p className="text-muted-foreground">No email after a few minutes? Look in the spam folder. You can close this page.</p>
        </div>
      </Step>
    );
  }
  return (
    <Step key="ask" title={TITLE} hint="You need your phone and about five minutes." back={back}>
      <div className="space-y-2 text-sm">
        <p>First we make sure that it is you, and not somebody who found out your password: we send a link to <Name>{there}</Name>.</p>
      </div>
      <form method="post" onSubmit={onSubmit} className="space-y-4">
        <ErrorAlert>{message}</ErrorAlert>
        <SubmitButton pending={pending}>Send me the link</SubmitButton>
      </form>
    </Step>
  );
}

function Begin({ state, expired, back, late, started }: Part & { back: () => void; late: boolean; started: (setup: TwoStepToSetUp) => void }) {
  const { onSubmit, pending, fields, message } = useSubmit(async (data) => {
    const new_password = state.recovering ? newPasswordOf(data) : undefined;
    started(await within(expired, () => ownerCall<TwoStepToSetUp>("POST", "/two-step/begin", { ...proofOf(data), new_password })));
  });
  const other = state.two_step || state.recovering;
  const ends = endingWith(state);
  return (
    <Step
      title={other ? "Move to another phone" : TITLE}
      hint={state.recovering ? "Your recovery code was right. Now set up another phone and choose a new password." : "Step 1 of 3. You need your phone and about five minutes."}
      back={back}
    >
      {late && <Alert tone="warning">That took more than 15 minutes, so we begin again. Remove the entry that you have just made in the app.</Alert>}
      <div className="space-y-2 text-sm">
        <p className="font-medium">Install an app for codes on {other ? "the new" : "your"} phone, if you have none.</p>
        <p className="text-muted-foreground">
          Good and free ones are <strong className="font-medium text-foreground">Google Authenticator</strong> and <strong className="font-medium text-foreground">Microsoft Authenticator</strong>. You find them in the
          App Store or Google Play. It needs no account and works without internet.
        </p>
      </div>
      <form method="post" onSubmit={onSubmit} className="space-y-4 border-t pt-5">
        <ErrorAlert>{message}</ErrorAlert>
        {state.recovering && <p className="text-sm">Whoever took your phone may know the password as well, so it is replaced.</p>}
        {ends > 0 && <AppPasswordsEnd count={ends} />}
        <Proof code={state.proof === "code"} fields={fields} address={state.address} />
        {state.recovering && <NewPassword fields={fields} />}
        <SubmitButton pending={pending}>I have the app, continue</SubmitButton>
      </form>
      {state.proof === "code" && <p className="text-sm text-muted-foreground">The code has to come from the old phone. If you have lost it, sign out here and choose “Lost your phone?” on the first page.</p>}
    </Step>
  );
}

function Scan({ state, setup, done, again, expired }: Part & { setup: TwoStepToSetUp; done: (codes: MailboxRecoveryCodes) => void; again: (late: boolean) => void }) {
  const { onSubmit, pending, fields, message } = useSubmit(async (data) => {
    try {
      done(await within(expired, () => ownerCall<MailboxRecoveryCodes>("POST", "/two-step/confirm", { code: digits(data) })));
    } catch (failure) {
      if (codeOf(failure) === "INVALID_CODE") throw wrong("code", "This code is not right. Take the one that the app shows now: it changes every 30 seconds. If it goes on, check that the time on your phone is right.");
      if (codeOf(failure) === "CONFLICT" && new Date(setup.expires_at) <= new Date()) return again(true);
      throw failure;
    }
  });
  const ends = endingWith(state);
  return (
    <Step title="Connect the app" hint="Step 2 of 3. Open the app on your phone, press + and choose “Scan a QR code”." back={() => again(false)}>
      {/* Scanners need dark on light, whatever the theme is. */}
      <div className="flex justify-center rounded-xl border bg-white p-4">
        <QRCodeSVG value={setup.url} size={200} title={`QR code for the app, for ${state.address}`} />
      </div>
      {/* Nobody can scan the screen of the phone with the phone itself. */}
      <div className="hidden space-y-2 text-sm pointer-coarse:block">
        <p>You read this on the phone that has the app?</p>
        <a href={setup.url} className={buttonLook({ variant: "outline", size: "lg", className: "w-full" })}><Smartphone aria-hidden />Open the app on this phone</a>
      </div>
      <Disclosure title="It does not work?" className="text-sm">
        <div className="space-y-3">
          <p>Choose “Enter a setup key” in the app, and copy these two into it. If it asks for a kind, take “Time based”.</p>
          <CopyValue label="Name" value={state.address} />
          <CopyValue label="Key" value={setup.secret} />
        </div>
      </Disclosure>
      <form method="post" onSubmit={onSubmit} className="space-y-4">
        <ErrorAlert>{message}</ErrorAlert>
        <CodeField label="Code that the app shows now" error={fields.code} hint="Six digits." />
        {ends > 0 && <AppPasswordsEnd count={ends} />}
        <SubmitButton pending={pending}>{pending ? "Turning it on, up to 20 seconds…" : "Turn on two-step sign-in"}</SubmitButton>
      </form>
      <p className="text-sm text-muted-foreground">Everybody who is signed in with your password is then signed out, on every device. This step works until {dateTime(setup.expires_at)}.</p>
    </Step>
  );
}

/** Shown once: they are the way back if the phone is gone. */
export function Codes({ address, codes, step, done }: { address: string; codes: string[]; step?: string; done: () => void }) {
  const [copied, setCopied] = useState<string | null>(null);
  const content = () => `Recovery codes for ${address}, ${longDate(new Date().toISOString())}\nEach works once.\n\n${codes.join("\n")}\n`;
  const copy = () => void navigator.clipboard.writeText(content()).then(
    () => setCopied("Copied."),
    () => setCopied("Copying is blocked. Save them as a file, or write them down."),
  );
  function download() {
    const url = URL.createObjectURL(new Blob([content()], { type: "text/plain" }));
    const link = document.createElement("a");
    link.href = url;
    link.download = "recovery-codes.txt";
    link.click();
    setTimeout(() => URL.revokeObjectURL(url), 1000);
    setCopied("Saved as recovery-codes.txt. Keep the file where only you find it.");
  }
  useEffect(() => {
    // Gone forever, and people press "back" on a phone without thinking.
    const ask = (event: BeforeUnloadEvent) => event.preventDefault();
    window.addEventListener("beforeunload", ask);
    return () => window.removeEventListener("beforeunload", ask);
  }, []);
  return (
    <Step title="Save your recovery codes" hint={<>{step && `${step}. `}If you lose your phone, one of these codes lets you in. Each works once. You will not see them again.</>}>
      {/* On paper nothing else says it, and people have more than one mailbox. */}
      <p className="text-sm">Mailbox: <Name>{address}</Name></p>
      <CodeList codes={codes} />
      <div className="grid gap-2 sm:grid-cols-3 print:hidden">
        <Button variant="outline" onClick={copy}><Copy aria-hidden />Copy</Button>
        <Button variant="outline" onClick={download}><Download aria-hidden />Save as file</Button>
        <Button variant="outline" onClick={() => window.print()}><Printer aria-hidden />Print</Button>
      </div>
      <p role="status" className={copied ? "text-sm" : "sr-only"}>{copied}</p>
      <p className="text-sm text-muted-foreground">Keep them on paper or in a password manager, not only on the phone and not in this mailbox.</p>
      <form method="post" className="space-y-4 print:hidden" onSubmit={(event) => { event.preventDefault(); done(); }}>
        <Checkbox label="I saved the codes in a safe place" required />
        <SubmitButton pending={false}>Continue</SubmitButton>
      </form>
    </Step>
  );
}

function Ready({ state, go, ended }: Part & { ended: number }) {
  const programs = state.may_use.imap || state.may_use.pop3 || state.may_use.dav || state.may_use.active_sync || state.may_use.sending;
  return (
    <Step title="Two-step sign-in is on">
      <Alert role="status" tone="success">From now on webmail asks for the password and a code from your app.</Alert>
      {programs && ended > 0 ? (
        <Alert tone="warning">
          <p className="font-medium">{ended === 1 ? "Your old app password has ended." : `Your ${ended} old app passwords have ended.`}</p>
          <p>Phones and mail programs that used {ended === 1 ? "it" : "them"} get no mail now. Make a new app password for each of them and enter it there.</p>
        </Alert>
      ) : programs && (
        <div className="space-y-2 text-sm">
          <p className="font-medium">Do you read this mailbox on a phone or in a mail program?</p>
          <p>They cannot ask for a code. Make an app password for each of them and enter it there instead of your password.</p>
        </div>
      )}
      <div className="grid gap-2">
        {programs && <Button size="lg" onClick={() => go("app-passwords")}>Make an app password</Button>}
        <a href={state.webmail_url} rel="noopener" className={buttonLook({ variant: programs ? "outline" : "default", size: "lg" })}>Go to webmail</a>
        <Button variant="ghost" onClick={() => go("main")}>Back to the overview</Button>
      </div>
    </Step>
  );
}

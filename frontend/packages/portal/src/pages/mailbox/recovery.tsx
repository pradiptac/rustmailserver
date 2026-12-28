"use client";

import { useEffect, useRef, useState, type ReactNode } from "react";
import { ErrorAlert, Field, SubmitButton, text, useSubmit } from "../../components/form";
import { Loading } from "../../components/ui";
import type { Data } from "../../lib/api";
import type { RecoveryLink as AddressLink } from "../../lib/api-types";
import { useLinkToken } from "../../lib/link-token";
import { longDate } from "../../lib/format";
import { publicCall } from "../../lib/session";
import { Alert } from "../../ui/alert";
import { Title } from "../title";
import { ForgotLink, Opened, RecoveryLink, WithLink } from "./opened";

const OPEN = "/api/v1/mailbox-recovery/open";
const RECOVERY = "Private address for a forgotten password";
const AGAIN = <p><RecoveryLink>Ask for a new link</RecoveryLink></p>;
const Name = ({ children }: { children: ReactNode }) => <strong className="font-medium wrap-anywhere text-foreground">{children}</strong>;

/** The private address for a forgotten password: asked for with the address of the mailbox, chosen with the link that arrives in it. */
export function RecoveryAddress() {
  const token = useLinkToken();
  if (token === undefined) return <Loading />;
  if (!token) return <AskForLink />;
  return (
    <Opened<AddressLink> key={token} token={token} endpoint={OPEN} title={RECOVERY} help={AGAIN}>
      {(link) => <ChooseAddress token={token} link={link} />}
    </Opened>
  );
}

/** What was sent takes the place of the form, and gets the focus. */
function Sent({ title, children }: { title: string; children: ReactNode }) {
  const box = useRef<HTMLDivElement>(null);
  useEffect(() => box.current?.focus(), []);
  return (
    <>
      <Title>{title}</Title>
      <div ref={box} tabIndex={-1} className="space-y-4 text-sm">{children}</div>
    </>
  );
}

function AskForLink() {
  const [address, setAddress] = useState<string | null>(null);
  const { onSubmit, pending, fields, message } = useSubmit(async (data) => {
    const typed = text(data, "address").trim();
    await publicCall("/api/v1/mailbox-recovery/request", { address: typed });
    setAddress(typed);
  });
  if (address) {
    return (
      <Sent title="Look into your mailbox">
        <Alert tone="success">If the mailbox {address} exists here, an email with a link has arrived in it.</Alert>
        <p>Open your webmail or your mail program, and press the link in this email. It works for one hour.</p>
      </Sent>
    );
  }
  return (
    <>
      <Title hint="If you forget the password of your mailbox, a code goes to a private address of yours. Add or change it here.">
        {RECOVERY}
      </Title>
      <form method="post" onSubmit={onSubmit} className="space-y-4">
        <ErrorAlert>{message}</ErrorAlert>
        <Field
          label="Address of your mailbox"
          name="address"
          type="email"
          autoComplete="username"
          placeholder="name@company.com"
          hint="First we send a link into this mailbox, so that nobody else can do this for you."
          error={fields.address}
          required
          autoFocus
        />
        <SubmitButton pending={pending}>Send me a link</SubmitButton>
      </form>
      <p className="border-t pt-5 text-sm text-muted-foreground">You cannot open the mailbox now? <ForgotLink /></p>
    </>
  );
}

function ChooseAddress({ token, link }: { token: string; link: AddressLink }) {
  const [email, setEmail] = useState<string | null>(null);
  const { onSubmit, pending, fields, message } = useSubmit(async (data) => {
    const typed = text(data, "email").trim();
    await publicCall("/api/v1/mailbox-recovery/change", { token, email: typed });
    setEmail(typed);
  });
  if (email) {
    return (
      <Sent title="Confirm the private address">
        <Alert tone="success">We sent an email to {email}.</Alert>
        <p>Open it there and press the link within 24 hours. The private address counts only then.</p>
      </Sent>
    );
  }
  return (
    <>
      <Title hint={<>For the mailbox <Name>{link.address}</Name>. {link.email_hint && <>Now it is <Name>{link.email_hint}</Name>.</>}</>}>
        {RECOVERY}
      </Title>
      <form method="post" onSubmit={onSubmit} className="space-y-4">
        <ErrorAlert>{message}</ErrorAlert>
        <Field
          label={link.email_hint ? "New private address" : "Your private address"}
          name="email"
          type="email"
          autoComplete="off"
          placeholder="name@example.org"
          hint="Only one that nobody else reads: whoever can read it can open your mailbox. It cannot be an address of your company."
          error={fields.email}
          required
          autoFocus
        />
        <SubmitButton pending={pending}>Send a link there</SubmitButton>
      </form>
    </>
  );
}

/** It takes a click: programs that check emails open links, but press no buttons. */
function Press<T>({ token, endpoint, button, children, done }: { token: string; endpoint: string; button: string; children: ReactNode; done: (answer: T) => ReactNode }) {
  const [finished, setFinished] = useState<{ answer: T }>();
  const { onSubmit, pending, message } = useSubmit(async () => {
    setFinished({ answer: await publicCall<T>(endpoint, { token }) });
  });
  if (finished) return done(finished.answer);
  return (
    <form method="post" onSubmit={onSubmit} className="space-y-4 text-sm">
      {children}
      <ErrorAlert>{message}</ErrorAlert>
      <SubmitButton pending={pending}>{button}</SubmitButton>
    </form>
  );
}

const CONFIRM = "Confirm your private address";
export function ConfirmRecovery() {
  return (
    <WithLink title={CONFIRM} help={AGAIN}>
      {(token) => (
        <Opened<AddressLink> token={token} endpoint={OPEN} title={CONFIRM} help={AGAIN}>
          {({ address, email_hint: hint }) => (
            <Press<Data<"/api/v1/mailbox-recovery/confirm", "post">>
              token={token}
              endpoint="/api/v1/mailbox-recovery/confirm"
              button="Confirm private address"
              done={(now) => <Confirmed address={address} {...now} />}
            >
              <Title hint={<>Codes for a forgotten password of <Name>{address}</Name> then go to <Name>{hint ?? "this private address"}</Name>.</>}>{CONFIRM}</Title>
              <p>You did not ask for this? Then close this page, and nothing changes.</p>
            </Press>
          )}
        </Opened>
      )}
    </WithLink>
  );
}

function Confirmed({ address, email_hint: hint, usable_from: from }: { address: string } & Data<"/api/v1/mailbox-recovery/confirm", "post">) {
  // As it was when the page came: it does not change while somebody reads.
  const [waits] = useState(() => new Date(from) > new Date());
  return (
    <Sent title="The private address is confirmed">
      {waits ? (
        <>
          <Alert tone="info">
            Codes go to {hint} from {longDate(from)}. Until then only your administrator can help with a forgotten password.
          </Alert>
          <p>You have to wait so that a thief with your password could not use a new private address against you at once.</p>
        </>
      ) : (
        <Alert tone="success">It works from now on. If you forget the password of {address}, codes go to {hint}.</Alert>
      )}
      <p>The administrators of your company were told.</p>
    </Sent>
  );
}

const UNDO = "Take the change back";
export function UndoRecovery() {
  const help = <p>If the private address is still wrong, <RecoveryLink>choose the right one</RecoveryLink> or ask the administrator of your company.</p>;
  return (
    <WithLink title={UNDO} help={help}>
      {(token) => (
        <Opened<AddressLink> token={token} endpoint={OPEN} title={UNDO} help={help}>
          {({ address, email_hint: hint }) => (
            <Press
              token={token}
              endpoint="/api/v1/mailbox-recovery/undo"
              button="Take the change back"
              done={() => (
                <Sent title="The change was taken back">
                  <Alert tone="success">Codes for a forgotten password of {address} go to {hint ?? "the private address from before"} again.</Alert>
                  <p>
                    You did not make the change? Then somebody else can read your mailbox. Choose a new password now, and tell the administrator of
                    your company.
                  </p>
                  <p><ForgotLink /></p>
                </Sent>
              )}
            >
              <Title hint={<>Somebody has changed where codes for a forgotten password of <Name>{address}</Name> go.</>}>{UNDO}</Title>
              <p>If this was not you, take it back: codes then go to {hint ? <Name>{hint}</Name> : "the private address from before"} again.</p>
              <p>If it was you, close this page.</p>
            </Press>
          )}
        </Opened>
      )}
    </WithLink>
  );
}

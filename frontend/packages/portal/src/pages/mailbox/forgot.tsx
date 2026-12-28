"use client";

import { useState } from "react";
import { ErrorAlert, Field, SubmitButton, text, useSubmit } from "../../components/form";
import type { LinkToken } from "../../lib/api-types";
import { ApiFailure, publicCall } from "../../lib/session";
import { Alert } from "../../ui/alert";
import { Button } from "../../ui/button";
import { Title } from "../title";
import { RecoveryLink } from "./opened";
import { MailboxPassword } from "./password";

/** The owner of a mailbox has forgotten its password: a code goes to an address that was confirmed before. */
export function ForgotMailboxPassword() {
  const [address, setAddress] = useState<string | null>(null);
  const [token, setToken] = useState<string | null>(null);
  if (token) return <MailboxPassword token={token} />;
  if (address) return <EnterCode address={address} done={setToken} back={() => setAddress(null)} />;
  return <AskForCode done={setAddress} />;
}

const ask = (address: string) => publicCall("/api/v1/mailbox-password/forgot", { address });

function AskForCode({ done }: { done: (address: string) => void }) {
  const { onSubmit, pending, fields, message } = useSubmit(async (data) => {
    const address = text(data, "address").trim();
    await ask(address);
    done(address);
  });
  return (
    <>
      <Title hint="We send a code to the private address that you confirmed for your mailbox.">Forgot the password of your mailbox?</Title>
      <form method="post" onSubmit={onSubmit} className="space-y-4">
        <ErrorAlert>{message}</ErrorAlert>
        <Field label="Address of your mailbox" name="address" type="email" autoComplete="username" placeholder="name@company.com" error={fields.address} required autoFocus />
        <SubmitButton pending={pending}>Send me a code</SubmitButton>
      </form>
      <div className="space-y-2 border-t pt-5 text-sm text-muted-foreground">
        <p>You have not confirmed a private address, or cannot read it now? Ask the administrator of your company. They can send you a link.</p>
        <p>You still know your password? <RecoveryLink>Add a private address for next time</RecoveryLink></p>
      </div>
    </>
  );
}

function EnterCode({ address, done, back }: { address: string; done: (token: string) => void; back: () => void }) {
  const [again, setAgain] = useState<"ready" | "sent">("ready");
  const { onSubmit, pending, fields, message } = useSubmit(async (data) => {
    try {
      const { token } = await publicCall<LinkToken>("/api/v1/mailbox-password/code", { address, code: text(data, "code").replace(/[\s-]/g, "") });
      done(token);
    } catch (failure) {
      if (failure instanceof ApiFailure && failure.code === "INVALID_CODE") {
        throw new ApiFailure(failure.status, failure.code, "", { code: "This code does not work. Check it, or ask for a new one. After 5 wrong tries it stops working." });
      }
      throw failure;
    }
  });
  const resend = useSubmit(async () => {
    setAgain("ready");
    await ask(address);
    setAgain("sent");
  });
  return (
    <>
      <Title hint={<>If <strong className="font-medium wrap-anywhere text-foreground">{address}</strong> has a confirmed private address, a code is on its way there.</>}>Enter the code</Title>
      <form method="post" onSubmit={onSubmit} className="space-y-4">
        <ErrorAlert>{message}</ErrorAlert>
        <Field
          label="Code from the email"
          name="code"
          inputMode="numeric"
          autoComplete="one-time-code"
          placeholder="1234 5678"
          maxLength={12}
          hint="8 digits. It works for 15 minutes, and only in this browser."
          error={fields.code}
          required
          autoFocus
        />
        <SubmitButton pending={pending}>Continue</SubmitButton>
      </form>
      <div className="space-y-3 border-t pt-5 text-sm">
        <p className="text-muted-foreground">
          No email after a few minutes? Look in the spam folder. If there is none, no private address was confirmed, or your company does not
          allow this way: ask your administrator.
        </p>
        <ErrorAlert>{resend.message}</ErrorAlert>
        <form method="post" onSubmit={resend.onSubmit} className="flex flex-wrap items-center gap-2">
          <Button type="submit" variant="outline" size="sm" aria-disabled={resend.pending}>Send a new code</Button>
          <Button variant="ghost" size="sm" onClick={back}>Another mailbox</Button>
        </form>
        <div role="status">{again === "sent" && <Alert tone="info">If possible, a new code is on its way. Only the newest one works.</Alert>}</div>
      </div>
    </>
  );
}

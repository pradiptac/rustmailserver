"use client";

import { useState, type ReactNode } from "react";
import { ErrorAlert, Field, SubmitButton, text, useSubmit } from "../../../components/form";
import type { SecurityLink } from "../../../lib/api-types";
import { dateTime } from "../../../lib/format";
import { codeOf } from "../../../lib/failure";
import { ownerCall } from "../../../lib/session";
import { Alert } from "../../../ui/alert";
import { Button } from "../../../ui/button";
import { Title } from "../../title";
import { ForgotLink } from "../opened";
import { CodeField, digits, Name, type State } from "./parts";

export const PAGE = "Security of my mailbox";

/** With the address and the password, and what the API asks for besides. */
export function SignIn({ link, note, done }: {
  /** Of an email or from the administrator. */
  link?: SecurityLink & { token: string };
  /** Why somebody is here again. */
  note?: ReactNode;
  done: (state: State) => void;
}) {
  const [second, setSecond] = useState<"code" | "recovery" | null>(null);
  const { onSubmit, pending, fields, message } = useSubmit(async (data) => {
    const password = text(data, "password");
    const code = second === "code" ? digits(data) : undefined;
    const recovery_code = second === "recovery" ? text(data, "recovery_code").trim().toLowerCase() : undefined;
    try {
      done(await ownerCall<State>("POST", "/open", link ? { token: link.token, password, code } : { address: text(data, "address").trim(), password, code, recovery_code }));
    } catch (failure) {
      if (codeOf(failure) !== "MFA_REQUIRED") throw failure;
      // The form stays as it is, with one field more, and that is where people go on.
      setSecond("code");
      requestAnimationFrame(() => document.querySelector<HTMLInputElement>("input[name=code]")?.focus());
    }
  });
  return (
    <>
      <Title
        hint={
          link ? (
            <>For the mailbox <Name>{link.address}</Name> at {link.product}. The link works until {dateTime(link.expires_at)}.</>
          ) : (
            "Two-step sign-in, passwords for your phone and mail programs, and the password itself. Sign in with the address and password of your mailbox."
          )
        }
      >
        {PAGE}
      </Title>
      {note && <Alert tone="info">{note}</Alert>}
      <form method="post" onSubmit={onSubmit} className="space-y-4">
        <ErrorAlert>{message}</ErrorAlert>
        {link ? (
          <input type="text" name="username" autoComplete="username" value={link.address} readOnly hidden />
        ) : (
          <Field label="Address of your mailbox" name="address" type="email" autoComplete="username" placeholder="name@company.com" error={fields.address} required autoFocus />
        )}
        <Field label="Password of your mailbox" name="password" type="password" autoComplete="current-password" error={fields.password} required autoFocus={Boolean(link)} />
        {second === "code" && (
          <div className="space-y-2">
            <p role="status" className="text-sm">The password is right. Now the second step.</p>
            <CodeField error={fields.code} hint="Six digits. Open the app on your phone, such as Google Authenticator." />
          </div>
        )}
        {second === "recovery" && (
          <Field
            label="Recovery code"
            name="recovery_code"
            autoComplete="off"
            autoCapitalize="none"
            spellCheck={false}
            placeholder="xxxx-xxxx-xxxx-xxxx"
            hint="One of the ten codes that you saved when you set up two-step sign-in. It works once."
            error={fields.recovery_code}
            required
            autoFocus
          />
        )}
        <SubmitButton pending={pending}>{second ? "Continue" : "Sign in"}</SubmitButton>
      </form>
      <div className="space-y-2 border-t pt-5 text-sm">
        {second === "recovery" ? (
          <>
            <p className="text-muted-foreground">You then set up two-step sign-in on another phone and choose a new password. No recovery codes? Ask the administrator of your company for a link.</p>
            <Button variant="link" className="min-h-6" onClick={() => setSecond(null)}>I have my phone</Button>
          </>
        ) : link ? (
          <p className="text-muted-foreground">You do not know the password? <ForgotLink /></p>
        ) : (
          <>
            <p><ForgotLink /></p>
            <Button variant="link" className="min-h-6" onClick={() => setSecond("recovery")}>Lost your phone? Use a recovery code</Button>
          </>
        )}
      </div>
    </>
  );
}

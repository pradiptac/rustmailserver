"use client";

import { ArrowLeft } from "lucide-react";
import { useEffect, useRef, useState, type ReactNode } from "react";
import { Field, text } from "../../../components/form";
import type { MailboxSecurity as State } from "../../../lib/api-types";
import { codeOf } from "../../../lib/failure";
import { ApiFailure, errorText } from "../../../lib/session";
import { Button } from "../../../ui/button";
import { Title } from "../../title";

export type { State };
export type View = "main" | "two-step" | "app-passwords" | "password" | "codes" | "phone" | "phones";
export type Part = {
  state: State;
  /** Shows what the API says now. */
  changed: (state: State) => void;
  go: (view: View) => void;
  /** The quarter of an hour is over. */
  expired: () => void;
};

export const Name = ({ children }: { children: ReactNode }) => <strong className="font-medium wrap-anywhere text-foreground">{children}</strong>;

/** One step of the page. What was there before is gone, so the heading gets the focus and is read aloud. */
export function Step({ title, hint, back, children }: { title: ReactNode; hint?: ReactNode; back?: () => void; children: ReactNode }) {
  const heading = useRef<HTMLHeadingElement>(null);
  useEffect(() => {
    heading.current?.focus({ preventScroll: true });
    window.scrollTo(0, 0);
  }, []);
  return (
    <>
      {back && (
        <Button variant="link" className="min-h-6 text-sm text-muted-foreground" onClick={back}>
          <ArrowLeft aria-hidden />
          Back
        </Button>
      )}
      <Title ref={heading} tabIndex={-1} hint={hint}>{title}</Title>
      {children}
    </>
  );
}

export const wrong = (field: string, message: string) => new ApiFailure(0, "INVALID", "", { [field]: message });

/** After a few minutes the API wants to see the password again. Everything else goes back to the form. */
export async function within<T>(expired: () => void, request: () => Promise<T>): Promise<T> {
  try {
    return await request();
  } catch (error) {
    if (codeOf(error) === "UNAUTHENTICATED") expired();
    // Asked for without having been shown: two-step sign-in was set up elsewhere since.
    if (codeOf(error) === "MFA_REQUIRED") throw wrong("code", "Enter the code that your app shows now.");
    throw error;
  }
}

/** What proves that it is the owner, for everything that changes something. */
export function Proof({ code, fields, address }: { code: boolean; fields: Record<string, string>; address: string }) {
  // The field for the code can turn out to be needed only when the API says so. Then it stays.
  const [asks, setAsks] = useState(code);
  if (fields.code && !asks) setAsks(true);
  return (
    <>
      <input type="text" name="username" autoComplete="username" value={address} readOnly hidden />
      <Field label="Password of your mailbox" name="password" type="password" autoComplete="current-password" error={fields.password} required />
      {asks && <CodeField error={fields.code} hint="Six digits from the app on your phone." />}
    </>
  );
}

export const CodeField = ({ label = "Code from your app", error, hint }: { label?: string; error?: string; hint?: string }) => (
  <Field label={label} name="code" inputMode="numeric" autoComplete="one-time-code" pattern="[0-9 ]{6,7}" title="Six digits" hint={hint} error={error} required />
);

export const digits = (data: FormData) => text(data, "code").replace(/\s/g, "") || undefined;
/** Spaces are allowed in a password, also at its ends. */
export const proofOf = (data: FormData) => ({ password: text(data, "password"), code: digits(data) });

/** Twice, because nobody sees what they type. */
export function NewPassword({ fields }: { fields: Record<string, string> }) {
  return (
    <div data-together className="space-y-4">
      <Field label="New password" name="new_password" type="password" autoComplete="new-password" hint="At least 12 characters. Several unrelated words work well." error={fields.new_password} minLength={12} maxLength={128} required />
      <Field label="Repeat the new password" name="repeat" type="password" autoComplete="new-password" error={fields.repeat} required />
    </div>
  );
}
export function newPasswordOf(data: FormData) {
  const chosen = text(data, "new_password");
  if (chosen !== text(data, "repeat")) throw wrong("repeat", "The two passwords are different.");
  return chosen;
}

export const said = (error: unknown) => errorText(error);

"use client";

import { QRCodeSVG } from "qrcode.react";
import { useCallback, useEffect, useRef, useState, type ReactNode } from "react";
import { Checkbox, ErrorAlert, Field, SubmitButton, text, useSubmit } from "../components/form";
import { ApiFailure, errorText, type SignIn } from "../lib/session";
import type { MfaConfirmed as Confirmed, MfaSetup as Setup } from "../lib/api-types";
import { Button } from "../ui/button";
import { Disclosure } from "../ui/disclosure";
import { isExpired } from "./sign-in-flow";
import { Title } from "./title";

export type { MfaSetup as Setup } from "../lib/api-types";
type Props = {
  post: <T>(path: string, body: unknown) => Promise<T>;
  /** Without a sign-in, the tokens of the session stay as they are. */
  done: (result?: SignIn | null) => void;
  expired: () => void;
};

type Start = Pick<Props, "post"> & { started: (setup: Setup) => void; expired: () => void; password?: boolean };

/** The code that proves that the mailbox of the account is theirs, with the password if it is not fresh. */
export function EmailCode({ post, password }: Pick<Start, "post" | "password">) {
  const [state, setState] = useState<"sending" | "sent" | "failed">("sending");
  const [failure, setFailure] = useState<string | null>(null);
  const asked = useRef(false);

  const send = useCallback(() => {
    setState("sending");
    post("/api/v1/me/mfa/setup/email-code", {}).then(
      () => setState("sent"),
      (error: unknown) => {
        setState("failed");
        setFailure(errorText(error));
      },
    );
  }, [post]);
  useEffect(() => {
    // Once: a second code would make the first one useless.
    if (asked.current) return;
    asked.current = true;
    send();
  }, [send]);

  return (
    <>
      <p role="status" className="text-sm">
        {state === "sending" && "Sending an email with a code…"}
        {state === "sent" && "We sent an email with a code to the address of your account. It works for 15 minutes."}
      </p>
      {state === "failed" && <ErrorAlert>{failure}</ErrorAlert>}
      {password && (
        <Field label="Current password" name="password" type="password" autoComplete="current-password" required />
      )}
      <Field
        label="Code from the email"
        name="email_code"
        inputMode="numeric"
        autoComplete="one-time-code"
        pattern="[0-9 ]{8,9}"
        title="Eight digits"
        required
        autoFocus={!password}
      />
      <Button variant="link" className="min-h-6" disabled={state === "sending"} onClick={send}>
        Send a new code
      </Button>
    </>
  );
}

function StartSetup({ post, started, expired, password, hint }: Start & { hint: ReactNode }) {
  const { onSubmit, pending, message } = useSubmit(async (data) => {
    try {
      const body = { email_code: text(data, "email_code"), ...(password ? { password: text(data, "password") } : {}) };
      started(await post<Setup>("/api/v1/me/mfa/setup", body));
    } catch (error) {
      if (error instanceof ApiFailure && error.code === "INVALID_CREDENTIALS") {
        throw new ApiFailure(error.status, error.code, "The password is wrong.");
      }
      if (!isExpired(error)) throw error;
      expired();
    }
  });
  return (
    <>
      <Title hint={hint}>Set up two-step sign-in</Title>
      <form method="post" onSubmit={onSubmit} className="space-y-4">
        <ErrorAlert>{message}</ErrorAlert>
        <EmailCode post={post} password={password} />
        <SubmitButton pending={pending}>Continue</SubmitButton>
      </form>
    </>
  );
}

/** Right after the password was entered. */
export function MfaSetup(props: Props) {
  const [setup, setSetup] = useState<Setup | null>(null);
  if (setup) return <ConfirmSetup {...props} setup={setup} />;
  return (
    <StartSetup post={props.post} started={setSetup} expired={props.expired} hint="Your account requires it. First, show that the address of your account is yours." />
  );
}

/** In a session that was open before: asks for the password first. */
export function MfaSetupInSession(props: Props & { started: () => void; leave: () => void }) {
  const [setup, setSetup] = useState<Setup | null>(null);
  if (setup) return <ConfirmSetup {...props} setup={setup} />;
  const start = (setup: Setup) => {
    setSetup(setup);
    props.started();
  };
  return (
    <>
      <StartSetup post={props.post} started={start} expired={props.expired} password hint="Your account now requires it. You stay signed in." />
      <Button variant="link" className="min-h-6" onClick={props.leave}>
        Sign out
      </Button>
    </>
  );
}

export function ConfirmSetup({
  setup,
  post,
  done,
  expired,
  cancel,
}: Props & { setup: Setup; /** Only before the codes are shown: later they would be lost. */ cancel?: () => void }) {
  const [confirmed, setConfirmed] = useState<Confirmed | null>(null);
  const { onSubmit, pending, message } = useSubmit(async (data) => {
    try {
      const body = { code: text(data, "code") };
      setConfirmed(await post<Confirmed>("/api/v1/me/mfa/confirm", body));
    } catch (error) {
      if (!isExpired(error)) throw error;
      expired();
    }
  });

  if (confirmed) {
    return (
      <RecoveryCodes codes={confirmed.recovery_codes} done={() => done(confirmed.sign_in)} />
    );
  }
  return (
    <>
      <Title hint="Scan the code with an authenticator app, then enter the six digits it shows.">Set up two-step sign-in</Title>
      <ErrorAlert>{message}</ErrorAlert>
      {/* Scanners need dark on light, whatever the theme is. */}
      <div className="flex justify-center rounded-xl border bg-white p-4">
        <QRCodeSVG value={setup.otpauth_url} size={184} title="QR code for your app" />
      </div>
      <Disclosure title="Cannot scan it?" className="text-sm">
        <p>Enter this key in the app:</p>
        <code className="mt-1 block font-mono break-words">{setup.secret.match(/.{1,4}/g)?.join(" ")}</code>
      </Disclosure>
      <form method="post" onSubmit={onSubmit} className="space-y-4">
        <Field
          label="Code from the app"
          name="code"
          inputMode="numeric"
          autoComplete="one-time-code"
          pattern="[0-9 ]{6,7}"
          title="Six digits"
          required
          autoFocus
        />
        <SubmitButton pending={pending}>Turn on</SubmitButton>
      </form>
      {cancel && <Button variant="outline" onClick={cancel}>Cancel</Button>}
    </>
  );
}

export function CodeList({ codes }: { codes: string[] }) {
  // Those of a mailbox are longer, and a code that is broken in two is hard to write down.
  const long = codes.some((code) => code.length > 12);
  return (
    <ul className={`grid ${long ? "sm:grid-cols-2" : "grid-cols-2"} gap-x-4 gap-y-1.5 rounded-lg border bg-muted/60 p-4 text-center font-mono text-sm`}>
      {codes.map((code) => <li key={code}>{code}</li>)}
    </ul>
  );
}

function RecoveryCodes({ codes, done }: { codes: string[]; done: () => void }) {
  const [copied, setCopied] = useState<string | null>(null);
  const heading = useRef<HTMLHeadingElement>(null);
  useEffect(() => heading.current?.focus(), []);

  function copy() {
    navigator.clipboard.writeText(codes.join("\n")).then(
      () => setCopied("Copied"),
      () => setCopied("Copying is blocked. Write the codes down."),
    );
  }
  return (
    <>
      <Title ref={heading} tabIndex={-1} hint="They let you in if you lose your phone. Each works once. You will not see them again.">
        Save your recovery codes
      </Title>
      <CodeList codes={codes} />
      <Button variant="outline" size="lg" className="w-full" onClick={copy}>
        Copy codes
      </Button>
      <p role="status" className={copied ? "text-sm" : "sr-only"}>
        {copied}
      </p>
      <form method="post"
        className="space-y-4"
        onSubmit={(event) => {
          event.preventDefault();
          done();
        }}
      >
        <Checkbox label="I saved the codes in a safe place" required />
        <SubmitButton pending={false}>Continue</SubmitButton>
      </form>
    </>
  );
}

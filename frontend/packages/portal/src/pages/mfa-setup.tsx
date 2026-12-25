"use client";

import { QRCodeSVG } from "qrcode.react";
import { useCallback, useEffect, useRef, useState, type ReactNode } from "react";
import { ErrorAlert, Field, SubmitButton, text, useSubmit } from "../components/form";
import { ApiFailure, errorText, type SignIn } from "../lib/session";
import type { MfaConfirmed as Confirmed, MfaSetup as Setup } from "../lib/api-types";
import { isExpired } from "./sign-in-flow";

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
      <p role="status">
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
      <button type="button" className="link text-sm" disabled={state === "sending"} onClick={send}>
        Send a new code
      </button>
    </>
  );
}

function StartSetup({ post, started, expired, password, children }: Start & { children: ReactNode }) {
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
      <h1 className="text-2xl font-semibold">Set up two-step sign-in</h1>
      {children}
      <form onSubmit={onSubmit} className="space-y-4">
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
    <StartSetup post={props.post} started={setSetup} expired={props.expired}>
      <p>Your account requires it. First, show that the address of your account is yours.</p>
    </StartSetup>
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
      <StartSetup post={props.post} started={start} expired={props.expired} password>
        <p>Your account now requires it. You stay signed in.</p>
      </StartSetup>
      <button type="button" className="link text-sm" onClick={props.leave}>
        Sign out
      </button>
    </>
  );
}

export function ConfirmSetup({
  setup,
  post,
  done,
  expired,
}: Props & { setup: Setup }) {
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
      <h1 className="text-2xl font-semibold">Set up two-step sign-in</h1>
      <p>
        Scan the code with an authenticator app, then enter the six digits it shows.
      </p>
      <ErrorAlert>{message}</ErrorAlert>
      {/* Scanners need dark on light, whatever the theme is. */}
      <div className="flex justify-center rounded-box border border-base-300 bg-white p-4">
        <QRCodeSVG value={setup.otpauth_url} size={184} title="QR code for your app" />
      </div>
      <details className="text-sm">
        <summary className="cursor-pointer">Cannot scan it?</summary>
        <p className="mt-2">Enter this key in the app:</p>
        <code className="mt-1 block break-all">{setup.secret.match(/.{1,4}/g)?.join(" ")}</code>
      </details>
      <form onSubmit={onSubmit} className="space-y-4">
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
    </>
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
      <h1 ref={heading} tabIndex={-1} className="text-2xl font-semibold outline-none">
        Save your recovery codes
      </h1>
      <p>
        They let you in if you lose your phone. Each works once. You will not see them again.
      </p>
      <ul className="space-y-1 rounded-box bg-base-200 p-4 text-center font-mono text-sm">
        {codes.map((code) => (
          <li key={code}>{code}</li>
        ))}
      </ul>
      <button type="button" className="btn w-full" onClick={copy}>
        Copy codes
      </button>
      <p role="status" className="text-sm">
        {copied}
      </p>
      <form
        className="space-y-4"
        onSubmit={(event) => {
          event.preventDefault();
          done();
        }}
      >
        <label className="flex items-center gap-3">
          <input type="checkbox" className="checkbox checkbox-primary" required />I saved the codes
          in a safe place
        </label>
        <SubmitButton pending={false}>Continue</SubmitButton>
      </form>
    </>
  );
}

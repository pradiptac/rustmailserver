"use client";

import { QRCodeSVG } from "qrcode.react";
import { useEffect, useRef, useState } from "react";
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

/** Right after the password was entered. */
export function MfaSetup({ post, done, expired }: Props) {
  const [setup, setSetup] = useState<Setup | null>(null);
  const [failed, setFailed] = useState<string | null>(null);
  const started = useRef(false);

  useEffect(() => {
    // Once: a second request would replace the secret on the screen.
    if (started.current) return;
    started.current = true;
    post<Setup>("/api/v1/me/mfa/setup", {}).then(setSetup, (error: unknown) =>
      isExpired(error) ? expired() : setFailed(errorText(error)),
    );
  }, [post, expired]);

  return (
    <ConfirmSetup
      setup={setup}
      failed={failed}
      reason="Your account requires it."
      post={post}
      done={done}
      expired={expired}
    />
  );
}

/** In a session that was open before: asks for the password first. */
export function MfaSetupInSession(props: Props & { started: () => void; leave: () => void }) {
  const { post, started, expired } = props;
  const [setup, setSetup] = useState<Setup | null>(null);
  const { onSubmit, pending, message } = useSubmit(async (data) => {
    try {
      const body = { password: text(data, "password") };
      setSetup(await post<Setup>("/api/v1/me/mfa/setup", body));
      started();
    } catch (error) {
      if (error instanceof ApiFailure && error.code === "INVALID_CREDENTIALS") {
        throw new ApiFailure(error.status, error.code, "The password is wrong.");
      }
      if (!isExpired(error)) throw error;
      expired();
    }
  });
  if (setup) return <ConfirmSetup {...props} setup={setup} failed={null} />;
  return (
    <>
      <h1 className="text-2xl font-semibold">Set up two-step sign-in</h1>
      <p>Your account now requires it. Enter your password to start. You stay signed in.</p>
      <form onSubmit={onSubmit} className="space-y-4">
        <ErrorAlert>{message}</ErrorAlert>
        <Field
          label="Current password"
          name="password"
          type="password"
          autoComplete="current-password"
          required
          autoFocus
        />
        <SubmitButton pending={pending}>Continue</SubmitButton>
      </form>
      <button type="button" className="link text-sm" onClick={props.leave}>
        Sign out
      </button>
    </>
  );
}

export function ConfirmSetup({
  setup,
  failed,
  reason,
  post,
  done,
  expired,
}: Props & { setup: Setup | null; failed: string | null; reason?: string }) {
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
        {reason} Scan the code with an authenticator app, then enter the six digits it shows.
      </p>
      <ErrorAlert>{failed ?? message}</ErrorAlert>
      {setup ? (
        <>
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
      ) : (
        !failed && (
          <p role="status">
            <span className="loading loading-spinner" aria-hidden />
            <span className="sr-only">Loading…</span>
          </p>
        )
      )}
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

"use client";

import { QRCodeSVG } from "qrcode.react";
import { useEffect, useRef, useState } from "react";
import { ErrorAlert, Field, SubmitButton, text, useSubmit } from "@/components/form";
import { errorText, publicCall, type SignIn } from "@/lib/session";
import { isExpired } from "./sign-in-flow";

type Props = { access: string; done: (result: SignIn) => void; expired: () => void };
type Setup = { secret: string; otpauth_url: string };
type Confirmed = { recovery_codes: string[]; sign_in: SignIn };

export function MfaSetup({ access, done, expired }: Props) {
  const [setup, setSetup] = useState<Setup | null>(null);
  const [failed, setFailed] = useState<string | null>(null);
  const [confirmed, setConfirmed] = useState<Confirmed | null>(null);
  const started = useRef(false);

  useEffect(() => {
    // Once: a second request would replace the secret on the screen.
    if (started.current) return;
    started.current = true;
    publicCall<Setup>("/api/v1/me/mfa/setup", {}, access).then(setSetup, (error: unknown) =>
      isExpired(error) ? expired() : setFailed(errorText(error)),
    );
  }, [access, expired]);

  const { onSubmit, pending, message } = useSubmit(async (data) => {
    try {
      const body = { code: text(data, "code") };
      setConfirmed(await publicCall<Confirmed>("/api/v1/me/mfa/confirm", body, access));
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
      <h1 className="text-2xl font-semibold">Set up two-step verification</h1>
      <p>
        Your role requires it. Scan the code with an authenticator app, then enter the six digits
        it shows.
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
        !failed && <span className="loading loading-spinner" role="status" aria-label="Loading" />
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

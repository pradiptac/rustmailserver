"use client";

import Link from "next/link";
import { useRouter } from "next/navigation";
import { useEffect, useState } from "react";
import { ErrorAlert, Field, SubmitButton, text, useSubmit } from "@/components/form";
import {
  ApiFailure,
  publicCall,
  restore,
  signedIn,
  useSessionState,
  type SignIn,
} from "@/lib/session";
import { MfaSetup } from "./mfa-setup";

/** Password, then a code or the setup of two-step verification if needed. */
export function SignInFlow() {
  const router = useRouter();
  const session = useSessionState();
  const [half, setHalf] = useState<SignIn | null>(null);
  const [ended, setEnded] = useState(false);

  useEffect(() => {
    if (session === "unknown") {
      // Already signed in? If this fails, the form is there anyway.
      restore().catch(() => undefined);
    }
    if (session !== "signed-in") return;
    const next = new URLSearchParams(window.location.search).get("next");
    // A fixed list, so that a link cannot send people to another site.
    router.replace(next === "/account" ? next : "/");
  }, [router, session]);

  function proceed(result: SignIn) {
    if (result.stage === "active") signedIn(result);
    else setHalf(result);
  }
  function startAgain() {
    setHalf(null);
    setEnded(true);
  }

  if (half?.stage === "mfa_pending") {
    return <CodeStep access={half.access_token} done={proceed} expired={startAgain} />;
  }
  if (half?.stage === "mfa_setup") {
    return <MfaSetup access={half.access_token} done={proceed} expired={startAgain} />;
  }
  return <PasswordStep done={proceed} ended={ended} />;
}

/** The half-finished sign-in is over: it took too long or had too many wrong codes. */
export const isExpired = (error: unknown) =>
  error instanceof ApiFailure && error.code === "UNAUTHENTICATED";

function PasswordStep({ done, ended }: { done: (result: SignIn) => void; ended: boolean }) {
  const { onSubmit, pending, message } = useSubmit(async (data) => {
    const body = { email: text(data, "email"), password: text(data, "password") };
    done(await publicCall<SignIn>("/api/v1/auth/login", body));
  });
  return (
    <>
      <h1 className="text-2xl font-semibold">Sign in</h1>
      <form onSubmit={onSubmit} className="space-y-4">
        <ErrorAlert>{message ?? (ended && "The sign-in has expired. Start again.")}</ErrorAlert>
        <Field label="Email" name="email" type="email" autoComplete="username" required autoFocus />
        <Field
          label="Password"
          name="password"
          type="password"
          autoComplete="current-password"
          required
        />
        <SubmitButton pending={pending}>Sign in</SubmitButton>
      </form>
      <Link href="/forgot-password" className="link text-sm">
        Forgot your password?
      </Link>
    </>
  );
}

function CodeStep(props: {
  access: string;
  done: (result: SignIn) => void;
  expired: () => void;
}) {
  const [recovery, setRecovery] = useState(false);
  const { onSubmit, pending, message } = useSubmit(async (data) => {
    try {
      const body = { code: text(data, "code") };
      props.done(await publicCall<SignIn>("/api/v1/auth/mfa/verify", body, props.access));
    } catch (error) {
      if (!isExpired(error)) throw error;
      props.expired();
    }
  });
  return (
    <>
      <h1 className="text-2xl font-semibold">Two-step verification</h1>
      <form onSubmit={onSubmit} className="space-y-4">
        <ErrorAlert>{message}</ErrorAlert>
        {recovery ? (
          <Field
            key="recovery"
            label="Recovery code"
            name="code"
            hint="One of the codes you saved during setup. Each works once."
            autoComplete="off"
            autoCapitalize="none"
            spellCheck={false}
            required
            autoFocus
          />
        ) : (
          <Field
            key="app"
            label="Code from your authenticator app"
            name="code"
            inputMode="numeric"
            autoComplete="one-time-code"
            pattern="[0-9 ]{6,7}"
            title="Six digits"
            required
            autoFocus
          />
        )}
        <SubmitButton pending={pending}>Continue</SubmitButton>
      </form>
      <button type="button" className="link text-sm" onClick={() => setRecovery(!recovery)}>
        {recovery ? "Use the authenticator app" : "Use a recovery code"}
      </button>
    </>
  );
}

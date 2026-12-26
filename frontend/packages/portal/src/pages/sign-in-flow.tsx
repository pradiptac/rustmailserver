"use client";

import Link from "next/link";
import { useRouter } from "next/navigation";
import { useCallback, useEffect, useState } from "react";
import { ErrorAlert, Field, SubmitButton, text, useSubmit } from "../components/form";
import {
  ApiFailure,
  call,
  errorText,
  publicCall,
  restore,
  signedIn,
  signOut,
  useSessionState,
  type SignIn,
} from "../lib/session";
import { safeNext } from "../lib/next-page";
import { Button } from "../ui/button";
import { MfaSetup, MfaSetupInSession } from "./mfa-setup";
import { Title } from "./title";

const postInSession = <T,>(path: string, body: unknown) => call<T>("POST", path, body);

/**
 * Password, then a code or the setup of two-step sign-in if needed. The
 * setup alone if it became necessary in a session that was already open.
 */
export function SignInFlow() {
  const router = useRouter();
  const session = useSessionState();
  const [half, setHalf] = useState<SignIn | null>(null);
  // Setup in an open session. While it is open, another tab must not take the
  // user away: the recovery codes are shown only once.
  const [setup, setSetup] = useState<"open" | "done" | null>(null);
  const [ended, setEnded] = useState(false);
  const [failed, setFailed] = useState<string | null>(null);
  const access = half?.access_token;
  const post = useCallback(
    <T,>(path: string, body: unknown) => publicCall<T>(path, body, access),
    [access],
  );

  useEffect(() => {
    if (session === "unknown") {
      // Already signed in? If this fails, the form is there anyway.
      restore().catch(() => undefined);
    }
    if (session !== "signed-in" || setup === "open") return;
    router.replace(safeNext(new URLSearchParams(window.location.search).get("next")));
  }, [router, session, setup]);

  function proceed(result?: SignIn | null) {
    if (!result) startAgain();
    else if (result.stage === "active") signedIn(result);
    else setHalf(result);
  }
  function startAgain() {
    setHalf(null);
    setSetup(null);
    setEnded(true);
  }

  if (half?.stage === "mfa_pending") {
    return <CodeStep access={half.access_token} done={proceed} expired={startAgain} />;
  }
  if (half?.stage === "mfa_setup") {
    return <MfaSetup post={post} done={proceed} expired={startAgain} />;
  }
  if (setup || session === "mfa-setup") {
    return (
      <>
        {failed && <ErrorAlert>{failed}</ErrorAlert>}
        <MfaSetupInSession
          post={postInSession}
          started={() => setSetup("open")}
          done={(result) => {
            setSetup("done");
            if (result) signedIn(result);
          }}
          expired={startAgain}
          leave={() => signOut().catch((error: unknown) => setFailed(errorText(error)))}
        />
      </>
    );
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
      <Title>Sign in</Title>
      <form method="post" onSubmit={onSubmit} className="space-y-4">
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
      <Title>Two-step sign-in</Title>
      <form method="post" onSubmit={onSubmit} className="space-y-4">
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
      <Button variant="link" className="min-h-6" onClick={() => setRecovery(!recovery)}>
        {recovery ? "Use the authenticator app" : "Use a recovery code"}
      </Button>
    </>
  );
}

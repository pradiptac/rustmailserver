"use client";

import Link from "next/link";
import { useEffect, useRef, useState } from "react";
import { ErrorAlert } from "../components/form";
import { errorText, publicCall } from "../lib/session";

/**
 * Uses the link that was sent to a new address. It takes a click: programs that
 * check emails open links, but press no buttons.
 */
export function ConfirmEmail() {
  const [state, setState] = useState<"ready" | "sending" | "done">("ready");
  const [error, setError] = useState<string | null>(null);
  const next = useRef<HTMLAnchorElement>(null);
  useEffect(() => {
    if (state === "done") next.current?.focus();
  }, [state]);

  async function confirm() {
    if (state === "sending") return;
    const token = new URLSearchParams(window.location.hash.slice(1)).get("token");
    if (!token) return setError("This link is incomplete. Open it from the email again.");
    setState("sending");
    setError(null);
    try {
      await publicCall("/api/v1/auth/email/confirm", { token });
      window.history.replaceState(null, "", window.location.pathname);
      setState("done");
    } catch (failure) {
      setError(errorText(failure));
      setState("ready");
    }
  }

  if (state === "done") {
    return (
      <>
        <div role="status" className="alert alert-soft alert-success">
          Your sign-in address was changed. Your other sessions were ended.
        </div>
        <Link ref={next} href="/" className="btn btn-primary w-full">
          Continue
        </Link>
      </>
    );
  }
  return (
    <>
      <ErrorAlert>{error}</ErrorAlert>
      <button type="button" className="btn btn-primary w-full" aria-disabled={state === "sending"} onClick={() => void confirm()}>
        {state === "sending" && <span className="loading loading-spinner loading-sm" aria-hidden />}
        Confirm this address
      </button>
    </>
  );
}

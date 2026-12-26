"use client";

import Link from "next/link";
import { useState } from "react";
import { ApiFailure, publicCall } from "../lib/session";
import { Alert } from "../ui/alert";
import { buttonLook } from "../ui/button";
import { ErrorAlert, Field, SubmitButton, text, useSubmit } from "./form";

/**
 * Sets a password with the token of an emailed link. The token is in the
 * fragment of the address, which browsers never send to a server.
 */
export function NewPassword(props: {
  endpoint: string;
  action: string;
  done: string;
  /** What to do if the link does not work any more. */
  help: string;
}) {
  const [done, setDone] = useState(false);
  const [used, setUsed] = useState(false);
  const { onSubmit, pending, fields, message } = useSubmit(async (data) => {
    const token = new URLSearchParams(window.location.hash.slice(1)).get("token");
    if (!token) {
      setUsed(true);
      throw new ApiFailure(0, "INVALID_LINK", "This link is incomplete. Open it from the email again.");
    }
    const password = text(data, "password");
    if (password !== text(data, "repeat")) {
      throw new ApiFailure(0, "MISMATCH", "", { repeat: "The two passwords are different." });
    }
    try {
      await publicCall(props.endpoint, { token, password });
    } catch (failure) {
      if (failure instanceof ApiFailure && failure.code === "INVALID_LINK") setUsed(true);
      throw failure;
    }
    window.history.replaceState(null, "", window.location.pathname);
    setDone(true);
  });

  if (done) {
    return (
      <>
        <Alert role="status" tone="success">{props.done}</Alert>
        <Link href="/sign-in" className={buttonLook({ size: "lg", className: "w-full" })} autoFocus>
          Sign in
        </Link>
      </>
    );
  }
  return (
    <form method="post" onSubmit={onSubmit} className="space-y-4">
      <ErrorAlert>{message}</ErrorAlert>
      {used && (
        <div className="space-y-2 text-sm">
          <p>{props.help}</p>
          <p className="flex flex-wrap gap-x-4 gap-y-1">
            <Link href="/sign-in" className="link">Sign in</Link>
            <Link href="/forgot-password" className="link">Forgot your password?</Link>
          </p>
        </div>
      )}
      <Field
        label="New password"
        name="password"
        type="password"
        autoComplete="new-password"
        hint="At least 12 characters. Several unrelated words work well."
        error={fields.password}
        minLength={12}
        maxLength={128}
        required
        autoFocus
      />
      <Field
        label="Repeat the password"
        name="repeat"
        type="password"
        autoComplete="new-password"
        error={fields.repeat}
        required
      />
      <SubmitButton pending={pending}>{props.action}</SubmitButton>
    </form>
  );
}

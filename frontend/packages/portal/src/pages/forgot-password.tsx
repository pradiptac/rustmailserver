"use client";

import Link from "next/link";
import { useState } from "react";
import { ErrorAlert, Field, SubmitButton, text, useSubmit } from "../components/form";
import { publicCall } from "../lib/session";

export function ForgotPassword() {
  const [sent, setSent] = useState(false);
  const { onSubmit, pending, message } = useSubmit(async (data) => {
    await publicCall("/api/v1/auth/password/forgot", { email: text(data, "email") });
    setSent(true);
  });
  return (
    <>
      {sent ? (
        <div role="status" className="alert alert-soft alert-success">
          If an account with this address exists, a link is on its way. It works for 30 minutes.
        </div>
      ) : (
        <form onSubmit={onSubmit} className="space-y-4">
          <p>Enter your address and we will send you a link to choose a new one.</p>
          <ErrorAlert>{message}</ErrorAlert>
          <Field label="Email" name="email" type="email" autoComplete="username" required autoFocus />
          <SubmitButton pending={pending}>Send link</SubmitButton>
        </form>
      )}
      <Link href="/sign-in" className="link text-sm">
        Back to sign-in
      </Link>
    </>
  );
}

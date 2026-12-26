"use client";

import Link from "next/link";
import { useState } from "react";
import { ErrorAlert, Field, SubmitButton, text, useSubmit } from "../components/form";
import { publicCall } from "../lib/session";
import { Alert } from "../ui/alert";
import { Title } from "./title";

export function ForgotPassword() {
  const [sent, setSent] = useState(false);
  const { onSubmit, pending, message } = useSubmit(async (data) => {
    await publicCall("/api/v1/auth/password/forgot", { email: text(data, "email") });
    setSent(true);
  });
  return (
    <>
      <Title hint={!sent && "Enter your address and we will send you a link to choose a new one."}>Forgot your password?</Title>
      {sent ? (
        <Alert role="status" tone="success">
          If an account with this address exists, a link is on its way. It works for 30 minutes.
        </Alert>
      ) : (
        <form method="post" onSubmit={onSubmit} className="space-y-4">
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

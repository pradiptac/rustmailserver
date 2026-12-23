"use client";

import Link from "next/link";
import { useState } from "react";
import { ApiFailure, publicCall } from "../lib/session";
import { ErrorAlert, Field, SubmitButton, text, useSubmit } from "./form";

/**
 * Sets a password with the token of an emailed link. The token is in the
 * fragment of the address, which browsers never send to a server.
 */
export function NewPassword(props: { endpoint: string; action: string; done: string }) {
  const [done, setDone] = useState(false);
  const { onSubmit, pending, fields, message } = useSubmit(async (data) => {
    const token = new URLSearchParams(window.location.hash.slice(1)).get("token");
    if (!token) {
      throw new ApiFailure(0, "INVALID_LINK", "This link is incomplete. Open it from the email again.");
    }
    const password = text(data, "password");
    if (password !== text(data, "repeat")) {
      throw new ApiFailure(0, "MISMATCH", "", { repeat: "The two passwords are different." });
    }
    await publicCall(props.endpoint, { token, password });
    window.history.replaceState(null, "", window.location.pathname);
    setDone(true);
  });

  if (done) {
    return (
      <>
        <div role="status" className="alert alert-soft alert-success">
          {props.done}
        </div>
        <Link href="/sign-in" className="btn btn-primary w-full" autoFocus>
          Sign in
        </Link>
      </>
    );
  }
  return (
    <form onSubmit={onSubmit} className="space-y-4">
      <ErrorAlert>{message}</ErrorAlert>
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

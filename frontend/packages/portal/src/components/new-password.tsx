"use client";

import Link from "next/link";
import { useState, type ReactNode } from "react";
import { ApiFailure, publicCall } from "../lib/session";
import { Alert } from "../ui/alert";
import { buttonLook } from "../ui/button";
import { ErrorAlert, Field, SubmitButton, text, useSubmit } from "./form";

/** A new password, typed twice. `send` throws what the API refused. */
export function PasswordForm({ action, send, before, children }: {
  action: string;
  send: (password: string, data: FormData) => Promise<unknown>;
  /** Above the fields, for example what to do now that the link does not work any more. */
  before?: ReactNode;
  /** Below the fields. */
  children?: ReactNode;
}) {
  const { onSubmit, pending, fields, message } = useSubmit((data) => {
    const password = text(data, "password");
    if (password !== text(data, "repeat")) {
      throw new ApiFailure(0, "MISMATCH", "", { repeat: "The two passwords are different." });
    }
    return send(password, data);
  });
  return (
    <form method="post" onSubmit={onSubmit} className="space-y-4">
      <ErrorAlert>{message}</ErrorAlert>
      {before}
      <div data-together className="space-y-4">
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
      </div>
      {children}
      <SubmitButton pending={pending}>{action}</SubmitButton>
    </form>
  );
}

type WayOn = { href: string; label: string };

/**
 * Sets a password with the token of an emailed link. The token is in the
 * fragment of the address, which browsers never send to a server.
 */
export function NewPassword(props: {
  endpoint: string;
  action: string;
  done: string;
  /** Where people go on afterwards. */
  next: WayOn;
  /** What to do if the link does not work any more, and where. */
  help: string;
  ways: WayOn[];
}) {
  const [done, setDone] = useState<{ keys: number } | null>(null);
  const [used, setUsed] = useState(false);
  const send = async (password: string) => {
    const token = new URLSearchParams(window.location.hash.slice(1)).get("token");
    if (!token) {
      setUsed(true);
      throw new ApiFailure(0, "INVALID_LINK", "This link is incomplete. Open it from the email again.");
    }
    let keys = 0;
    try {
      const answer = await publicCall<{ api_keys_ended?: number } | undefined>(props.endpoint, { token, password });
      keys = answer?.api_keys_ended ?? 0;
    } catch (failure) {
      if (failure instanceof ApiFailure && failure.code === "INVALID_LINK") setUsed(true);
      throw failure;
    }
    window.history.replaceState(null, "", window.location.pathname);
    setDone({ keys });
  };

  if (done) {
    return (
      <>
        <Alert role="status" tone="success">{props.done}</Alert>
        {done.keys > 0 && (
          <Alert tone="warning">{done.keys === 1 ? "1 API key of yours has" : `${done.keys} API keys of yours have`} stopped working. Programs that used {done.keys === 1 ? "it need a new one" : "them need new ones"}.</Alert>
        )}
        <Link href={props.next.href} className={buttonLook({ size: "lg", className: "w-full" })} autoFocus>
          {props.next.label}
        </Link>
      </>
    );
  }
  return (
    <PasswordForm
      action={props.action}
      send={send}
      before={
        used && (
          <div className="space-y-2 text-sm">
            <p>{props.help}</p>
            <p className="flex flex-wrap gap-x-4 gap-y-1">
              {props.ways.map(({ href, label }) => <Link key={href} href={href} className="link">{label}</Link>)}
            </p>
          </div>
        )
      }
    />
  );
}

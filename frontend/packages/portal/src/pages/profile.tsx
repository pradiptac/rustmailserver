"use client";

import { useState } from "react";
import { ErrorAlert, Field, SubmitButton, text, useSubmit } from "../components/form";
import { useNotice } from "../components/notice";
import { useMe, useSetMe } from "../components/shell";
import { Card, Facts, PageHeader } from "../components/ui";
import { api } from "../lib/api";
import { ROLES } from "../lib/roles";
import { Alert } from "../ui/alert";

function Name() {
  const me = useMe();
  const setMe = useSetMe();
  const notify = useNotice();
  const { onSubmit, pending, fields, message } = useSubmit(async (data) => {
    setMe(await api("patch", "/api/v1/me", { body: { display_name: text(data, "display_name") } }));
    notify("Your name was changed.");
  });
  return (
    <Card title="Name">
      <form method="post" onSubmit={onSubmit} className="max-w-md space-y-4">
        <ErrorAlert>{message}</ErrorAlert>
        <Field
          label="Your name"
          name="display_name"
          autoComplete="name"
          defaultValue={me.display_name}
          error={fields.display_name}
          maxLength={100}
          required
        />
        <SubmitButton small pending={pending}>
          Save name
        </SubmitButton>
      </form>
    </Card>
  );
}

function Email() {
  const me = useMe();
  const [sent, setSent] = useState<string | null>(null);
  const { onSubmit, pending, fields, message } = useSubmit(async (data) => {
    const email = text(data, "email").trim();
    await api("post", "/api/v1/me/email", {
      body: { email, current_password: text(data, "current_password") },
    });
    setSent(email);
  });
  return (
    <Card title="Sign-in address" hint={<>You sign in as <strong className="font-medium break-all text-foreground">{me.email}</strong>.</>}>
      {sent ? (
        <Alert role="status" tone="info">
          Open the link that we sent to {sent}. It works for 24 hours. Until then, nothing changes.
        </Alert>
      ) : (
        <form method="post" onSubmit={onSubmit} className="max-w-md space-y-4">
          <ErrorAlert>{message}</ErrorAlert>
          <Field
            label="New address"
            name="email"
            type="email"
            autoComplete="email"
            hint="Use one that you can still read if mail in your own domain has a problem."
            error={fields.email}
            maxLength={254}
            required
          />
          <Field
            label="Current password"
            name="current_password"
            type="password"
            autoComplete="current-password"
            error={fields.current_password}
            required
          />
          <SubmitButton small pending={pending}>
            Send link to the new address
          </SubmitButton>
        </form>
      )}
    </Card>
  );
}

export function Profile() {
  const me = useMe();
  return (
    <>
      <PageHeader title="Profile" />
      <Card>
        <Facts
          items={[
            ["Role", ROLES[me.role]],
            ["Belongs to", me.tenant_name ?? "Platform"],
          ]}
        />
      </Card>
      <div className="grid items-start gap-6 lg:grid-cols-2">
        <Name />
        <Email />
      </div>
    </>
  );
}

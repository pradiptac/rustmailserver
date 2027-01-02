"use client";

import { useState } from "react";
import { FormDialog, SecretDialog } from "../components/dialog";
import { CountrySource, From } from "../components/country";
import { Field, SubmitButton, ErrorAlert, text, useSubmit } from "../components/form";
import { useNotice } from "../components/notice";
import { useMe, useSetMe } from "../components/shell";
import { DataTable } from "../components/table";
import { Badge, Card, PageHeader } from "../components/ui";
import { api } from "../lib/api";
import { dateTime, words } from "../lib/format";
import { ApiFailure, call, signedIn, type SignIn } from "../lib/session";
import { useList } from "../lib/use-api";
import { Alert } from "../ui/alert";
import { Button } from "../ui/button";
import { CodeList, ConfirmSetup, EmailCode, type Setup } from "./mfa-setup";
import { device } from "./sessions";

function Password() {
  const notify = useNotice();
  const { api_keys: keys } = useMe();
  const setMe = useSetMe();
  const { onSubmit, pending, fields, message } = useSubmit(async (data) => {
    const password = text(data, "password");
    if (password !== text(data, "repeat")) {
      throw new ApiFailure(0, "MISMATCH", "", { repeat: "The two passwords are different." });
    }
    const { api_keys_ended: ended, ...signed } = await api("post", "/api/v1/me/password", {
      body: { current_password: text(data, "current"), password },
    });
    signedIn(signed);
    notify(`Your password was changed. All other sessions were ended.${ended > 0 ? ` So ${ended === 1 ? "was 1 API key" : `were ${ended} API keys`}: give the programs new ones.` : ""}`);
    document.querySelector<HTMLFormElement>("#change-password")?.reset();
    // The keys that were counted above are gone.
    void api("get", "/api/v1/me").then(setMe, () => undefined);
  });
  return (
    <Card title="Password" hint="A new password ends all other sessions and revokes your API keys.">
      {keys > 0 && (
        <div className="mb-4">
          <Alert tone="warning">
            <p className="font-medium">{keys === 1 ? "1 API key of yours stops working" : `${keys} API keys of yours stop working`} at once.</p>
            <p>Programs that use {keys === 1 ? "it" : "them"}, such as your own shop, cannot do anything until you give them new keys.</p>
          </Alert>
        </div>
      )}
      <form method="post" id="change-password" onSubmit={onSubmit} className="max-w-md space-y-4">
        <ErrorAlert>{message}</ErrorAlert>
        <Field label="Current password" name="current" type="password" autoComplete="current-password" error={fields.current_password} required />
        <div data-together className="space-y-4">
          <Field label="New password" name="password" type="password" autoComplete="new-password" hint="At least 12 characters. Several unrelated words work well." error={fields.password} minLength={12} maxLength={128} required />
          <Field label="Repeat the new password" name="repeat" type="password" autoComplete="new-password" error={fields.repeat} required />
        </div>
        <SubmitButton pending={pending} small>Change password</SubmitButton>
      </form>
    </Card>
  );
}

/** Password and a code, which every change of the second factor needs. */
function Confirmation({ code }: { code?: boolean }) {
  return (
    <>
      <Field label="Current password" name="password" type="password" autoComplete="current-password" required />
      {code && (
        <Field label="Code from your app, or a recovery code" name="code" autoComplete="one-time-code" autoCapitalize="none" spellCheck={false} required />
      )}
    </>
  );
}

const postInSession = <T,>(path: string, body: unknown) => call<T>("POST", path, body);

function TwoStep() {
  const me = useMe();
  const setMe = useSetMe();
  const notify = useNotice();
  const [open, setOpen] = useState<"set up" | "turn off" | "codes" | null>(null);
  const [setup, setSetup] = useState<Setup | null>(null);
  const [codes, setCodes] = useState<string[] | null>(null);
  const close = () => setOpen(null);
  const refresh = async () => setMe(await api("get", "/api/v1/me"));

  if (setup) {
    return (
      <Card>
        <div className="max-w-md space-y-4">
          <ConfirmSetup
            setup={setup}
            post={postInSession}
            done={(result?: SignIn | null) => {
              if (result) signedIn(result);
              setSetup(null);
              notify("Two-step sign-in is on.");
              void refresh();
            }}
            expired={() => setSetup(null)}
            cancel={() => setSetup(null)}
          />
        </div>
      </Card>
    );
  }
  return (
    <Card title="Two-step sign-in" action={me.mfa_enabled ? <Badge tone="success">On</Badge> : <Badge tone="warning">Off</Badge>}>
      <p className="max-w-prose text-sm">
        After the password you also enter a code from an app on your phone. A stolen password alone is then useless.
      </p>
      <div className="mt-4 flex flex-wrap gap-2">
        {me.mfa_enabled ? (
          <>
            <Button variant="outline" onClick={() => setOpen("codes")}>New recovery codes</Button>
            <Button variant="outline" onClick={() => setOpen("set up")}>Move to another app</Button>
            {!me.mfa_required && (
              <Button variant="destructive" onClick={() => setOpen("turn off")}>Turn off</Button>
            )}
          </>
        ) : (
          <Button onClick={() => setOpen("set up")}>Set up</Button>
        )}
      </div>
      {open === "set up" && (
        <FormDialog title="Set up two-step sign-in" submit="Continue" close={close} action={async (data) => {
          const body = { password: text(data, "password"), ...(me.mfa_enabled ? { code: text(data, "code") } : { email_code: text(data, "email_code") }) };
          setSetup(await api("post", "/api/v1/me/mfa/setup", { body }));
        }}>
          {me.mfa_enabled ? <Confirmation code /> : <EmailCode post={postInSession} password />}
        </FormDialog>
      )}
      {open === "codes" && (
        <FormDialog title="New recovery codes" submit="Replace codes" close={close} action={async (data) => {
          const body = { password: text(data, "password"), code: text(data, "code") };
          setCodes((await api("post", "/api/v1/me/mfa/recovery-codes", { body })).recovery_codes);
        }}>
          <p>Your present codes stop working.</p>
          <Confirmation code />
        </FormDialog>
      )}
      {open === "turn off" && (
        <FormDialog title="Turn off two-step sign-in?" submit="Turn off" danger close={close} action={async (data) => {
          const body = { password: text(data, "password"), code: text(data, "code") };
          await api("post", "/api/v1/me/mfa/disable", { body });
          await refresh();
          notify("Two-step sign-in is off.");
        }}>
          <p>Your account is then protected by the password alone.</p>
          <Confirmation code />
        </FormDialog>
      )}
      {codes && (
        <SecretDialog title="Your new recovery codes" close={() => setCodes(null)}>
          <p>They let you in if you lose your phone. Each works once.</p>
          <CodeList codes={codes} />
        </SecretDialog>
      )}
    </Card>
  );
}

/** Where the word of the API says too little. */
const OUTCOMES: Record<string, string> = { wrong_network: "Right password, network not allowed" };

function History() {
  const list = useList("/api/v1/me/login-history");
  return (
    <section className="space-y-4">
      <h2 className="text-lg font-semibold tracking-tight">Recent sign-ins</h2>
      <DataTable
        list={list}
        label="Recent sign-ins"
        empty="No sign-ins yet."
        columns={[
          { header: "Time", cell: (row) => <span className="whitespace-nowrap tabular-nums">{dateTime(row.created_at)}</span> },
          { header: "Result", cell: (row) => OUTCOMES[row.outcome] ?? words(row.outcome) },
          { header: "Device", cell: (row) => device(row.user_agent) },
          { header: "Address", cell: (row) => <From address={row.ip} code={row.country} /> },
        ]}
      />
      <CountrySource source={list.around?.country_source} />
    </section>
  );
}

export function Security() {
  return (
    <>
      <PageHeader title="Security" />
      <div className="grid items-start gap-6 lg:grid-cols-2">
        <Password />
        <TwoStep />
      </div>
      <History />
    </>
  );
}

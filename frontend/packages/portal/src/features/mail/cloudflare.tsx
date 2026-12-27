"use client";

import { useState } from "react";
import { Dialog, DialogActions } from "../../components/dialog";
import { Checkbox, ErrorAlert, Field, SubmitButton, text, useSubmit } from "../../components/form";
import { useNotice } from "../../components/notice";
import { Badge, type Tone } from "../../components/ui";
import { api, type Data } from "../../lib/api";
import type { CloudflareChangeAction, Domain, DomainDetail, RecordPurpose } from "../../lib/api-types";
import { Alert } from "../../ui/alert";
import { Button } from "../../ui/button";
import { mxHasToWait } from "./arrives";
import { purposeTitle } from "./dns-records";

type Plan = Data<"/api/v1/domains/{id}/cloudflare/preview", "post">;

const ACTIONS: Record<CloudflareChangeAction, readonly [Tone, string]> = {
  keep: ["success", "Right already"],
  add: ["info", "Will be added"],
  conflict: ["warning", "Another record is there"],
  manual: ["error", "Change it yourself"],
};

/** Writes the records at Cloudflare. The token is only in this dialog and gone with it. */
export function CloudflareDialog({ domain, close, done }: { domain: DomainDetail; close: () => void; done: () => void }) {
  const [known, setKnown] = useState<{ token: string; plan: Plan } | null>(null);
  return (
    <Dialog title={`Set the records of ${domain.name} at Cloudflare`} close={close}>
      {mxHasToWait(domain) && (
        <Alert tone="warning">
          Old mail for this domain is still being copied, so the MX record has to wait. If something is there for “{purposeTitle("mx")}”, do not
          replace it now. The other records can be set.
        </Alert>
      )}
      {known ? (
        <Confirm domain={domain} {...known} close={close} done={done} />
      ) : (
        <Token domain={domain} close={close} next={(token, plan) => setKnown({ token, plan })} />
      )}
    </Dialog>
  );
}

function Token({ domain, close, next }: {
  domain: Domain;
  close: () => void;
  next: (token: string, plan: Plan) => void;
}) {
  const { onSubmit, pending, fields, message } = useSubmit(async (data) => {
    const token = text(data, "token").trim();
    next(token, await api("post", "/api/v1/domains/{id}/cloudflare/preview", { path: { id: domain.id }, body: { token } }));
  });
  return (
    <form method="post" onSubmit={onSubmit} className="space-y-4">
      <ErrorAlert>{message}</ErrorAlert>
      <ol className="list-decimal space-y-2 pl-5">
        <li>
          Sign in at Cloudflare and open{" "}
          <a href="https://dash.cloudflare.com/profile/api-tokens" target="_blank" rel="noopener" className="link">
            API Tokens<span className="sr-only"> (opens in a new tab)</span>
          </a>.
        </li>
        <li>Choose “Create Token”, then the template “Edit zone DNS”.</li>
        <li>
          Under “Permissions”, add a second line: Zone, Zone, Read. Under “Zone Resources”, choose only {domain.name}.
        </li>
        <li>Create the token and paste it here.</li>
      </ol>
      <Field
        label="API token"
        name="token"
        type="password"
        autoComplete="off"
        hint="We use it only now and do not store it. You can delete it at Cloudflare afterwards."
        error={fields.token}
        required
      />
      <p className="text-muted-foreground">Next you see what would change. Nothing is written yet.</p>
      <DialogActions>
        <Button variant="outline" onClick={() => !pending && close()}>Cancel</Button>
        <SubmitButton pending={pending} small>Show changes</SubmitButton>
      </DialogActions>
    </form>
  );
}

function Confirm({ domain, token, plan, close, done }: {
  domain: Domain;
  token: string;
  plan: Plan;
  close: () => void;
  done: () => void;
}) {
  const notify = useNotice();
  const [replace, setReplace] = useState<RecordPurpose[]>([]);
  const { onSubmit, pending, message } = useSubmit(async () => {
    await api("post", "/api/v1/domains/{id}/cloudflare/apply", {
      path: { id: domain.id },
      body: { token, fingerprint: plan.fingerprint, replace },
    });
    notify("The records are set at Cloudflare. We check them now.");
    done();
    close();
  });
  const conflicts = [...new Set(plan.changes.filter((change) => change.action === "conflict").map((change) => change.purpose))];
  const something = replace.length > 0 || plan.changes.some((change) => change.action === "add");
  return (
    <form method="post" onSubmit={onSubmit} className="space-y-4">
      <ErrorAlert>{message}</ErrorAlert>
      <ul className="divide-y rounded-lg border">
        {plan.changes.map((change) => (
          <li key={`${change.name} ${change.value}`} className="space-y-1.5 px-4 py-3">
            <p className="flex flex-wrap items-center justify-between gap-2">
              <span className="font-medium">{purposeTitle(change.purpose)}</span>
              <Badge tone={ACTIONS[change.action][0]}>{ACTIONS[change.action][1]}</Badge>
            </p>
            {change.action !== "keep" && <Line label="New" value={change.value} />}
            {(change.action === "conflict" || change.action === "manual") &&
              change.existing.map((value) => <Line key={value} label="There now" value={value} />)}
          </li>
        ))}
      </ul>
      {conflicts.map((purpose) => (
        <Checkbox
          key={purpose}
          label={`Replace what is there for “${purposeTitle(purpose)}”`}
          hint={
            purpose === "mx"
              ? "From then on new mail arrives here and no longer at the old place. Create the mailboxes first."
              : "Without this, the records there stay, and this part is not set up."
          }
          checked={replace.includes(purpose)}
          onChange={(event) => setReplace((old) => (event.target.checked ? [...old, purpose] : old.filter((one) => one !== purpose)))}
        />
      ))}
      {!something && conflicts.length === 0 && <p>There is nothing that we could add.</p>}
      <DialogActions>
        <Button variant="outline" onClick={() => !pending && close()}>
          {something || conflicts.length > 0 ? "Cancel" : "Close"}
        </Button>
        {something && <SubmitButton pending={pending} small>Set records at Cloudflare</SubmitButton>}
      </DialogActions>
    </form>
  );
}

function Line({ label, value }: { label: string; value: string }) {
  return (
    <p>
      <span className="text-muted-foreground">{label}: </span>
      <code className="font-mono text-[13px] break-all">{value}</code>
    </p>
  );
}

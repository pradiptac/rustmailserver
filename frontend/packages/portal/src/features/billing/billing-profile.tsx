"use client";

import { useState } from "react";
import { ErrorAlert, Field, optional, Select, SubmitButton, text, TextArea, useSubmit } from "../../components/form";
import { useNotice } from "../../components/notice";
import { useMe } from "../../components/shell";
import { Card, Facts, Loaded } from "../../components/ui";
import { api } from "../../lib/api";
import type { Party } from "../../lib/api-types";
import { may } from "../../lib/roles";
import { useApi } from "../../lib/use-api";
import { Button } from "../../ui/button";
import { stateName, STATES } from "./states";

/** Name, address, state and GSTIN, as they are entered in several places. */
export function PartyFields({ party, fields }: { party?: Party | null; fields: Record<string, string> }) {
  return (
    <>
      <Field label="Legal name" name="legal_name" defaultValue={party?.legal_name} error={fields.legal_name} maxLength={200} autoComplete="organization" required />
      <TextArea label="Address" name="address" defaultValue={party?.address} error={fields.address} maxLength={500} autoComplete="street-address" required />
      <Select label="State" name="state_code" defaultValue={party?.state_code ?? ""} error={fields.state_code} hint="It decides which tax applies." required>
        <option value="">Choose a state</option>
        {STATES.map(([code, name]) => (
          <option key={code} value={code}>{name}</option>
        ))}
      </Select>
      <Field label="GSTIN (optional)" name="gstin" defaultValue={party?.gstin ?? ""} error={fields.gstin} hint="Only if registered for GST. 15 characters; the first two are the state." maxLength={15} autoComplete="off" spellCheck={false} />
    </>
  );
}
export const partyOf = (data: FormData): Party => ({
  legal_name: text(data, "legal_name"),
  address: text(data, "address"),
  state_code: text(data, "state_code"),
  gstin: optional(data, "gstin")?.toUpperCase() ?? null,
});

/** The address of somebody on an invoice. */
export const PartyLines = ({ party }: { party: Party }) => (
  <>
    <span className="block font-medium">{party.legal_name}</span>
    <span className="block whitespace-pre-line">{party.address}</span>
    <span className="block">{stateName(party.state_code)}</span>
    {party.gstin && <span className="block">GSTIN {party.gstin}</span>}
  </>
);

function ProfileForm({ id, party, done, cancel }: { id: string; party: Party | null; done: (party: Party) => void; cancel?: () => void }) {
  const { onSubmit, pending, fields, message } = useSubmit(async (data) => {
    done(await api("put", "/api/v1/billing-profiles/{id}", { path: { id }, body: partyOf(data) }));
  });
  return (
    <form method="post" onSubmit={onSubmit} className="max-w-xl space-y-4">
      <ErrorAlert>{message}</ErrorAlert>
      <PartyFields party={party} fields={fields} />
      <div className="flex flex-wrap gap-2">
        <SubmitButton pending={pending} small>Save address</SubmitButton>
        {cancel && <Button variant="outline" onClick={cancel}>Cancel</Button>}
      </div>
    </form>
  );
}

/** Whom the invoices of a reseller or a customer are made out to. */
export function BillingProfile({ id, saved }: { id: string; saved?: () => void }) {
  const me = useMe();
  // `null` is an answer of its own here: nothing was entered yet.
  const found = useApi("/api/v1/billing-profiles/{id}", { path: { id } });
  const [editing, setEditing] = useState(false);
  const notify = useNotice();
  const manage = may(me, "billing:manage");
  const party = found.data ?? null;
  const ready = !found.loading && !found.error;
  return (
    <Card
      title="Billing address"
      action={
        ready && manage && party && !editing && (
          <Button variant="outline" size="sm" onClick={() => setEditing(true)}>Edit</Button>
        )
      }
    >
      {!ready ? (
        <Loaded from={found}>{() => null}</Loaded>
      ) : manage && (editing || !party) ? (
        <ProfileForm
          id={id}
          party={party}
          cancel={party ? () => setEditing(false) : undefined}
          done={(next) => {
            found.set(next);
            setEditing(false);
            notify("The billing address was saved. It counts for new invoices.");
            saved?.();
          }}
        />
      ) : party ? (
        <Facts
          items={[
            ["Legal name", party.legal_name],
            ["Address", <span key="address" className="whitespace-pre-line">{party.address}</span>],
            ["State", stateName(party.state_code)],
            ["GSTIN", party.gstin ?? "Not registered for GST"],
          ]}
        />
      ) : (
        <p>No billing address was entered yet.</p>
      )}
    </Card>
  );
}

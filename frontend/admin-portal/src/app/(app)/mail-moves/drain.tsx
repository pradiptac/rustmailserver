"use client";

import { FormDialog } from "@resellermail/portal/components/dialog";
import { Checkbox, Field, text } from "@resellermail/portal/components/form";
import { DataTable } from "@resellermail/portal/components/table";
import { Loaded } from "@resellermail/portal/components/ui";
import { api } from "@resellermail/portal/lib/api";
import type { MailNode, MailNodeDrained } from "@resellermail/portal/lib/api-types";
import { number } from "@resellermail/portal/lib/format";
import { LinkTo } from "@resellermail/portal/lib/links";
import { ApiFailure } from "@resellermail/portal/lib/session";
import { useState } from "react";
import { chosenTime, Impossible, TimeFields, useTargets } from "./parts";

/** Plans the moves of all domains of a server that is being emptied. */
export function DrainDialog({ node, close, done }: {
  node: MailNode;
  close: () => void;
  done: (result: MailNodeDrained) => void;
}) {
  const { nodes, possible, impossible } = useTargets(node.id);
  const [perDay, setPerDay] = useState("10");
  const [planned, setPlanned] = useState(0);
  const days = Math.ceil(node.domains / Number(perDay));
  return (
    <FormDialog
      title={`Plan the moves from ${node.name}`}
      submit="Plan moves"
      close={close}
      action={async (data) => {
        const mail_nodes = data.getAll("mail_nodes").map(String);
        if (mail_nodes.length === 0) throw new ApiFailure(0, "INVALID", "", { mail_nodes: "Choose at least one server." });
        const body = { mail_nodes, per_day: Number(text(data, "per_day")), ...chosenTime(data) };
        // The API plans some hundred domains at once and says whether there are more.
        for (let sum = 0; ; ) {
          const result = await api("post", "/api/v1/mail-nodes/{id}/drain", { path: { id: node.id }, body });
          sum += result.planned;
          setPlanned(sum);
          if (!result.more) return done({ ...result, planned: sum });
        }
      }}
    >
      {(fields) => (
        <>
          <p>Every domain on {node.name} gets a move of its own. The administrators of each customer get an email with the time.</p>
          <Loaded from={nodes}>
            {() => (
              <fieldset className="space-y-3" aria-describedby={fields.mail_nodes ? "drain-nodes" : undefined}>
                <legend className="mb-2 text-sm font-medium">New mail servers</legend>
                {possible.map((target) => (
                  <Checkbox
                    key={target.id}
                    name="mail_nodes"
                    value={target.id}
                    label={target.name}
                    hint={[target.region, target.state === "down" && "does not answer at the moment"].filter(Boolean).join(", ") || undefined}
                    defaultChecked
                  />
                ))}
                {possible.length === 0 && <p>No other server can take domains at the moment.</p>}
                <Impossible reasons={impossible} />
                {fields.mail_nodes && <p id="drain-nodes" className="text-sm text-destructive">{fields.mail_nodes}</p>}
              </fieldset>
            )}
          </Loaded>
          <TimeFields label="The first domains are closed at" />
          <Field
            label="Domains on one day"
            name="per_day"
            type="number"
            min={1}
            max={10000}
            required
            value={perDay}
            onChange={(event) => setPerDay(event.target.value)}
            error={fields.per_day}
            hint={
              Number.isFinite(days) && days > 0
                ? `The next ones follow a day later each, at the same time. For ${number(node.domains)} ${node.domains === 1 ? "domain" : "domains"} this takes ${days === 1 ? "one day" : `${number(days)} days`}.`
                : "The next ones follow a day later each, at the same time."
            }
          />
          <p role="status" className="text-sm">{planned > 0 && `${number(planned)} moves are planned so far…`}</p>
        </>
      )}
    </FormDialog>
  );
}

/** What was planned, and which domains cannot move and why. */
export function DrainResult({ result }: { result: MailNodeDrained }) {
  const rows = result.left.map((left) => ({ ...left, id: left.domain }));
  return (
    <section className="space-y-4">
      <h2 className="text-lg font-semibold">Result of the planning</h2>
      <p role="status" className={`alert alert-soft block ${rows.length > 0 ? "alert-warning" : "alert-success"}`}>
        {result.planned === 0 ? "No new move was planned." : `${number(result.planned)} ${result.planned === 1 ? "move was" : "moves were"} planned.`}{" "}
        {rows.length > 0
          ? `${number(rows.length)} ${rows.length === 1 ? "domain" : "domains"} cannot move for now. Correct what is missing, then plan again: domains with a move are left out.`
          : "No domain is left without a move."}
      </p>
      {rows.length > 0 && (
        <DataTable
          list={{ rows, error: null, loading: false, more: null, loadingMore: false, reload: () => undefined }}
          label="Domains that cannot move"
          empty=""
          columns={[
            { header: "Domain", cell: (row) => <LinkTo to="domain" id={row.domain}>{row.name}</LinkTo> },
            { header: "Why it cannot move", cell: (row) => row.reason },
          ]}
        />
      )}
    </section>
  );
}

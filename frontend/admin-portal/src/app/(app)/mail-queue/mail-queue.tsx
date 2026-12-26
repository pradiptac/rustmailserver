"use client";

import { FormDialog } from "@resellermail/portal/components/dialog";
import { useNotice } from "@resellermail/portal/components/notice";
import { DataTable, FilterBar, SearchFilter } from "@resellermail/portal/components/table";
import { Card, Loaded, PageHeader, StatusBadge, type Tone } from "@resellermail/portal/components/ui";
import { api } from "@resellermail/portal/lib/api";
import type { DeliveryStatus, MailNode, QueuedMessage } from "@resellermail/portal/lib/api-types";
import { bytes, dateTime, number } from "@resellermail/portal/lib/format";
import { useApi } from "@resellermail/portal/lib/use-api";
import { useFilters } from "@resellermail/portal/lib/use-filters";
import { RefreshCw } from "lucide-react";
import { useId, useState } from "react";

const DELIVERY: Record<DeliveryStatus, readonly [Tone, string]> = {
  waiting: ["info", "Waiting"],
  delayed: ["warning", "Delayed"],
  delivered: ["success", "Delivered"],
  failed: ["error", "Failed"],
};
const LIMIT = 100;

const from = (message: QueuedMessage) =>
  message.sender === "<>" || !message.sender ? "Automatic message" : message.sender;
const to = (message: QueuedMessage) => message.recipients.map(({ address }) => address).join(", ");

function Recipients({ message }: { message: QueuedMessage }) {
  return (
    <ul className="space-y-2">
      {message.recipients.map((recipient) => (
        <li key={recipient.address}>
          <span className="break-all">{recipient.address}</span>{" "}
          <StatusBadge value={recipient.status} map={DELIVERY} />
          <span className="block text-sm text-muted-foreground">
            {recipient.attempts === 0 ? "Not tried yet" : recipient.attempts === 1 ? "Tried once" : `Tried ${number(recipient.attempts)} times`}
            {recipient.last_error && <span className="break-words">: {recipient.last_error}</span>}
          </span>
        </li>
      ))}
    </ul>
  );
}

function Queue({ node }: { node: string }) {
  const notify = useNotice();
  const filters = useFilters();
  const address = filters.get("address");
  // Not read again by itself: every look is written to the audit log.
  const queue = useApi("/api/v1/mail-nodes/{id}/queue", { path: { id: node }, query: { address, limit: LIMIT } });
  const [chosen, setChosen] = useState<{ message: QueuedMessage; cancel: boolean } | null>(null);
  const rows = queue.data?.messages ?? [];
  const where = { path: { id: node, message: chosen?.message.id ?? "" } };
  return (
    <>
      <FilterBar>
        <SearchFilter filters={filters} name="address" label="Sender or recipient" />
        <button type="button" className="btn btn-sm" onClick={() => void queue.reload()}>
          <RefreshCw className="size-4" aria-hidden />
          Look again
        </button>
      </FilterBar>
      {queue.data && (rows.length < queue.data.total || !queue.data.complete) && (
        <div role="status" className="alert alert-soft alert-info">
          {queue.data.complete
            ? `${number(queue.data.total)} messages wait. The first ${number(rows.length)} are shown: search for an address to find others.`
            : "The queue is too long to search as a whole. Search for a domain, such as @example.com, to find more."}
        </div>
      )}
      <DataTable
        list={{ rows, error: queue.error, loading: queue.loading, reload: queue.reload, more: null, loadingMore: false }}
        label="Waiting messages"
        empty={address ? `No waiting message with “${address}”.` : "No message is waiting. Messages stay here while the receiving server cannot be reached or asks to try again later."}
        columns={[
          {
            header: "From",
            cell: (row) => (
              <>
                <span className="break-all">{from(row)}</span>
                <span className="block text-sm font-normal text-muted-foreground">{bytes(row.size)}</span>
              </>
            ),
          },
          { header: "To", cell: (row) => <Recipients message={row} /> },
          { header: "Waiting since", cell: (row) => dateTime(row.created_at) },
          { header: "Next attempt", cell: (row) => (row.next_attempt_at ? dateTime(row.next_attempt_at) : "–") },
          {
            header: "Actions",
            actions: true,
            cell: (row) => (
              <span className="flex flex-wrap justify-end gap-2">
                <button type="button" className="btn btn-sm" onClick={() => setChosen({ message: row, cancel: false })}>
                  Retry<span className="sr-only"> the message to {to(row)}</span>
                </button>
                <button type="button" className="btn btn-sm btn-outline btn-error" onClick={() => setChosen({ message: row, cancel: true })}>
                  Cancel<span className="sr-only"> the message to {to(row)}</span>
                </button>
              </span>
            ),
          },
        ]}
      />
      {chosen && (
        <FormDialog
          title={chosen.cancel ? "Remove this message?" : "Try to deliver now?"}
          submit={chosen.cancel ? "Remove message" : "Try now"}
          danger={chosen.cancel}
          close={() => setChosen(null)}
          action={async () => {
            await (chosen.cancel
              ? api("delete", "/api/v1/mail-nodes/{id}/queue/{message}", where)
              : api("post", "/api/v1/mail-nodes/{id}/queue/{message}/retry", where));
            await queue.reload();
            notify(chosen.cancel ? "The message was removed." : "The server tries now. Look again in a moment.");
          }}
        >
          <p className="break-words">From {from(chosen.message)} to {to(chosen.message)}.</p>
          <p>{chosen.cancel ? "It is not delivered, and the sender is not told. This cannot be undone." : "If it does not work, the server goes on trying as before."}</p>
        </FormDialog>
      )}
    </>
  );
}

function NodeSelect({ nodes, node }: { nodes: MailNode[]; node: string }) {
  const id = useId();
  const { set } = useFilters();
  return (
    <div>
      <label htmlFor={id} className="mr-2 text-sm">Mail server</label>
      <select id={id} className="select select-sm w-auto" value={node} onChange={(event) => set("node", event.target.value)}>
        {nodes.map((entry) => <option key={entry.id} value={entry.id}>{entry.name}</option>)}
      </select>
    </div>
  );
}

function NoKey({ node }: { node: MailNode }) {
  return (
    <Card title={`The queue of ${node.name} cannot be shown`}>
      <div className="max-w-prose space-y-3">
        <p>The platform has no key for the queue of this server. Mail there is delivered as usual.</p>
        {node.last_check?.queue_length != null && <p>The last check counted {number(node.last_check.queue_length)} waiting messages.</p>}
        <p>
          Enter the key in the settings of the API as <code className="font-mono text-sm break-all">RM__MAIL_NODES__{node.name.toUpperCase()}__API_KEY</code>,
          then restart the API.
        </p>
      </div>
    </Card>
  );
}

export function MailQueue() {
  const nodes = useApi("/api/v1/mail-nodes");
  const wanted = useFilters().get("node");
  const all = nodes.data;
  const node = all?.find((entry) => entry.id === wanted) ?? all?.find((entry) => entry.queue_available) ?? all?.[0];
  return (
    <>
      <PageHeader title="Mail queue" hint="Messages that wait for delivery to other servers. Every look at them is written to the audit log.">
        {node && all && all.length > 1 && <NodeSelect nodes={all} node={node.id} />}
      </PageHeader>
      <Loaded from={nodes}>{() => !node ? <p>There is no mail server yet.</p> : node.queue_available ? <Queue key={node.id} node={node.id} /> : <NoKey node={node} />}</Loaded>
    </>
  );
}

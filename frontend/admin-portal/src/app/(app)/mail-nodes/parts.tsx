import { StatusBadge, type Tone } from "@resellermail/portal/components/ui";
import type { MailNode, MailNodeFailure, MailNodeState, MailNodeStatus } from "@resellermail/portal/lib/api-types";
import { ago, bytes, dateTime, number } from "@resellermail/portal/lib/format";

/** What a server is used for, as a person decided. */
const USE: Record<MailNodeStatus, readonly [Tone, string]> = {
  new: ["info", "New"],
  active: ["success", "In use"],
  maintenance: ["warning", "Maintenance"],
  draining: ["warning", "Being emptied"],
};

/** How it is, as the checks found. */
const HEALTH: Record<MailNodeState, readonly [Tone, string]> = {
  up: ["success", "Running"],
  down: ["error", "Down"],
  unknown: ["warning", "Not checked lately"],
};

const SECRETS: Record<"shown", readonly [Tone, string]> = { shown: ["error", "Shows password hashes"] };

const FAILURES: Partial<Record<MailNodeFailure, string>> = {
  unauthorized: "It did not accept our key.",
  forbidden: "Our key may not do this there.",
  busy: "It is overloaded.",
  unavailable: "It did not answer.",
};

export const statusText = (status: MailNodeStatus) => USE[status][1];
export const hasAddress = (node: MailNode) => Boolean(node.ipv4 ?? node.ipv6);

export const UseBadge = ({ node }: { node: MailNode }) => <StatusBadge value={node.status} map={USE} />;

export function Use({ node }: { node: MailNode }) {
  return (
    <>
      <UseBadge node={node} />
      {node.status === "active" && (
        <span className="mt-1 block text-sm font-normal text-muted-foreground">{node.has_room ? "Has room for new domains" : "Full: takes no new domains"}</span>
      )}
    </>
  );
}

export function Health({ node: { state, down_since, last_check: check, shows_secrets } }: { node: MailNode }) {
  return (
    <>
      <StatusBadge value={state} map={HEALTH} />
      <span className="mt-1 block text-sm font-normal text-muted-foreground">
        {down_since ? `Since ${dateTime(down_since)}` : check ? `Checked ${ago(check.checked_at)}` : "Never checked"}
      </span>
      {check && !check.reachable && (
        <span className="block text-sm font-normal">{(check.error && FAILURES[check.error]) ?? "It gave an unexpected answer."}</span>
      )}
      {shows_secrets && <span className="mt-1 block"><StatusBadge value="shown" map={SECRETS} /></span>}
    </>
  );
}

/** Such as "12 of 100". Without a limit only what there is. */
export const against = (count: number, limit: number | null | undefined, show = number) =>
  limit == null ? show(count) : `${show(count)} of ${show(limit)}`;

export const storage = (node: MailNode) => against(node.used_bytes, node.storage_bytes, bytes);

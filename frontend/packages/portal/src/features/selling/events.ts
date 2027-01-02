/** What happens here and the other portal can be told, in the words of these pages. */
export const EVENTS: readonly (readonly [group: string, events: readonly (readonly [kind: string, text: string])[]])[] = [
  ["Customers", [
    ["customer.suspended", "A customer was suspended"],
    ["customer.restored", "A customer was restored"],
    ["customer.closed", "A customer was closed"],
    ["customer.erased", "The data of a customer was erased"],
  ]],
  ["Resellers", [
    ["reseller.suspended", "A reseller was suspended"],
    ["reseller.restored", "A reseller was restored"],
    ["reseller.closed", "A reseller was closed"],
  ]],
  ["Given by a reseller", [
    ["customer.share_given", "A reseller gave a customer a share"],
    ["customer.share_changed", "A reseller changed a share"],
    ["customer.share_ended", "A reseller took a share back"],
    ["reseller.total_given", "A reseller gave another one a total"],
    ["reseller.total_changed", "A reseller changed the total of another one"],
    ["reseller.total_ended", "A reseller ended the total of another one"],
  ]],
  ["Abuse", [
    ["customer.sending_blocked", "Sending was stopped for a customer"],
    ["customer.sending_allowed", "A customer may send again"],
    ["abuse_case.opened", "A case of abuse was opened"],
    ["abuse_case.closed", "A case of abuse was closed"],
  ]],
  ["Domains and mailboxes", [
    ["domain.verified", "A domain was proven"],
    ["domain.claim_expired", "A domain was removed, never proven"],
    ["domain.deleted", "A domain was deleted"],
    ["mailbox.created", "A mailbox was created"],
    ["mailbox.deleted", "A mailbox was destroyed"],
  ]],
  ["This platform", [["platform.restored", "The platform came back from a backup, so everything should be compared"]]],
];

const TEXTS = new Map<string, string>([...EVENTS.flatMap(([, events]) => events), ["test", "Test message"]]);
export const eventText = (kind: string) => TEXTS.get(kind) ?? kind;

/** With those that only a newer API knows, so that saving never takes one away unseen. */
export function grouped(kinds: readonly string[]) {
  const known = EVENTS.map(([group, events]) => [group, events.filter(([kind]) => kinds.includes(kind))] as const);
  const others = kinds.filter((kind) => !TEXTS.has(kind)).map((kind) => [kind, kind] as const);
  return [...known, ["Others", others] as const].filter(([, events]) => events.length > 0);
}

const PROBLEMS: Record<string, string> = {
  redirect: "Your portal sent us to another address. Enter that one here.",
  timeout: "No answer in time.",
  unreachable: "Your portal could not be reached.",
  certificate: "The certificate of your portal is not valid.",
  unknown_name: "The name of your portal is unknown. Check the address.",
  private_address: "The name leads to a private network, which is not allowed.",
  own_address: "The name leads to this platform itself.",
  receiver_removed: "The address was removed before this could be sent.",
  restored: "Was waiting when the platform came back from a backup. Not sent.",
  secret: "The secret cannot be read any more. Make a new one.",
};
/** Why a message did not arrive, and what to do. */
export const problemText = (problem: string, status?: number | null) =>
  problem === "status" ? `Your portal answered with the error ${status ?? "unknown"}.` : (PROBLEMS[problem] ?? problem);

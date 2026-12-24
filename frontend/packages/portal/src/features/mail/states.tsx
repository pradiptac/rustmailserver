import { Badge, type Tone } from "../../components/ui";
import type { Domain, Mailbox, SuspensionReason } from "../../lib/api-types";

type Look = readonly [tone: Tone, text: string];

function domainState(domain: Domain): Look {
  if (domain.status === "deleting") return ["neutral", "Being deleted"];
  if (domain.status === "suspended") return ["error", "Suspended"];
  if (domain.name_taken) return ["error", "In use elsewhere"];
  if (domain.being_prepared) return ["info", "Being prepared"];
  if (domain.status === "pending") return ["info", "Prove ownership"];
  if (domain.status === "verified") return ["info", "Being set up"];
  if (!domain.sending_since) return ["warning", "Set up DNS"];
  if (domain.dns_ok === false) return ["warning", "Check DNS"];
  return ["success", "Working"];
}

export function DomainBadge({ domain }: { domain: Domain }) {
  const [tone, text] = domainState(domain);
  return <Badge tone={tone}>{text}</Badge>;
}

function mailboxState(box: Mailbox): Look {
  if (box.status === "purging") return ["error", "Being destroyed"];
  if (box.status === "deleting") return ["error", "Deleted"];
  if (box.status === "suspended") return ["error", "Suspended"];
  if (box.domain_suspended) return ["error", "Domain suspended"];
  if (box.access === "blocked" || box.access === "refused") return ["error", "Blocked"];
  if (box.status === "provisioning") return ["info", "Being created"];
  if (box.access === "no_sending") return ["warning", "Cannot send yet"];
  if (!box.allowed.sending) return ["neutral", "Receives only"];
  return ["success", "Active"];
}

export function MailboxBadge({ box }: { box: Mailbox }) {
  const [tone, text] = mailboxState(box);
  return <Badge tone={tone}>{text}</Badge>;
}

export const REASONS: Record<SuspensionReason, string> = {
  billing: "Not paid",
  abuse: "Abuse",
  admin: "Other reason",
};

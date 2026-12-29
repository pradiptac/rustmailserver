import { Badge, type Tone } from "../../components/ui";
import type { Domain, Mailbox, SuspensionReason } from "../../lib/api-types";
import { date } from "../../lib/format";
import { Alert } from "../../ui/alert";
import { away } from "./days";

type Look = readonly [tone: Tone, text: string];

function domainState(domain: Domain): Look {
  if (domain.status === "deleting") return ["neutral", "Being deleted"];
  if (domain.status === "suspended") return ["error", "Suspended"];
  if (domain.moving) return ["info", "Being moved"];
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
  if (box.handed_over) return ["neutral", "Handed over"];
  if (box.status === "suspended") return ["error", "Suspended"];
  if (box.domain_suspended) return ["error", "Domain suspended"];
  if (box.access === "blocked" || box.access === "refused") return ["error", "Blocked"];
  if (box.password_lost_at) return ["error", "Needs a new password"];
  if (box.two_step_locked) return ["error", "Waits for two-step sign-in"];
  if (box.sending_block || box.customer_sending_blocked_at) return ["error", "Sending blocked"];
  if (box.moving) return ["info", "Being moved"];
  if (box.status === "provisioning") return ["info", "Being created"];
  if (box.awaiting_password) {
    return box.invitation && !box.invitation.expired ? ["info", "Waiting for the owner"] : ["warning", box.invitation ? "Invitation expired" : "No password yet"];
  }
  if (box.access === "no_sending") return ["warning", "Cannot send yet"];
  if (!box.allowed.sending) return ["neutral", "Receives only"];
  return ["success", "Active"];
}

export function MailboxBadge({ box }: { box: Mailbox }) {
  const [tone, text] = mailboxState(box);
  return <Badge tone={tone}>{text}</Badge>;
}

/** Whether a mailbox is opened with a code from a phone, for lists. */
export function TwoStepBadge({ box }: { box: Mailbox }) {
  if (box.two_step === "on") return <Badge tone="success">On</Badge>;
  if (box.two_step_exempt) return <Badge tone="neutral">Exempt</Badge>;
  if (box.two_step_locked) return <Badge tone="error">Not set up</Badge>;
  if (box.two_step_due_at) return <Badge tone="warning">Until {date(box.two_step_due_at)}</Badge>;
  return <Badge tone="neutral">{box.two_step === "off" ? "Off" : "Not known yet"}</Badge>;
}

/** That the person is away, next to the state of the mailbox. Nothing without an automatic reply. */
export function ReplyBadge({ box }: { box: Mailbox }) {
  const { absence } = box;
  if (!absence?.enabled || absence.state === "ended") return null;
  // Nobody gets an answer then, so "Away" alone would be wrong.
  if (absence.state === "own_filters") return <Badge tone="warning">Reply needs a decision</Badge>;
  if (absence.paused) return <Badge tone="neutral">Reply paused</Badge>;
  return <Badge tone="info">{away(absence)}</Badge>;
}

/** Why nothing can be changed for a while. What the API then refuses is switched off next to it. */
export function MovingNote({ mailbox, suspend }: { mailbox?: boolean; suspend: boolean }) {
  return (
    <Alert tone="info">
      {mailbox ? "The domain of this mailbox" : "This domain"} is being moved to another server, usually for less than an hour. Until then
      nobody can sign in or send. No mail is lost. Meanwhile{" "}
      {mailbox ? "the mailbox" : "the domain and its mailboxes"} cannot be changed{suspend ? ", only suspended." : "."}
    </Alert>
  );
}

export const REASONS: Record<SuspensionReason, string> = {
  billing: "Not paid",
  abuse: "Abuse",
  admin: "Other reason",
};

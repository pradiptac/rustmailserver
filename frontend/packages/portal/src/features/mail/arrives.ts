import type { DomainDetail, MailArrives } from "../../lib/api-types";

type Known = Pick<DomainDetail, "mail_arrives" | "copying_import"> & {
  records: readonly Pick<DomainDetail["records"][number], "purpose" | "state" | "failing_since" | "checked_at">[];
};
const mxOf = ({ records }: Known) => records.find((record) => record.purpose === "mx");

/** Old mail is still being copied, so the MX record has to stay as it is for now. */
export const mxHasToWait = (domain: Known) => Boolean(domain.copying_import) && mxOf(domain)?.state !== "verified";

/**
 * Where mail goes, as long as another provider gets some of it. Whether that is an old one,
 * nobody knows: a new domain mostly points to where it was bought.
 */
export function wayOfMail(domain: Known) {
  const { mail_arrives } = domain;
  const mx = mxOf(domain);
  if (mail_arrives !== "elsewhere" && mail_arrives !== "split") return null;
  // Until the first answer of DNS, the API takes the careful way.
  if (!mx?.checked_at) return { tone: "info", text: "We do not know yet where mail for this domain goes: DNS has not answered so far." } as const;
  if (mx.failing_since) {
    return {
      tone: "info",
      text: `We do not know where mail for this domain goes at the moment, because DNS does not answer. At its last answer, ${mail_arrives === "split" ? "a part of it" : "it"} went to another provider.`,
    } as const;
  }
  const when = mxHasToWait(domain) ? "Do not change it yet: old mail is still being copied." : "";
  if (mail_arrives === "elsewhere") {
    return { tone: "info", text: `Mail for this domain goes to another provider. That is decided by its MX record, which names the server that gets the mail. ${when}`.trim() } as const;
  }
  return {
    tone: "warning",
    text: `Some mail arrives here already, the rest still goes to another provider. Look into both mailboxes until the MX record, which names the server that gets the mail, is changed. ${when}`.trim(),
  } as const;
}

/** If no refused mail is known. What another provider refuses, nobody tells us. */
export const nobodyWrote = (arrives?: MailArrives | null) =>
  arrives === "elsewhere" || arrives === "split"
    ? "Nothing was refused here. As long as mail goes to another provider, we do not see what is refused there."
    : "Nobody wrote to an unknown address.";

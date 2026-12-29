import { Checkbox } from "../../components/form";
import type { MailboxUses } from "../../lib/api-types";

export const USES: readonly (readonly [keyof MailboxUses, label: string, hint: string])[] = [
  ["imap", "Mail programs with IMAP", "For Outlook, Thunderbird, Apple Mail and phones. Mail stays on the server and looks the same on every device."],
  ["pop3", "Mail programs with POP3", "Older way: the program usually takes the mail off the server, and it is then missing in webmail and on other devices."],
  ["manage_sieve", "Filters from mail programs", "Lets programs change the filters (ManageSieve). Few people need it."],
  ["dav", "Calendar and contacts on phones", "Lets phones and programs keep calendar and contacts up to date (CalDAV and CardDAV). Webmail shows them in any case."],
  ["sending", "Sending mail", "From mail programs and from webmail. When off, the mailbox only receives."],
];

/** What a mailbox may be used for. Read it with `chosenUses`. */
export function AllowedFields({ allowed }: { allowed: MailboxUses }) {
  return (
    <div className="space-y-4">
      {USES.map(([use, label, hint]) => (
        <Checkbox key={use} name={use} label={label} hint={hint} defaultChecked={allowed[use]} />
      ))}
    </div>
  );
}

export const chosenUses = (data: FormData): MailboxUses => ({
  imap: data.has("imap"),
  pop3: data.has("pop3"),
  manage_sieve: data.has("manage_sieve"),
  dav: data.has("dav"),
  sending: data.has("sending"),
});

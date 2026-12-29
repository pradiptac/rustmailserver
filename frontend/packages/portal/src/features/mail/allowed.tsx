import { Checkbox } from "../../components/form";
import type { ChangeMailboxUses, MailboxUses } from "../../lib/api-types";

export const USES: readonly (readonly [keyof MailboxUses, label: string, hint: string])[] = [
  ["imap", "Mail programs with IMAP", "For Outlook, Thunderbird, Apple Mail and phones. Mail stays on the server and looks the same on every device."],
  ["pop3", "Mail programs with POP3", "Older way: the program usually takes the mail off the server, and it is then missing in webmail and on other devices."],
  ["manage_sieve", "Filters from mail programs", "Lets programs change the filters (ManageSieve). Few people need it."],
  ["dav", "Calendar and contacts on phones", "Lets phones and programs keep calendar and contacts up to date (CalDAV and CardDAV). Webmail shows them in any case."],
  ["active_sync", "Phones with ActiveSync", "Mail, calendar and contacts on a phone with one account, which most phones call Exchange. It works only while the sign-in rules of the company allow it as well."],
  ["sending", "Sending mail", "From mail programs and from webmail. When off, the mailbox only receives."],
];

/** ActiveSync is not spoken of where the operator does not offer it. */
export const usesWith = (activeSync: boolean) => USES.filter(([use]) => use !== "active_sync" || activeSync);

/** What a mailbox may be used for. Read it with `chosenUses` and the same `activeSync`. */
export function AllowedFields({ allowed, activeSync }: { allowed: MailboxUses; activeSync: boolean }) {
  return (
    <div className="space-y-4">
      {usesWith(activeSync).map(([use, label, hint]) => (
        <Checkbox key={use} name={use} label={label} hint={hint} defaultChecked={allowed[use]} />
      ))}
    </div>
  );
}

export const chosenUses = (data: FormData, activeSync: boolean): ChangeMailboxUses => ({
  imap: data.has("imap"),
  pop3: data.has("pop3"),
  manage_sieve: data.has("manage_sieve"),
  dav: data.has("dav"),
  // What was not shown stays as it is.
  active_sync: activeSync ? data.has("active_sync") : undefined,
  sending: data.has("sending"),
});

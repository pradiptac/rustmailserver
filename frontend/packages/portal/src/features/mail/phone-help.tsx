import type { ReactNode } from "react";
import type { PhoneSettings } from "../../lib/api-types";
import { CopyValue } from "./parts";

/** Whether a phone can use the mailbox at all. */
export const phonesCan = ({ mail, calendars, contacts, active_sync }: PhoneSettings) => Boolean(mail.imap || calendars || contacts || active_sync);

export const Steps = ({ children }: { children: ReactNode[] }) => <ol className="list-decimal space-y-1.5 pl-5">{children.map((line, index) => <li key={index}>{line}</li>)}</ol>;
const Part = ({ title, children }: { title: string; children: ReactNode }) => (
  <div className="space-y-2.5">
    <h3 className="font-medium">{title}</h3>
    {children}
  </div>
);

function MailServers({ mail }: Pick<PhoneSettings, "mail">) {
  return (
    <>
      {mail.imap && <CopyValue label="Incoming mail server (IMAP)" value={mail.imap.server} hint={`Port ${mail.imap.port}, with SSL/TLS`} />}
      {mail.smtp && <CopyValue label="Outgoing mail server (SMTP)" value={mail.smtp.server} hint={`Port ${mail.smtp.port}, with SSL/TLS, and the same user name and password`} />}
    </>
  );
}

type ByHand = { phones: PhoneSettings; /** The user name stands above already. */ named?: boolean };

/** Without a profile, for a phone that shall be set up by typing. */
export function IphoneByHand({ phones, named }: ByHand) {
  const { username, mail, calendars, contacts, active_sync: exchange } = phones;
  const dav = calendars ?? contacts;
  return (
    <div className="space-y-5">
      {!named && <CopyValue label="User name" value={username} />}
      {exchange && (
        <Part title="Mail, calendar and contacts together">
          <Steps>
            {["Open Settings, then Apps, Mail, Mail Accounts, Add Account, and choose Microsoft Exchange.", "Enter the user name as email address, and choose Configure Manually.", "Enter the app password, the server below and the user name once more. Domain stays empty."]}
          </Steps>
          <CopyValue label="Server" value={exchange.server} />
        </Part>
      )}
      {mail.imap && (
        <Part title={exchange ? "Or only mail" : "Mail"}>
          <Steps>{["Open Settings, then Apps, Mail, Mail Accounts, Add Account, Other.", "Choose Add Mail Account.", "Enter your name, the user name as email address, and the app password.", "If the iPhone asks for servers, enter these:"]}</Steps>
          <MailServers mail={mail} />
        </Part>
      )}
      {dav && (
        <Part title={exchange ? "Or only calendar and contacts" : "Calendar and contacts"}>
          <Steps>
            {[
              calendars && "Open Settings, then Apps, Calendar, Calendar Accounts, Add Account, Other, and choose Add CalDAV Account.",
              contacts && `${calendars ? "For contacts the same" : "Open Settings, then Apps,"} under Contacts, with Add CardDAV Account.`,
              "Enter the server, the user name and the app password.",
            ].filter(Boolean)}
          </Steps>
          <CopyValue label="Server for calendar and contacts" value={dav.server} />
        </Part>
      )}
    </div>
  );
}

/** With ActiveSync one account is enough. Without it, Android itself knows no calendars and contacts of others. */
export function AndroidByHand({ phones, named }: ByHand) {
  const { username, mail, calendars, contacts, active_sync: exchange } = phones;
  const dav = calendars ?? contacts;
  return (
    <div className="space-y-5">
      {!named && <CopyValue label="User name" value={username} />}
      {exchange && (
        <Part title="Mail, calendar and contacts together">
          <Steps>
            {["Open the app for mail, for example Gmail, and add an account.", "Choose Exchange. Some phones call it Exchange and Office 365.", "Enter the user name as email address, and the app password.", "If the phone asks for a server, enter the one below. Domain stays empty."]}
          </Steps>
          <CopyValue label="Server" value={exchange.server} />
          <p className="text-muted-foreground">The phone may say that the server can then manage or erase it. It says so for every account of this kind. We have no function that erases a phone.</p>
        </Part>
      )}
      {mail.imap && (
        <Part title={exchange ? "Or only mail" : "Mail"}>
          <Steps>{["Open the Gmail app and press your picture at the top.", "Choose Add another account, then Other.", "Enter the user name, choose Personal (IMAP), and enter the app password.", "If the phone asks for servers, enter these:"]}</Steps>
          <MailServers mail={mail} />
        </Part>
      )}
      {dav && (
        <Part title={exchange ? "Or only calendar and contacts" : "Calendar and contacts"}>
          <Steps>{["Android needs an extra app for this, such as DAVx5 from Google Play or F-Droid.", "In the app, add an account and choose the way with URL and user name.", "Enter the address below, the user name and the app password, and choose what to keep up to date."]}</Steps>
          {calendars && <CopyValue label="Address for calendars" value={calendars.url} />}
          {contacts && <CopyValue label="Address for contacts" value={contacts.url} hint={calendars ? "Only if your contacts do not appear with the first address." : undefined} />}
        </Part>
      )}
    </div>
  );
}

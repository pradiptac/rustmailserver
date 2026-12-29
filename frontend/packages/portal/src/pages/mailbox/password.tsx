"use client";

import { ExternalLink } from "lucide-react";
import { useState } from "react";
import { Checkbox } from "../../components/form";
import { PasswordForm } from "../../components/new-password";
import type { PasswordLink } from "../../lib/api-types";
import { dateTime } from "../../lib/format";
import { ApiFailure, publicCall } from "../../lib/session";
import { Alert } from "../../ui/alert";
import { buttonLook } from "../../ui/button";
import { Title } from "../title";
import { ForgotLink, Opened, SecurityPageLink, WithLink } from "./opened";

const HELP = (
  <p>
    If you have chosen a password already, sign in to your webmail with it. If not, ask the administrator of your company for a new link.
    You can also try <ForgotLink />
  </p>
);

/** The owner of a mailbox chooses its password, invited by an administrator. */
export function ChooseMailboxPassword() {
  return (
    <WithLink title="Choose your password" help={HELP}>
      {(token) => <MailboxPassword token={token} />}
    </WithLink>
  );
}

/** With the token of an invitation, or of a code for a forgotten password. */
export function MailboxPassword({ token }: { token: string }) {
  return (
    <Opened<PasswordLink> token={token} endpoint="/api/v1/mailbox-password/open" title="Choose your password" help={HELP}>
      {(link) => <Choose token={token} link={link} />}
    </Opened>
  );
}

function Choose({ token, link }: { token: string; link: PasswordLink }) {
  const [done, setDone] = useState(false);
  const [useless, setUseless] = useState(false);
  const { address, purpose, product, webmail_url, sent_to_hint: hint } = link;
  if (done) {
    return (
      <>
        <Title>Your password is set</Title>
        <Alert role="status" tone="success">You can sign in in about a minute, with {address} and your new password.</Alert>
        <a href={webmail_url} rel="noopener" className={buttonLook({ size: "lg", className: "w-full" })} autoFocus>
          <ExternalLink aria-hidden />
          Go to webmail
        </a>
        <div className="space-y-2 text-sm text-muted-foreground">
          {purpose === "reset" && (
            <p>Your mail programs and your phone ask for the new password. App passwords do not work any more: <SecurityPageLink>make new ones</SecurityPageLink>.</p>
          )}
          <p>Never tell anybody this password, not even your administrator or your support.</p>
        </div>
      </>
    );
  }
  return (
    <>
      <Title hint={<>For the mailbox <strong className="font-medium wrap-anywhere text-foreground">{address}</strong>{purpose === "invite" && ` at ${product}`}. The link works until {dateTime(link.expires_at)}.</>}>
        Choose your password
      </Title>
      <PasswordForm
        action="Set password"
        before={useless && HELP}
        send={async (password, data) => {
          try {
            await publicCall("/api/v1/mailbox-password/set", { token, password, keep_recovery: data.has("keep_recovery") });
          } catch (failure) {
            if (failure instanceof ApiFailure && failure.code === "INVALID_LINK") setUseless(true);
            throw failure;
          }
          setDone(true);
        }}
      >
        {/* For password managers, which would otherwise not know what the password belongs to. */}
        <input type="text" name="username" autoComplete="username" value={address} readOnly hidden />
        {hint && (
          <Checkbox
            name="keep_recovery"
            defaultChecked
            label={<span className="wrap-anywhere">Use {hint} if I forget my password</span>}
            hint="Then you get a code there and need nobody’s help. Only for an address that nobody else reads."
          />
        )}
      </PasswordForm>
    </>
  );
}

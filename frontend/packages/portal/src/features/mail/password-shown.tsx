"use client";

import { SecretDialog } from "../../components/dialog";
import { CopyValue, Webmail, useIsCustomer } from "./parts";

export type Shown = { address: string; password: string };

/** A generated password, once. */
export function PasswordShown({ address, password, close }: Shown & { close: () => void }) {
  const own = useIsCustomer();
  return (
    <SecretDialog title="Password of the mailbox" close={close}>
      <CopyValue label="Email address" value={address} />
      <CopyValue label="Password" value={password} />
      <p className="text-muted-foreground">
        Give both to the person who uses the mailbox, best not in the same message. They sign in at the{" "}
        <Webmail>webmail</Webmail>{own ? "" : " of their brand"} and can choose a password of their own there.
      </p>
    </SecretDialog>
  );
}

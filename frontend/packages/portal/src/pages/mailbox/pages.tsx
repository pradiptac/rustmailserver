import type { Metadata } from "next";
import { ForgotMailboxPassword } from "./forgot";
import { ChooseMailboxPassword } from "./password";
import { MailboxSecurityPage } from "./security/page";
import { ConfirmRecovery, RecoveryAddress, UndoRecovery } from "./recovery";

/*
 * For owners of mailboxes, who have no account in the portal. The webmail and our emails lead here.
 * Only the customer portal has them, because it has the address of the brand.
 */

export const passwordMetadata: Metadata = { title: "Choose your password" };
export const PasswordPage = () => <ChooseMailboxPassword />;

export const forgotMetadata: Metadata = { title: "Forgot the password of your mailbox" };
export const ForgotPage = () => <ForgotMailboxPassword />;

export const recoveryMetadata: Metadata = { title: "Private address for a forgotten password" };
export const RecoveryPage = () => <RecoveryAddress />;

export const confirmMetadata: Metadata = { title: "Confirm your private address" };
export const ConfirmPage = () => <ConfirmRecovery />;

export const undoMetadata: Metadata = { title: "Take the change back" };
export const UndoPage = () => <UndoRecovery />;

export const securityMetadata: Metadata = { title: "Security of my mailbox" };
export const SecurityPage = () => <MailboxSecurityPage />;

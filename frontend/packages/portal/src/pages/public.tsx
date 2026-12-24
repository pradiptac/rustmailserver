import type { Metadata } from "next";
import { NewPassword } from "../components/new-password";
import { ConfirmEmail } from "./confirm-email";
import { ForgotPassword } from "./forgot-password";
import { SignInFlow } from "./sign-in-flow";

/* The pages before the sign-in, the same in every portal. */

export const signInMetadata: Metadata = { title: "Sign in" };
export const SignInPage = () => <SignInFlow />;

export const forgotMetadata: Metadata = { title: "Forgot password" };
export const ForgotPasswordPage = () => (
  <>
    <h1 className="text-2xl font-semibold">Forgot your password?</h1>
    <ForgotPassword />
  </>
);

export const resetMetadata: Metadata = { title: "Reset password" };
export const ResetPasswordPage = () => (
  <>
    <h1 className="text-2xl font-semibold">Choose a new password</h1>
    <p>This signs you out on every device.</p>
    <NewPassword
      endpoint="/api/v1/auth/password/reset"
      action="Change password"
      done="Your password was changed."
      help="If you have chosen a new password already, sign in with it. Otherwise ask for a new link."
    />
  </>
);

export const invitationMetadata: Metadata = { title: "Accept invitation" };
export const AcceptInvitationPage = () => (
  <>
    <h1 className="text-2xl font-semibold">Welcome</h1>
    <p>Choose a password for your new account.</p>
    <NewPassword
      endpoint="/api/v1/auth/invitation/accept"
      action="Create account"
      done="Your account is ready."
      help="If you have chosen a password already, sign in with it. Otherwise ask whoever invited you for a new invitation."
    />
  </>
);

export const confirmEmailMetadata: Metadata = { title: "Confirm email address" };
export const ConfirmEmailPage = () => (
  <>
    <h1 className="text-2xl font-semibold">Confirm your new address</h1>
    <p>From then on you sign in with it.</p>
    <ConfirmEmail />
  </>
);

import type { Metadata } from "next";
import { NewPassword } from "../components/new-password";
import { ConfirmEmail } from "./confirm-email";
import { ForgotPassword } from "./forgot-password";
import { SignInFlow } from "./sign-in-flow";
import { Title } from "./title";

const SIGN_IN = { href: "/sign-in", label: "Sign in" };
const WAYS = [SIGN_IN, { href: "/forgot-password", label: "Forgot your password?" }];

/* The pages before the sign-in, the same in every portal. */

export const signInMetadata: Metadata = { title: "Sign in" };
export const SignInPage = () => <SignInFlow />;

export const forgotMetadata: Metadata = { title: "Forgot password" };
export const ForgotPasswordPage = () => <ForgotPassword />;

export const resetMetadata: Metadata = { title: "Reset password" };
export const ResetPasswordPage = () => (
  <>
    <Title hint="This signs you out on every device.">Choose a new password</Title>
    <NewPassword
      endpoint="/api/v1/auth/password/reset"
      action="Change password"
      done="Your password was changed."
      next={SIGN_IN}
      ways={WAYS}
      help="If you have chosen a new password already, sign in with it. Otherwise ask for a new link."
    />
  </>
);

export const invitationMetadata: Metadata = { title: "Accept invitation" };
export const AcceptInvitationPage = () => (
  <>
    <Title hint="Choose a password for your new account.">Welcome</Title>
    <NewPassword
      endpoint="/api/v1/auth/invitation/accept"
      action="Create account"
      done="Your account is ready."
      next={SIGN_IN}
      ways={WAYS}
      help="If you have chosen a password already, sign in with it. Otherwise ask whoever invited you for a new invitation."
    />
  </>
);

export const confirmEmailMetadata: Metadata = { title: "Confirm email address" };
export const ConfirmEmailPage = () => (
  <>
    <Title hint="From then on you sign in with it.">Confirm your new address</Title>
    <ConfirmEmail />
  </>
);

import type { Metadata } from "next";
import { NewPassword } from "../components/new-password";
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
    />
  </>
);

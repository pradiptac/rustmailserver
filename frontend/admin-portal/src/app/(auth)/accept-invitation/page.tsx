import type { Metadata } from "next";
import { NewPassword } from "@/components/new-password";

export const metadata: Metadata = { title: "Accept invitation" };

export default function AcceptInvitationPage() {
  return (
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
}

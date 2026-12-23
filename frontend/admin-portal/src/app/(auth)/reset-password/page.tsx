import type { Metadata } from "next";
import { NewPassword } from "@/components/new-password";

export const metadata: Metadata = { title: "Reset password" };

export default function ResetPasswordPage() {
  return (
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
}

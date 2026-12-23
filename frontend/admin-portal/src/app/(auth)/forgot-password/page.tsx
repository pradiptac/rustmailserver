import type { Metadata } from "next";
import { ForgotPassword } from "./forgot-password";

export const metadata: Metadata = { title: "Forgot password" };

export default function ForgotPasswordPage() {
  return (
    <>
      <h1 className="text-2xl font-semibold">Forgot your password?</h1>
      <ForgotPassword />
    </>
  );
}

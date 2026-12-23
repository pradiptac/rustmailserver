import type { Metadata } from "next";
import { Profile } from "@resellermail/portal/pages/profile";

export const metadata: Metadata = { title: "Profile" };

export default function Page() {
  return <Profile />;
}

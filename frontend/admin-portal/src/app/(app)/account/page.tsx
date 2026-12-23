import type { Metadata } from "next";
import { Sessions } from "./sessions";

export const metadata: Metadata = { title: "My sessions" };

export default function AccountPage() {
  return <Sessions />;
}

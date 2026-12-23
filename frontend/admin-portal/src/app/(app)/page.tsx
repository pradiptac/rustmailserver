import type { Metadata } from "next";
import { Status } from "./status";

export const metadata: Metadata = { title: "System status" };

export default function StatusPage() {
  return <Status />;
}

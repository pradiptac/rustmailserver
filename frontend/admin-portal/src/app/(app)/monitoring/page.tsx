import type { Metadata } from "next";
import { Monitoring } from "./monitoring";

export const metadata: Metadata = { title: "Monitoring" };

export default function MonitoringPage() {
  return <Monitoring />;
}

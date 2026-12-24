import { CopyValue } from "@resellermail/portal/features/mail/parts";
import { CircleAlert, CircleCheck } from "lucide-react";

/** Nobody can tell from here whether it was never started, or has just stopped. */
export function MonitoringOff() {
  return (
    <div role="status" className="alert alert-soft alert-info block space-y-3">
      <p className="font-medium">The monitoring is not running, or does not answer.</p>
      <p>
        Mail and the portals work without it. But nothing is measured, and no new alarm can come. In the development system, this command
        starts it, in the folder of the platform. Elsewhere, ask whoever runs the installation.
      </p>
      <CopyValue label="Start the monitoring" value="scripts/dev-up.sh --monitoring" />
    </div>
  );
}

/** `watched` is false if nobody would have noticed, and undefined while that is not known. */
export function NoAlarm({ watched }: { watched: boolean | undefined }) {
  return (
    <p className="flex items-center gap-3 rounded-box border border-base-300 bg-base-100 p-4 sm:px-5">
      {watched ? <CircleCheck className="size-5 shrink-0 text-success" aria-hidden /> : <CircleAlert className="size-5 shrink-0" aria-hidden />}
      {watched === false ? "No alarm is known. That says little while the monitoring does not run." : "No alarm is open."}
    </p>
  );
}

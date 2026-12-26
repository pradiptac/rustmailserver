import { CopyValue } from "@resellermail/portal/features/mail/parts";
import { Alert } from "@resellermail/portal/ui/alert";
import { CircleAlert, CircleCheck } from "lucide-react";

/** Nobody can tell from here whether it was never started, or has just stopped. */
export function MonitoringOff() {
  return (
    <Alert role="status" tone="info">
      <div className="max-w-prose space-y-3">
        <p className="font-medium">The monitoring is not running, or does not answer.</p>
        <p>
          Mail and the portals work without it. But nothing is measured, and no new alarm can come. On the server, this command
          shows which part does not work. If you cannot use it, ask whoever runs the installation.
        </p>
        <CopyValue label="See what does not work" value="scripts/deploy.sh status" />
      </div>
    </Alert>
  );
}

/** `watched` is false if nobody would have noticed, and undefined while that is not known. */
export function NoAlarm({ watched }: { watched: boolean | undefined }) {
  return (
    <p className="flex items-center gap-3 rounded-xl border bg-card px-5 py-4 text-sm">
      {watched ? <CircleCheck className="size-5 shrink-0 text-success-foreground" aria-hidden /> : <CircleAlert className="size-5 shrink-0" aria-hidden />}
      {watched === false ? "No alarm is known. That says little while the monitoring does not run." : "No alarm is open."}
    </p>
  );
}

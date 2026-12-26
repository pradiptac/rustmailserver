"use client";

import { useMe } from "@resellermail/portal/components/shell";
import { CopyValue } from "@resellermail/portal/features/mail/parts";
import { may } from "@resellermail/portal/lib/roles";
import { useApi } from "@resellermail/portal/lib/use-api";
import { Alert } from "@resellermail/portal/ui/alert";
import { nameOf } from "./states";

/**
 * On every page while the work after a restore is not finished. Only a super admin
 * can ask the backups; a support agent learns it from the alarm, a little later.
 */
export function RecoveryNotice() {
  const me = useMe();
  const direct = may(me, "backups:read");
  const servers = useApi("/api/v1/backups", direct ? {} : null, () => 60_000);
  const alarm = useApi(
    "/api/v1/service-alerts",
    !direct && may(me, "monitoring:read") ? { query: { state: "open", name: "RecoveryNotFinished", limit: 1 } } : null,
    () => 60_000,
  );
  const back = servers.data?.filter(({ recovery_needed }) => recovery_needed) ?? [];
  if (back.length === 0 && !alarm.data?.length) return null;
  return (
    <Alert role="alert" tone="error">
      <div className="max-w-prose space-y-3">
        <p className="font-medium">The platform stands still: a restore is not finished.</p>
        <p>
          {back.length > 0 ? `Gone back in time: ${back.map(({ server }) => nameOf(server)).join(", ")}. ` : "A database went back in time. "}
          Until the platform and the mail servers have been compared, nothing can be changed here, for anybody, and no work goes on in the
          background.
        </p>
        {direct ? (
          <>
            <p>If somebody is restoring, finish it with this command. If nobody is, find out why the database went back before you run it.</p>
            <CopyValue label="Finish the restore" value="scripts/after-restore.sh" />
          </>
        ) : (
          <p>Tell an administrator now.</p>
        )}
      </div>
    </Alert>
  );
}

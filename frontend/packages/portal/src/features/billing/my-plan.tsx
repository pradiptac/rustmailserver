"use client";

import { ManageBilling } from "../../components/billing-elsewhere";
import { useSummary } from "../../components/attention";
import { useMe } from "../../components/shell";
import { Badge, Card, Facts, Loaded, PageHeader } from "../../components/ui";
import { usePageTitle } from "../../lib/page-title";
import { may } from "../../lib/roles";
import { Alert } from "../../ui/alert";
import { Usage } from "./my-subscription";
import { OldRecords } from "./old-records";

/** In place of "Subscription" if another portal sells: what the company has, without prices and dates. */
export function MyPlan() {
  const me = useMe();
  const summary = useSummary();
  usePageTitle("Plan");
  const seller = me.selling_portal_url ? "the portal where you buy" : "your provider";
  return (
    <>
      <PageHeader title="Plan" hint={`What you have, and how much of it is used. To change or pay for it, go to ${seller}.`}>
        <ManageBilling me={me} />
      </PageHeader>
      <Loaded from={summary}>
        {({ plan, subscription }) => {
          // Somebody who ordered here before keeps that until the other portal gives a plan.
          const name = plan?.plan_name ?? subscription?.plan_name;
          const blocked = plan ? plan.blocked : subscription?.status === "blocked";
          return (
            <>
              {blocked && (
                <Alert tone="error">
                  <p className="font-medium">Your plan is not paid, so your mail is blocked.</p>
                  <p>Nobody can open or send mail, and nothing new can be created. New mail still arrives and is kept; nothing is deleted.</p>
                  <p>Everything works again as soon as it is paid{me.selling_portal_url ? " in the portal where you buy" : ". Ask your provider"}.</p>
                </Alert>
              )}
              {name ? (
                <Card title="Your plan">
                  <Facts
                    items={[
                      ["Plan", name],
                      ["Status", <Badge key="status" tone={blocked ? "error" : "success"}>{blocked ? "Blocked, not paid" : "Active"}</Badge>],
                    ]}
                  />
                </Card>
              ) : (
                <Alert tone="info">
                  <p className="font-medium">You have no plan yet.</p>
                  <p>Without one you cannot create mailboxes. {me.selling_portal_url ? "Choose one in the portal where you buy." : "Your provider gives you one."}</p>
                </Alert>
              )}
              {name && may(me, "mailboxes:read") && <Usage section />}
            </>
          );
        }}
      </Loaded>
      <OldRecords />
    </>
  );
}

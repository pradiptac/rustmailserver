import type { ComponentProps } from "react";
import { Card, Facts } from "../../components/ui";

/** The first facts about a customer, a reseller or a person. */
export function Overview(props: ComponentProps<typeof Facts>) {
  return (
    <Card>
      <div className="lg:[&_dl]:grid-cols-3">
        <Facts {...props} />
      </div>
    </Card>
  );
}

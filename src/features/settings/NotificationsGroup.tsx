// The settings group "Notifications" (PRD 7.5, 11.8; docs/design-m4.md,
// sections 9, 10 and 14.3). Issue 5.1 builds it: five toggles and "Send a
// test notification".

import type { JSX } from "react";
import type { NotificationSettings } from "../../bindings/NotificationSettings";
import { NotBuiltGroup } from "./NotBuilt";

export type NotificationsGroupProps = {
  settings: NotificationSettings;
  onSave(next: NotificationSettings): Promise<void>;
  onTest(): Promise<void>;
};

export function NotificationsGroup(_props: NotificationsGroupProps): JSX.Element {
  return <NotBuiltGroup title="Notifications" />;
}

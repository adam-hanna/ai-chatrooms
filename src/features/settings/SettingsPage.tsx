// The settings page (PRD 11.8; docs/design-m3.md, section 12;
// docs/design-m4.md, sections 9 and 14.3). It only mounts the groups, one
// file for each, so that parallel issues do not edit one file. The core
// keeps each value. A change of a default does not change an agent or a room
// that exists.
//
// The phone form (docs/design-phone.md, section 14.2, "Settings"; phone
// issue 3.3): a list of the groups. A tap opens one group as a page of the
// shell (`SubPage`). The page bar of the shell has the heading and Back, so
// the page has no heading and no Close of its own. The actions that only the
// computer has do not show (`platform.canRun`), and the group "Updates"
// does not show (the app has no update status on the phone).

import { Fragment, type JSX, type ReactNode, useEffect, useId, useRef } from "react";
import type { AgentDefaults } from "../../bindings/AgentDefaults";
import type { ModelOptions } from "../../bindings/ModelOptions";
import type { PermissionPreset } from "../../bindings/PermissionPreset";
import type { ProviderStatus } from "../../bindings/ProviderStatus";
import type { CoreError } from "../../core/errors";
import { platform } from "../../core/platform";
import { RemoteSettingsGroup } from "../remote/entry";
import { SubPage, useSubPageHost } from "../roomSettings/subPage";
import { AgentDefaultsGroup } from "./AgentDefaultsGroup";
import { DataGroup, type DataGroupProps } from "./DataGroup";
import { NotificationsGroup, type NotificationsGroupProps } from "./NotificationsGroup";
import { ProvidersGroup, type ProvidersGroupProps } from "./ProvidersGroup";
import { ReadFailedGroup } from "./ReadFailedGroup";
import { RoomDefaultsGroup, type RoomDefaultsGroupProps } from "./RoomDefaultsGroup";
import { UpdatesGroup, type UpdatesGroupProps } from "./UpdatesGroup";
import "./settings.css";
import "./settings.phone.css";

/** The key of the sub page of a group (the phone form). */
export function groupPageKey(name: string): string {
  return `settings:${name}`;
}

export type SettingsPageProps = {
  /** The group "Defaults for new agents" (M3). */
  defaults: AgentDefaults;
  /**
   * Rejects with a `CoreError`. `expectedPreset`: the preset that the group
   * loaded (phone issue 1.3).
   */
  onSave: (defaults: AgentDefaults, expectedPreset: PermissionPreset) => Promise<void>;
  onClose: () => void;
  /** The statuses for the role defaults of the group "Defaults for new agents". */
  providers?: ProviderStatus[];
  loadModels?: (provider: string) => Promise<ModelOptions>;
  // The M4 groups. A group with no props or `null` (its value is not read yet) does not show.
  providersGroup?: ProvidersGroupProps | null;
  roomDefaultsGroup?: RoomDefaultsGroupProps | null;
  notificationsGroup?: NotificationsGroupProps | null;
  dataGroup?: DataGroupProps | null;
  /** The group "Updates" (docs/design-updater.md, section 9.1). `null`: no status yet. */
  updatesGroup?: UpdatesGroupProps | null;
  /**
   * The error of the last read of each M4 group, or `null`. A group whose
   * read failed shows the error text in its place.
   */
  groupErrors?: GroupErrors;
  /** Reads each failed group again (the Try again button of a failed read). */
  onRetryRead?: () => Promise<void>;
};

/** The error of the last read of each M4 group, by the name of its prop. */
export type GroupErrors = {
  [Group in
    | "providersGroup"
    | "roomDefaultsGroup"
    | "notificationsGroup"
    | "dataGroup"]?: CoreError | null;
};

/** The heading of each M4 group in its failed read. */
const GROUP_TITLES: { [Group in keyof GroupErrors]-?: string } = {
  providersGroup: "Providers",
  roomDefaultsGroup: "Defaults for new rooms",
  notificationsGroup: "Notifications",
  dataGroup: "Data",
};

const NO_PROVIDERS: ProviderStatus[] = [];

function noModels(): Promise<ModelOptions> {
  return Promise.resolve({ models: [], fromFallback: false });
}

export function SettingsPage(props: SettingsPageProps): JSX.Element {
  const id = useId();
  const heading = useRef<HTMLHeadingElement>(null);
  const host = useSubPageHost();
  const phoneList = platform.form === "phone" && host !== null;

  useEffect(() => {
    // The phone: the shell moves the focus to the heading of its page bar.
    if (!phoneList) heading.current?.focus();
  }, [phoneList]);

  /** The failed read of a group, then the group when it has a value. */
  function group(name: keyof GroupErrors, shown: ReactNode): ReactNode {
    const error = props.groupErrors?.[name] ?? null;
    const hasValue = props[name] != null;
    return (
      <>
        {error !== null && (
          <ReadFailedGroup
            title={GROUP_TITLES[name]}
            error={error}
            stale={hasValue}
            onRetry={props.onRetryRead}
          />
        )}
        {hasValue && shown}
      </>
    );
  }

  // The groups in their order. A group with no value and no read error does
  // not show (the phone list leaves it out too).
  const remote = <RemoteSettingsGroup />;
  const groups: { key: string; title: string; node: ReactNode }[] = [
    ...shownGroup(
      "providersGroup",
      group(
        "providersGroup",
        props.providersGroup != null && <ProvidersGroup {...props.providersGroup} />,
      ),
    ),
    {
      key: "agentDefaults",
      title: "Defaults for new agents",
      node: (
        <AgentDefaultsGroup
          defaults={props.defaults}
          providers={props.providers ?? NO_PROVIDERS}
          loadModels={props.loadModels ?? noModels}
          onSave={props.onSave}
        />
      ),
    },
    ...shownGroup(
      "roomDefaultsGroup",
      group(
        "roomDefaultsGroup",
        props.roomDefaultsGroup != null && <RoomDefaultsGroup {...props.roomDefaultsGroup} />,
      ),
    ),
    ...shownGroup(
      "notificationsGroup",
      group(
        "notificationsGroup",
        props.notificationsGroup != null && <NotificationsGroup {...props.notificationsGroup} />,
      ),
    ),
    ...shownGroup(
      "dataGroup",
      group("dataGroup", props.dataGroup != null && <DataGroup {...props.dataGroup} />),
    ),
    ...(props.updatesGroup != null
      ? [{ key: "updates", title: "Updates", node: <UpdatesGroup {...props.updatesGroup} /> }]
      : []),
    // Phone issue 2.2: "Remote access" on the desktop, "This phone" in the
    // phone build (phone issue 4.1: the lock, the notices of the phone, the
    // computers and "Start again on this phone").
    { key: "remote", title: phoneList ? "This phone" : "Remote access", node: remote },
  ];

  /** One M4 group, when it has a value or a failed read. */
  function shownGroup(
    name: keyof GroupErrors,
    node: ReactNode,
  ): { key: string; title: string; node: ReactNode }[] {
    const shown = props[name] != null || (props.groupErrors?.[name] ?? null) !== null;
    return shown ? [{ key: name, title: GROUP_TITLES[name], node }] : [];
  }

  return (
    <section
      className="settings-page"
      aria-labelledby={phoneList ? undefined : `${id}-title`}
      onKeyDown={(event) => {
        // As in M3, Escape in a form of a group closes the page, as Close
        // does: also during a save. The save goes on in the core. Escape on
        // the heading or on the Close button does nothing.
        // The phone: a group is a page of the shell, and its Back closes it.
        if (
          !phoneList &&
          event.key === "Escape" &&
          event.target instanceof Element &&
          event.target.closest("form") !== null
        ) {
          event.preventDefault();
          props.onClose();
        }
      }}
    >
      {!phoneList && (
        <div className="settings-header">
          <h1 id={`${id}-title`} ref={heading} tabIndex={-1}>
            Settings
          </h1>
          <button type="button" onClick={props.onClose}>
            Close
          </button>
        </div>
      )}
      {phoneList && host !== null ? (
        <ul className="settings-phone-list" aria-label="Settings groups">
          {groups.map((entry) => (
            <li key={entry.key}>
              <button
                type="button"
                className="settings-phone-row"
                onClick={() => host.open(groupPageKey(entry.key), entry.title)}
              >
                {entry.title}
              </button>
              <SubPage pageKey={groupPageKey(entry.key)}>
                <div className="settings-page settings-groups settings-phone-group">
                  {entry.node}
                </div>
              </SubPage>
            </li>
          ))}
        </ul>
      ) : (
        <div className="settings-groups">
          {groups.map((entry) => (
            <Fragment key={entry.key}>{entry.node}</Fragment>
          ))}
        </div>
      )}
    </section>
  );
}

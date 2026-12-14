// The settings page (PRD 11.8; docs/design-m3.md, section 12;
// docs/design-m4.md, sections 9 and 14.3). It only mounts the groups, one
// file for each, so that parallel issues do not edit one file. The core
// keeps each value. A change of a default does not change an agent or a room
// that exists.

import { type JSX, type ReactNode, useEffect, useId, useRef } from "react";
import type { AgentDefaults } from "../../bindings/AgentDefaults";
import type { ModelOptions } from "../../bindings/ModelOptions";
import type { ProviderStatus } from "../../bindings/ProviderStatus";
import type { CoreError } from "../../core/errors";
import { AgentDefaultsGroup } from "./AgentDefaultsGroup";
import { DataGroup, type DataGroupProps } from "./DataGroup";
import { NotBuiltGroup } from "./NotBuilt";
import { NotificationsGroup, type NotificationsGroupProps } from "./NotificationsGroup";
import { ProvidersGroup, type ProvidersGroupProps } from "./ProvidersGroup";
import { ReadFailedGroup } from "./ReadFailedGroup";
import { RoomDefaultsGroup, type RoomDefaultsGroupProps } from "./RoomDefaultsGroup";
import "./settings.css";

export type SettingsPageProps = {
  /** The group "Defaults for new agents" (M3). */
  defaults: AgentDefaults;
  /** Rejects with a `CoreError`. */
  onSave: (defaults: AgentDefaults) => Promise<void>;
  onClose: () => void;
  /** The statuses for the role defaults of the group "Defaults for new agents". */
  providers?: ProviderStatus[];
  loadModels?: (provider: string) => Promise<ModelOptions>;
  // The M4 groups. A group with no props or `null` (its value is not read yet) does not show.
  providersGroup?: ProvidersGroupProps | null;
  roomDefaultsGroup?: RoomDefaultsGroupProps | null;
  notificationsGroup?: NotificationsGroupProps | null;
  dataGroup?: DataGroupProps | null;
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

  useEffect(() => {
    heading.current?.focus();
  }, []);

  /** The failed read of a group, then the group when it has a value. */
  function group(name: keyof GroupErrors, shown: ReactNode): ReactNode {
    const error = props.groupErrors?.[name] ?? null;
    const hasValue = props[name] != null;
    if (error?.kind === "internal" && !hasValue) {
      // A command that a later M4 issue builds answers `NotImplemented`
      // (the kind `internal`): the group is not built yet, so no error and
      // no Try again.
      return <NotBuiltGroup title={GROUP_TITLES[name]} />;
    }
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

  return (
    <section
      className="settings-page"
      aria-labelledby={`${id}-title`}
      onKeyDown={(event) => {
        // As in M3, Escape in a form of a group closes the page, as Close
        // does: also during a save. The save goes on in the core. Escape on
        // the heading or on the Close button does nothing.
        if (
          event.key === "Escape" &&
          event.target instanceof Element &&
          event.target.closest("form") !== null
        ) {
          event.preventDefault();
          props.onClose();
        }
      }}
    >
      <div className="settings-header">
        <h1 id={`${id}-title`} ref={heading} tabIndex={-1}>
          Settings
        </h1>
        <button type="button" onClick={props.onClose}>
          Close
        </button>
      </div>
      <div className="settings-groups">
        {group(
          "providersGroup",
          props.providersGroup != null && <ProvidersGroup {...props.providersGroup} />,
        )}
        <AgentDefaultsGroup
          defaults={props.defaults}
          providers={props.providers ?? NO_PROVIDERS}
          loadModels={props.loadModels ?? noModels}
          onSave={props.onSave}
        />
        {group(
          "roomDefaultsGroup",
          props.roomDefaultsGroup != null && <RoomDefaultsGroup {...props.roomDefaultsGroup} />,
        )}
        {group(
          "notificationsGroup",
          props.notificationsGroup != null && <NotificationsGroup {...props.notificationsGroup} />,
        )}
        {group("dataGroup", props.dataGroup != null && <DataGroup {...props.dataGroup} />)}
      </div>
    </section>
  );
}

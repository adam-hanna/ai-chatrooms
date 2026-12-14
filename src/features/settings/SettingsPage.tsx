// The settings page (PRD 11.8; docs/design-m3.md, section 12;
// docs/design-m4.md, sections 9 and 14.3). It only mounts the groups, one
// file for each, so that parallel issues do not edit one file. The core
// keeps each value. A change of a default does not change an agent or a room
// that exists.

import { type JSX, useEffect, useId, useRef } from "react";
import type { AgentDefaults } from "../../bindings/AgentDefaults";
import type { ModelOptions } from "../../bindings/ModelOptions";
import type { ProviderStatus } from "../../bindings/ProviderStatus";
import { AgentDefaultsGroup } from "./AgentDefaultsGroup";
import { DataGroup, type DataGroupProps } from "./DataGroup";
import { NotificationsGroup, type NotificationsGroupProps } from "./NotificationsGroup";
import { ProvidersGroup, type ProvidersGroupProps } from "./ProvidersGroup";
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

  return (
    <section
      className="settings-page"
      aria-labelledby={`${id}-title`}
      onKeyDown={(event) => {
        // As Close: also during a save. The save goes on in the core.
        if (event.key === "Escape") {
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
        {props.providersGroup != null && <ProvidersGroup {...props.providersGroup} />}
        <AgentDefaultsGroup
          defaults={props.defaults}
          providers={props.providers ?? NO_PROVIDERS}
          loadModels={props.loadModels ?? noModels}
          onSave={props.onSave}
        />
        {props.roomDefaultsGroup != null && <RoomDefaultsGroup {...props.roomDefaultsGroup} />}
        {props.notificationsGroup != null && <NotificationsGroup {...props.notificationsGroup} />}
        {props.dataGroup != null && <DataGroup {...props.dataGroup} />}
      </div>
    </section>
  );
}

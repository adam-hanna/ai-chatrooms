import { type JSX, memo, useId } from "react";
import type { ProviderStatus } from "../../bindings/ProviderStatus";
import { providerReasons, providerShortStatus } from "../setup/providerText";
import { credentialLabel, installFacts, shortenHome } from "./memberText";

/**
 * The providers below the cards (PRD 11.4, PRD 5 (e)): for each provider the
 * path, the version and the credential state. A provider that is not usable
 * shows the reasons. `memo`: an activity event does not render it again.
 */
export const ProviderList = memo(function ProviderList(props: {
  providers: ProviderStatus[];
}): JSX.Element {
  const headingId = useId();
  return (
    <section className="members-providers" aria-labelledby={headingId}>
      <h2 id={headingId}>Providers</h2>
      {props.providers.length === 0 ? (
        <p className="muted">No provider status is available.</p>
      ) : (
        // biome-ignore lint/a11y/noRedundantRoles: VoiceOver does not read a ul with list-style none as a list.
        <ul className="members-provider-list" role="list">
          {props.providers.map((status) => (
            <ProviderItem key={status.id} status={status} />
          ))}
        </ul>
      )}
    </section>
  );
});

function ProviderItem(props: { status: ProviderStatus }): JSX.Element {
  const { status } = props;
  const facts = installFacts(status.install);
  // The reasons can name the configured path. Give them the short path.
  const reasons = providerReasons(
    status.install.state === "configured_path_missing"
      ? { ...status, install: { ...status.install, path: shortenHome(status.install.path) } }
      : status,
  );
  return (
    <li
      className={status.usable ? "members-provider" : "members-provider members-provider-unusable"}
    >
      <p className="members-provider-title">
        <span className="members-provider-name members-untrusted" dir="auto">
          {status.displayName}
        </span>{" "}
        <span className="muted">({providerShortStatus(status)})</span>
      </p>
      <dl className="member-facts">
        <div>
          <dt>Path</dt>
          <dd className="members-untrusted" dir="auto">
            {facts.path}
          </dd>
        </div>
        {facts.version !== null && (
          <div>
            <dt>Version</dt>
            <dd className="members-untrusted" dir="auto">
              {facts.version}
            </dd>
          </div>
        )}
        <div>
          <dt>Login</dt>
          <dd>{credentialLabel(status.credential)}</dd>
        </div>
      </dl>
      {reasons !== null && (
        // biome-ignore lint/a11y/noRedundantRoles: VoiceOver does not read a ul with list-style none as a list.
        <ul className="members-provider-reasons" role="list">
          {reasons.map((reason) => (
            <li key={reason} className="members-untrusted" dir="auto">
              {reason}
            </li>
          ))}
        </ul>
      )}
      {status.probeFailed && (
        <p className="hint">
          The login shell could not be read. The app uses its own environment for this CLI.
        </p>
      )}
    </li>
  );
}

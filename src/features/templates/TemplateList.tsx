// The list of room templates (PRD 11.4; docs/design-m2.md, sections 10 and
// 11.5): start a room from a template, or delete a template. The New room
// wizard shows it.

import { type JSX, useEffect, useId, useRef, useState } from "react";
import type { TemplateSummary } from "../../bindings/TemplateSummary";
import { errorText } from "../../core/coreText";
import { type CoreError, toCoreError } from "../../core/errors";
import "./templates.css";

export type TemplateListProps = {
  templates: readonly TemplateSummary[];
  /** Fills the wizard from the template. Rejects with a `CoreError`. */
  onUse: (id: string) => Promise<void>;
  /** Deletes the template. Rejects with a `CoreError`. */
  onDelete: (id: string) => Promise<void>;
};

export function TemplateList(props: TemplateListProps): JSX.Element {
  if (props.templates.length === 0) {
    return <p className="muted">No templates yet. Save a room as a template to use it again.</p>;
  }
  return (
    <ul className="templates-list">
      {props.templates.map((template) => (
        <TemplateRow
          key={template.id}
          template={template}
          onUse={props.onUse}
          onDelete={props.onDelete}
        />
      ))}
    </ul>
  );
}

function TemplateRow(props: {
  template: TemplateSummary;
  onUse: (id: string) => Promise<void>;
  onDelete: (id: string) => Promise<void>;
}): JSX.Element {
  const { template } = props;
  const id = useId();
  const [busy, setBusy] = useState<"use" | "delete" | null>(null);
  const [confirming, setConfirming] = useState(false);
  const [error, setError] = useState<{ action: "use" | "delete"; error: CoreError } | null>(null);
  const confirmButton = useRef<HTMLButtonElement>(null);
  const deleteButton = useRef<HTMLButtonElement>(null);
  const opened = useRef(false);

  useEffect(() => {
    if (confirming) {
      opened.current = true;
      confirmButton.current?.focus();
    } else if (opened.current) {
      // The Cancel of the question: back to Delete.
      opened.current = false;
      deleteButton.current?.focus();
    }
  }, [confirming]);

  async function run(action: "use" | "delete"): Promise<void> {
    setBusy(action);
    setError(null);
    try {
      await (action === "use" ? props.onUse(template.id) : props.onDelete(template.id));
      setConfirming(false);
    } catch (reason: unknown) {
      setError({ action, error: toCoreError(reason) });
    } finally {
      setBusy(null);
    }
  }

  const agents = template.agentCount === 1 ? "1 agent" : `${template.agentCount} agents`;
  return (
    <li className="templates-row" aria-labelledby={`${id}-name`}>
      <div className="templates-row-main">
        <span className="templates-name templates-untrusted" id={`${id}-name`}>
          {template.name}
        </span>{" "}
        <span className="muted">({agents})</span>
        {template.brief.length > 0 && (
          <p className="templates-brief muted templates-untrusted">{template.brief}</p>
        )}
      </div>
      <div className="templates-actions">
        <button
          type="button"
          disabled={busy !== null}
          aria-describedby={`${id}-name`}
          onClick={() => void run("use")}
        >
          {busy === "use" ? "Reading…" : "Use"}
        </button>
        <button
          type="button"
          ref={deleteButton}
          disabled={busy !== null || confirming}
          aria-describedby={`${id}-name`}
          onClick={() => setConfirming(true)}
        >
          Delete
        </button>
      </div>
      {confirming && (
        <fieldset className="templates-confirm" aria-label={`Delete the template ${template.name}`}>
          <p>
            Delete the template <span className="templates-untrusted">{template.name}</span>? You
            cannot undo this.
          </p>
          <button
            type="button"
            ref={confirmButton}
            disabled={busy !== null}
            onClick={() => void run("delete")}
          >
            {busy === "delete" ? "Deleting…" : "Delete the template"}
          </button>{" "}
          <button type="button" disabled={busy !== null} onClick={() => setConfirming(false)}>
            Cancel
          </button>
        </fieldset>
      )}
      {error !== null && (
        <p className="field-error templates-error" role="alert">
          {error.action === "use"
            ? "The template could not be read: "
            : "The template was not deleted: "}
          {errorText(error.error)}
        </p>
      )}
    </li>
  );
}

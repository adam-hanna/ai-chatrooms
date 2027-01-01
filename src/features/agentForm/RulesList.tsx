// The "Always allow" rules of one agent in the Edit dialog (PRD F6, 11.7;
// docs/design-m3.md, sections 7.2 and 13.5; docs/design-always-allow.md,
// section 11). The core keeps each rule. The list reads them again after
// each Remove. Each rule shows its kind and its words (#499).

import { type JSX, useCallback, useEffect, useId, useRef, useState } from "react";
import type { ApprovalRuleView } from "../../bindings/ApprovalRuleView";
import { errorText } from "../../core/coreText";
import { type CoreError, toCoreError } from "../../core/errors";
import { useDataRevision } from "../../state/dataSignals";
import { Confirm } from "../members/MemberActions";
import { LateLine } from "../roomSettings/LateLine";
import { pageWriteReason, usePageWrite } from "../roomSettings/pageWrite";
import { useDialogWrite } from "./dialogWrite";

/** The phone: why Back waits while a rule is removed. */
export const RULE_REMOVE_REASON = pageWriteReason("Removing the rule.");

/** The "Always allow" rules of the Edit dialog (section 13.5). */
export type RulesApi = {
  listRules: (memberId: string) => Promise<ApprovalRuleView[]>;
  revokeRule: (ruleId: string) => Promise<void>;
};

type Rules =
  | { state: "loading" }
  | { state: "loaded"; rules: ApprovalRuleView[] }
  | { state: "failed"; error: CoreError };

/** #499: the kind and the words of a rule, as one line of text. */
export function ruleSummary(rule: ApprovalRuleView): string {
  if (rule.kind === "exact") {
    return "Exact input only";
  }
  const starts = rule.starts.map((start) => start.join(" ")).join(", ");
  return rule.starts.length === 1
    ? `Each command that starts with: ${starts}`
    : `Each command that starts with one of: ${starts}`;
}

export function RulesList(props: { memberId: string; rules: RulesApi }): JSX.Element {
  const { memberId } = props;
  const id = useId();
  const [rules, setRules] = useState<Rules>({ state: "loading" });
  const [removing, setRemoving] = useState<string | null>(null);
  // The dialog and its page wait for the Remove, at most 30 s on the phone.
  const write = usePageWrite(removing !== null, RULE_REMOVE_REASON, {
    key: `rule-remove:${memberId}`,
    what: "An Always allow rule was not removed",
  });
  useDialogWrite(write.holding);
  // The rule whose Remove asks for a confirmation.
  const [asking, setAsking] = useState<string | null>(null);
  // After Cancel, the focus goes back to the Remove button of the rule.
  const [back, setBack] = useState<string | null>(null);
  const buttons = useRef(new Map<string, HTMLButtonElement>());
  const [removeError, setRemoveError] = useState<CoreError | null>(null);
  const api = useRef(props.rules);
  api.current = props.rules;
  const request = useRef(0);

  const load = useCallback((): Promise<void> => {
    request.current += 1;
    const mine = request.current;
    return api.current.listRules(memberId).then(
      (list) => {
        if (request.current === mine) setRules({ state: "loaded", rules: list });
      },
      (reason: unknown) => {
        if (request.current === mine) setRules({ state: "failed", error: toCoreError(reason) });
      },
    );
  }, [memberId]);

  useEffect(() => {
    setRules({ state: "loading" });
    void load();
  }, [load]);

  // Phone issue 1.3 (docs/design-phone.md, section 11.1): `data://changed`
  // with `approval_rules`, or a resync, reads the list again while it shows.
  const changes = useDataRevision("approval_rules");
  const firstChanges = useRef(changes);
  // biome-ignore lint/correctness/useExhaustiveDependencies: only a new count reads again.
  useEffect(() => {
    if (changes === firstChanges.current) return;
    firstChanges.current = changes;
    void load();
  }, [changes]);

  useEffect(() => {
    if (back !== null && asking === null) {
      buttons.current.get(back)?.focus();
      setBack(null);
    }
  }, [back, asking]);

  function cancel(ruleId: string): void {
    setAsking(null);
    setBack(ruleId);
  }

  async function remove(ruleId: string): Promise<void> {
    setAsking(null);
    setRemoving(ruleId);
    setRemoveError(null);
    try {
      await api.current.revokeRule(ruleId);
      write.succeeded();
    } catch (reason: unknown) {
      setRemoveError(toCoreError(reason));
      write.failed(reason);
    }
    // Read the list again also after a failure: the rule can be gone.
    await load();
    setRemoving(null);
  }

  return (
    <section className="agent-form-rules" aria-labelledby={`${id}-title`}>
      <h3 id={`${id}-title`}>Always allow rules</h3>
      <p className="hint">
        An exact rule allows the same tool with the same input with no request. A rule for the start
        of a command allows each command that starts with its words, in any folder. Remove a rule to
        make the agent ask again.
      </p>
      {rules.state === "loading" && <p className="hint">Reading the rules…</p>}
      {rules.state === "failed" && (
        <div>
          <p className="field-error" role="alert">
            The rules could not be read: {errorText(rules.error)}
          </p>
          <button
            type="button"
            onClick={() => {
              setRules({ state: "loading" });
              void load();
            }}
          >
            Read again
          </button>
        </div>
      )}
      {rules.state === "loaded" && rules.rules.length === 0 && (
        <p className="hint">This agent has no Always allow rule.</p>
      )}
      {rules.state === "loaded" && rules.rules.length > 0 && (
        <ul className="agent-form-rule-list">
          {rules.rules.map((rule) => (
            <li key={rule.id} className="agent-form-rule">
              <div className="agent-form-rule-text">
                <code className="agent-form-untrusted">{rule.tool}</code>
                <span className="agent-form-rule-kind agent-form-untrusted">
                  {ruleSummary(rule)}
                </span>
                {rule.kind === "prefix" && rule.unsandboxed && (
                  <span className="field-error">These commands run with no sandbox.</span>
                )}
                <pre className="agent-form-rule-input agent-form-untrusted">{rule.input}</pre>
                <span className="muted">Added {new Date(rule.createdAt).toLocaleString()}</span>
              </div>
              <button
                type="button"
                ref={(element) => {
                  if (element === null) buttons.current.delete(rule.id);
                  else buttons.current.set(rule.id, element);
                }}
                disabled={removing !== null || asking === rule.id}
                aria-label={`Remove the rule for ${rule.tool}: ${ruleSummary(rule)}`}
                onClick={() => setAsking(rule.id)}
              >
                {removing === rule.id ? "Removing…" : "Remove"}
              </button>
              {asking === rule.id && (
                // Escape closes only the question, not the Edit dialog.
                // biome-ignore lint/a11y/noStaticElementInteractions: the keys come from the buttons inside.
                <div
                  className="agent-form-rule-confirm"
                  onKeyDown={(event) => {
                    if (event.key === "Escape") {
                      event.preventDefault();
                      event.stopPropagation();
                      if (!write.holding) cancel(rule.id);
                    }
                  }}
                >
                  <Confirm
                    label="Remove the rule"
                    question="Remove this rule? The agent then asks again before this action."
                    confirmLabel="Remove rule"
                    busy={write.holding}
                    late={write.late}
                    focusCancel
                    onConfirm={() => void remove(rule.id)}
                    onCancel={() => cancel(rule.id)}
                  />
                </div>
              )}
            </li>
          ))}
        </ul>
      )}
      {removeError !== null && (
        <p className="field-error" role="alert">
          The rule was not removed: {errorText(removeError)}
        </p>
      )}
      <LateLine late={write.late} />
    </section>
  );
}

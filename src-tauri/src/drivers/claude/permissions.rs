//! The permission requests of Claude Code (M3; `docs/design-m3.md`, section
//! 5.2; `docs/drivers.md`, "Permissions (#7)" and "M3 live checks (#271)").
//! Pure functions: the match key of a request and the answer of each
//! [`Decision`].
//!
//! The rules:
//!
//! - An answer never holds `updatedPermissions`: with it, the CLI writes a
//!   rule to a settings file (PRD 12, #7).
//! - `interrupt: true` is only in the answer of [`Decision::DenyAndStop`]
//!   (section 10.2). A plain deny has no `interrupt` member.
//! - Allow sends the exact input of the request as `updatedInput`.

use serde_json::{Map, Value, json};

use crate::drivers::{Decision, ShellRequest};

/// The tool of a shell command. Its `timeout` only limits the time of the
/// command, so it is not in the match key.
const BASH_TOOL: &str = "Bash";

/// The text of a deny with no reason.
pub const DENY_MESSAGE: &str = "The human denied this action.";

/// The text of the deny of Stop turn. The CLI does not show it to the agent
/// (#7), but the answer needs a message.
pub const STOP_MESSAGE: &str = "The human stopped this turn.";

/// The text of the deny of a request that the driver could not read whole
/// (#263; `docs/design-m3.md`, section 5.2, decision 7). The driver also
/// sends it as a recoverable `Error`.
pub const TOO_LARGE_MESSAGE: &str =
    "The app could not read this request because it is too large. Do the action in smaller steps.";

/// The text of the deny of a request with no readable tool name or input.
pub const UNREADABLE_MESSAGE: &str =
    "The app could not read this request. Do the action in another way.";

/// The text of the deny of a request that comes while no turn runs.
pub const NO_TURN_MESSAGE: &str = "The app got this request while no turn ran.";

/// The match key of an "Always allow" rule (`docs/design-m3.md`, sections
/// 5.1 and 7.2): the canonical JSON text of `{"input": …, "tool": …}`. The
/// input leaves out `description` (a text of the model) and, for `Bash`, also
/// `timeout`. Each other member stays.
pub fn match_key(tool: &str, input: &Value) -> String {
    let mut kept = Map::new();
    if let Value::Object(members) = input {
        for (name, value) in members {
            let explains = name == "description" || (tool == BASH_TOOL && name == "timeout");
            if !explains {
                kept.insert(name.clone(), value.clone());
            }
        }
    }
    let mut key = Map::new();
    key.insert("input".to_owned(), Value::Object(kept));
    key.insert("tool".to_owned(), Value::String(tool.to_owned()));
    canonical(&Value::Object(key))
}

/// The check of the type of one member of an input.
type TypeCheck = fn(&Value) -> bool;

/// #499: the members of a `Bash` input that a prefix rule can leave out,
/// with the type of each one. `command` is the line; `description` explains
/// it; `timeout` limits its time; `run_in_background` runs the same line in
/// the background. A member with another name (for example a member that
/// turns off a sandbox) or another type gives no line: only the exact rule.
const BASH_MEMBERS: &[(&str, TypeCheck)] = &[
    ("command", Value::is_string),
    ("description", Value::is_string),
    ("timeout", Value::is_number),
    ("run_in_background", Value::is_boolean),
];

/// #499 (`docs/design-always-allow.md`, section 7.1): the shell facts of a
/// request. For `Bash`, the line of `command` when each member of the input
/// is one of [`BASH_MEMBERS`] with its type. Claude Code runs the line with
/// its shell, so the line is the true command. Each other tool: `None`.
pub fn shell_request(tool: &str, input: &Value) -> Option<ShellRequest> {
    if tool != BASH_TOOL {
        return None;
    }
    let members = input.as_object();
    let known = members.is_some_and(|members| {
        members.iter().all(|(name, value)| {
            BASH_MEMBERS
                .iter()
                .any(|(known, check)| name == known && check(value))
        })
    });
    let line = members
        .and_then(|members| members.get("command"))
        .and_then(Value::as_str)
        .filter(|_| known)
        .map(str::to_owned);
    Some(ShellRequest {
        line,
        unsandboxed: false,
    })
}

/// The JSON text of `value` with the keys of each object in sorted order and
/// no white space. It does not depend on the key order of `serde_json`.
pub fn canonical(value: &Value) -> String {
    let mut out = String::new();
    write_canonical(value, &mut out);
    out
}

fn write_canonical(value: &Value, out: &mut String) {
    match value {
        Value::Object(members) => {
            let mut names: Vec<&String> = members.keys().collect();
            names.sort();
            out.push('{');
            for (index, name) in names.into_iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                out.push_str(&Value::String(name.clone()).to_string());
                out.push(':');
                if let Some(item) = members.get(name) {
                    write_canonical(item, out);
                }
            }
            out.push('}');
        }
        Value::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write_canonical(item, out);
            }
            out.push(']');
        }
        scalar => out.push_str(&scalar.to_string()),
    }
}

/// The payload of the answer to a `can_use_tool` request.
pub fn answer_payload(decision: &Decision, input: &Value) -> Value {
    match decision {
        Decision::Allow => json!({"behavior": "allow", "updatedInput": input}),
        Decision::Deny { reason } => {
            let message = reason
                .as_deref()
                .map(str::trim)
                .filter(|text| !text.is_empty())
                .unwrap_or(DENY_MESSAGE);
            json!({"behavior": "deny", "message": message})
        }
        Decision::DenyAndStop => {
            json!({"behavior": "deny", "message": STOP_MESSAGE, "interrupt": true})
        }
    }
}

/// The payload of a deny that the driver sends by itself, with `message`.
pub fn deny_payload(message: &str) -> Value {
    json!({"behavior": "deny", "message": message})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_key_leaves_out_the_description_and_the_bash_timeout() {
        let input = json!({"command": "git commit -m x", "description": "Commit", "timeout": 5,
            "run_in_background": false});
        assert_eq!(
            match_key("Bash", &input),
            r#"{"input":{"command":"git commit -m x","run_in_background":false},"tool":"Bash"}"#
        );
        // Another tool keeps its `timeout`.
        let input = json!({"url": "u", "timeout": 5, "description": "d"});
        assert_eq!(
            match_key("WebFetch", &input),
            r#"{"input":{"timeout":5,"url":"u"},"tool":"WebFetch"}"#
        );
        // The order of the keys and the descriptions do not change the key.
        let a = json!({"file_path": "/a", "content": {"z": 1, "a": [2, {"y": 1, "b": 2}]}});
        let b = json!({"content": {"a": [2, {"b": 2, "y": 1}], "z": 1}, "file_path": "/a",
            "description": "other"});
        assert_eq!(match_key("Write", &a), match_key("Write", &b));
        assert_ne!(match_key("Write", &a), match_key("Edit", &a));
    }

    #[test]
    fn a_bash_request_gives_its_line_only_with_known_members() {
        let line = |tool: &str, input: Value| shell_request(tool, &input).map(|shell| shell.line);
        assert_eq!(
            line(
                "Bash",
                json!({"command": "git commit -m x", "description": "Commit", "timeout": 5,
                    "run_in_background": false})
            ),
            Some(Some("git commit -m x".to_owned()))
        );
        assert_eq!(
            line("Bash", json!({"command": "ls"})),
            Some(Some("ls".to_owned()))
        );
        for input in [
            json!({"command": "ls", "dangerouslyDisableSandbox": true}),
            json!({"command": "ls", "timeout": "5"}),
            json!({"command": "ls", "run_in_background": "yes"}),
            json!({"command": 5}),
            json!({"description": "no command"}),
            json!("ls"),
        ] {
            assert_eq!(line("Bash", input.clone()), Some(None), "{input}");
        }
        assert_eq!(line("Write", json!({"command": "ls"})), None);
        assert_eq!(line("bash", json!({"command": "ls"})), None);
        assert!(
            !shell_request("Bash", &json!({"command": "ls"}))
                .unwrap()
                .unsandboxed
        );
    }

    #[test]
    fn canonical_text_escapes_strings_and_sorts_keys() {
        let value = json!({"b": "x\"\ny", "a": [true, null, 1.5, -2]});
        assert_eq!(
            canonical(&value),
            r#"{"a":[true,null,1.5,-2],"b":"x\"\ny"}"#
        );
    }

    #[test]
    fn each_answer_has_the_members_of_its_decision_only() {
        let input = json!({"command": "ls", "description": "List"});
        assert_eq!(
            answer_payload(&Decision::Allow, &input),
            json!({"behavior": "allow", "updatedInput": input})
        );
        assert_eq!(
            answer_payload(
                &Decision::Deny {
                    reason: Some("wait for the review".into())
                },
                &input
            ),
            json!({"behavior": "deny", "message": "wait for the review"})
        );
        for reason in [None, Some("  ".to_owned())] {
            assert_eq!(
                answer_payload(&Decision::Deny { reason }, &input),
                json!({"behavior": "deny", "message": DENY_MESSAGE})
            );
        }
        assert_eq!(
            answer_payload(&Decision::DenyAndStop, &input),
            json!({"behavior": "deny", "message": STOP_MESSAGE, "interrupt": true})
        );
        for decision in [
            Decision::Allow,
            Decision::Deny { reason: None },
            Decision::DenyAndStop,
        ] {
            let text = answer_payload(&decision, &input).to_string();
            assert!(!text.contains("updatedPermissions"), "{text}");
            assert_eq!(
                text.contains("interrupt"),
                decision == Decision::DenyAndStop,
                "{text}"
            );
        }
        let text = deny_payload(TOO_LARGE_MESSAGE).to_string();
        assert!(!text.contains("interrupt") && !text.contains("updatedPermissions"));
    }
}

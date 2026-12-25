//! Remove identity data from CLI output before the spike prints it.
//!
//! The output of a real CLI contains the account email, the organization, IDs
//! and paths. This repository is public. Thus the spike prints only scrubbed
//! output. The raw lines go to the log file, which git ignores.

use serde_json::{Map, Value};

/// Keys whose string values are not identity data, although their names match
/// a rule in [`is_identity_key`].
const SAFE_KEYS: &[&str] = &[
    "apiKeySource",
    "apiKeyHelper",
    "tokenSource",
    "limitId",
    "limitName",
    "requiresOpenaiAuth",
    "rateLimitType",
    "authMode",
    "authMethod",
    "accountRoutingOverride",
];

const IDENTITY_PARTS: &[&str] = &[
    "email",
    "account",
    "org",
    "uuid",
    "token",
    "secret",
    "session",
    "thread",
    "cwd",
    "path",
    "user",
    "directory",
    "workspace",
    "name",
];

/// True if a string value under this key can identify the user or the machine.
pub fn is_identity_key(key: &str) -> bool {
    if SAFE_KEYS.contains(&key) {
        return false;
    }
    let lower = key.to_lowercase();
    lower == "id" || lower.ends_with("id") || IDENTITY_PARTS.iter().any(|p| lower.contains(p))
}

/// Scrub free text: the home directory, the user name, email addresses and
/// long opaque words. Then cut the text to `max` characters.
pub fn text(input: &str, max: usize) -> String {
    let mut s = input.to_string();
    if let Some(home) = std::env::var_os("HOME").and_then(|h| h.into_string().ok())
        && home.len() > 1
    {
        s = s.replace(&home, "<home>");
    }
    if let Ok(user) = std::env::var("USER")
        && user.len() > 2
    {
        s = s.replace(&user, "<user>");
    }
    let words: Vec<String> = s
        .split(' ')
        .map(|word| {
            let core = word.trim_matches(|c: char| !c.is_alphanumeric());
            if word.contains('@') && word.contains('.') {
                "<email>".to_string()
            } else if core.len() >= 40
                && core
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || "-_.=+/".contains(c))
                && !core.contains('/')
            {
                "<long>".to_string()
            } else {
                word.to_string()
            }
        })
        .collect();
    let s = words.join(" ");
    if s.chars().count() > max {
        let cut: String = s.chars().take(max).collect();
        format!("{cut}<cut>")
    } else {
        s
    }
}

/// Scrub one JSON value. `max_items` limits each array. `max_text` limits each
/// string.
pub fn value(v: &Value, key: Option<&str>, max_items: usize, max_text: usize) -> Value {
    match v {
        Value::Object(map) => {
            let mut out = Map::new();
            for (k, inner) in map {
                out.insert(k.clone(), value(inner, Some(k), max_items, max_text));
            }
            Value::Object(out)
        }
        Value::Array(items) => {
            let mut out: Vec<Value> = items
                .iter()
                .take(max_items)
                .map(|inner| value(inner, key, max_items, max_text))
                .collect();
            if items.len() > max_items {
                out.push(Value::String(format!("<{} more>", items.len() - max_items)));
            }
            Value::Array(out)
        }
        Value::String(s) => match key {
            Some(k) if is_identity_key(k) && !s.is_empty() => Value::String(format!("<{k}>")),
            _ => Value::String(text(s, max_text)),
        },
        other => other.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn identity_keys_are_replaced_and_route_keys_are_kept() {
        let input = json!({
            "email": "person@example.com",
            "orgId": "abc",
            "session_id": "s1",
            "apiKeySource": "none",
            "planType": "example-plan",
            "account": { "type": "chatgpt", "email": "person@example.com" },
        });
        let out = value(&input, None, 8, 200);
        assert_eq!(out["email"], "<email>");
        assert_eq!(out["orgId"], "<orgId>");
        assert_eq!(out["session_id"], "<session_id>");
        assert_eq!(out["apiKeySource"], "none");
        assert_eq!(out["planType"], "example-plan");
        assert_eq!(out["account"]["type"], "chatgpt");
        assert_eq!(out["account"]["email"], "<email>");
    }

    #[test]
    fn text_loses_emails_and_long_words() {
        let out = text(
            "sent to person@example.com with abcdefghijklmnopqrstuvwxyz0123456789ABCDEFGH ok",
            200,
        );
        assert_eq!(out, "sent to <email> with <long> ok");
    }

    #[test]
    fn long_arrays_and_long_text_are_cut() {
        let out = value(&json!({ "tools": [1, 2, 3, 4] }), None, 2, 200);
        assert_eq!(out["tools"], json!([1, 2, "<2 more>"]));
        assert_eq!(text("abcdef", 3), "abc<cut>");
    }
}

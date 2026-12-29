//! Read the stream-json events of the claude CLI that matter for context
//! usage and compaction (issue #6). This file has no process code, so the
//! tests replay recorded fixtures with no CLI.

use serde_json::{Value, json};

/// The tokens that one API request put in the context window. This is the
/// vibe-code arithmetic: cached tokens also fill the window.
pub fn context_tokens(usage: &Value) -> u64 {
    [
        "input_tokens",
        "cache_read_input_tokens",
        "cache_creation_input_tokens",
    ]
    .iter()
    .map(|k| usage.get(*k).and_then(Value::as_u64).unwrap_or(0))
    .sum()
}

/// The largest `modelUsage.<model>.contextWindow` of a `result` event.
pub fn context_window(result: &Value) -> Option<u64> {
    result
        .get("modelUsage")?
        .as_object()?
        .values()
        .filter_map(|m| m.get("contextWindow").and_then(Value::as_u64))
        .max()
}

pub fn percent(tokens: u64, window: u64) -> f64 {
    if window == 0 {
        return 0.0;
    }
    (tokens as f64) * 100.0 / (window as f64)
}

/// A short name for one event, for the event list of a turn.
pub fn event_key(v: &Value) -> String {
    let t = v.get("type").and_then(Value::as_str).unwrap_or("?");
    match t {
        "system" => {
            let sub = v.get("subtype").and_then(Value::as_str).unwrap_or("?");
            match v.get("status") {
                Some(Value::String(s)) if sub == "status" => format!("system/status({s})"),
                Some(Value::Null) if sub == "status" => "system/status(null)".to_string(),
                _ => format!("system/{sub}"),
            }
        }
        "assistant" | "user" => {
            let blocks: Vec<&str> = v
                .pointer("/message/content")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(|b| b.get("type").and_then(Value::as_str))
                        .collect()
                })
                .unwrap_or_default();
            if blocks.is_empty() {
                format!("{t}[string]")
            } else {
                format!("{t}[{}]", blocks.join(","))
            }
        }
        "control_response" => "control_response".to_string(),
        other => other.to_string(),
    }
}

/// What the events of one turn showed.
#[derive(Debug, Default)]
pub struct Tracker {
    pub events: Vec<(String, usize)>,
    pub init_session_id: Option<String>,
    pub api_key_source: Option<Value>,
    pub served_by_anthropic: Option<Value>,
    pub init_model: Option<Value>,
    /// `(message.id, usage)` of each main-thread `assistant` message, one
    /// entry for each ID, in the order of the stream.
    pub assistant_usage: Vec<(String, Value)>,
    /// Each `system/compact_boundary` event, complete.
    pub compact_boundaries: Vec<Value>,
    /// Each `system/status` event, complete.
    pub statuses: Vec<Value>,
    /// Each `rate_limit_event`, complete.
    pub rate_limits: Vec<Value>,
    /// Each other `system` event that is not `init`, complete.
    pub other_system: Vec<Value>,
    pub text: String,
    pub result: Option<Value>,
}

impl Tracker {
    /// Read one event. Returns true when the event is a `result`.
    pub fn feed(&mut self, v: &Value) -> bool {
        let key = event_key(v);
        match self.events.last_mut() {
            Some((last, n)) if *last == key => *n += 1,
            _ => self.events.push((key, 1)),
        }
        match v.get("type").and_then(Value::as_str).unwrap_or("") {
            "system" => match v.get("subtype").and_then(Value::as_str).unwrap_or("") {
                "init" => {
                    self.init_session_id = v
                        .get("session_id")
                        .and_then(Value::as_str)
                        .map(String::from);
                    self.api_key_source = v.get("apiKeySource").cloned();
                    self.served_by_anthropic = v.get("served_by_anthropic").cloned();
                    self.init_model = v.get("model").cloned();
                }
                "compact_boundary" => self.compact_boundaries.push(v.clone()),
                "status" => self.statuses.push(v.clone()),
                _ => self.other_system.push(v.clone()),
            },
            "assistant" => {
                // A subagent message has a parent tool call. It does not fill
                // the context window of the main thread.
                let main = v.get("parent_tool_use_id").is_none_or(Value::is_null);
                let id = v.pointer("/message/id").and_then(Value::as_str);
                let usage = v.pointer("/message/usage");
                if let (true, Some(id), Some(usage)) = (main, id, usage) {
                    // One event comes for each content block. Each repeats the
                    // usage of the message. Keep one entry for each ID.
                    match self.assistant_usage.iter_mut().find(|(i, _)| i == id) {
                        Some(entry) => entry.1 = usage.clone(),
                        None => self.assistant_usage.push((id.to_string(), usage.clone())),
                    }
                }
                for block in v
                    .pointer("/message/content")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    if let Some(text) = block.get("text").and_then(Value::as_str) {
                        self.text.push_str(text);
                    }
                }
            }
            "rate_limit_event" => self.rate_limits.push(v.clone()),
            "result" => {
                self.result = Some(v.clone());
                return true;
            }
            _ => {}
        }
        false
    }

    /// Context tokens after the turn: the usage of the last main-thread
    /// `assistant` message. `None` when the turn had no API request (a local
    /// command) or when the usage is all zero (a synthetic message).
    pub fn context_tokens(&self) -> Option<u64> {
        self.assistant_usage
            .last()
            .map(|(_, usage)| context_tokens(usage))
            .filter(|n| *n > 0)
    }

    pub fn window(&self) -> Option<u64> {
        self.result.as_ref().and_then(context_window)
    }

    pub fn summary(&self) -> Value {
        let events: Vec<String> = self
            .events
            .iter()
            .map(|(k, n)| {
                if *n > 1 {
                    format!("{k} x{n}")
                } else {
                    k.clone()
                }
            })
            .collect();
        let r = self.result.as_ref();
        let pick = |name: &str| r.and_then(|r| r.get(name)).cloned().unwrap_or(Value::Null);
        let tokens = self.context_tokens();
        let window = self.window();
        let boundaries: Vec<Value> = self
            .compact_boundaries
            .iter()
            .map(|b| b.get("compact_metadata").cloned().unwrap_or(Value::Null))
            .collect();
        let statuses: Vec<Value> = self
            .statuses
            .iter()
            .map(|s| {
                let mut s = s.clone();
                if let Some(o) = s.as_object_mut() {
                    o.remove("uuid");
                    o.remove("session_id");
                    o.remove("type");
                    o.remove("subtype");
                }
                s
            })
            .collect();
        json!({
            "events": events,
            "init_session_id": self.init_session_id,
            "init_apiKeySource": self.api_key_source,
            "init_served_by_anthropic": self.served_by_anthropic,
            "init_model": self.init_model,
            "assistant_messages": self.assistant_usage.iter().map(|(id, u)| json!({
                "id": id,
                "input_tokens": u.get("input_tokens"),
                "cache_read_input_tokens": u.get("cache_read_input_tokens"),
                "cache_creation_input_tokens": u.get("cache_creation_input_tokens"),
                "output_tokens": u.get("output_tokens"),
                "context_tokens": context_tokens(u),
            })).collect::<Vec<_>>(),
            "context_tokens": tokens,
            "context_window": window,
            "context_percent": match (tokens, window) {
                (Some(t), Some(w)) => json!((percent(t, w) * 100.0).round() / 100.0),
                _ => Value::Null,
            },
            "compact_metadata": boundaries,
            "statuses": statuses,
            "rate_limit_info": self.rate_limits.iter()
                .map(|r| r.get("rate_limit_info").cloned().unwrap_or(Value::Null))
                .collect::<Vec<_>>(),
            "other_system_subtypes": self.other_system.iter()
                .map(|s| s.get("subtype").cloned().unwrap_or(Value::Null))
                .collect::<Vec<_>>(),
            "text": self.text,
            "result_session_id": pick("session_id"),
            "result_subtype": pick("subtype"),
            "result_is_error": pick("is_error"),
            "result_terminal_reason": pick("terminal_reason"),
            "result_num_turns": pick("num_turns"),
            "result_result": pick("result"),
            "result_usage_context_sum": r.and_then(|r| r.get("usage")).map(context_tokens),
            "result_total_cost_usd": pick("total_cost_usd"),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn replay(text: &str) -> Vec<Tracker> {
        // One tracker for each turn. A turn ends at a `result` event.
        let mut turns = vec![Tracker::default()];
        for line in text.lines().filter(|l| !l.trim().is_empty()) {
            let v: Value = serde_json::from_str(line).expect("a fixture line is JSON");
            if turns.last_mut().unwrap().feed(&v) {
                turns.push(Tracker::default());
            }
        }
        if turns.last().is_some_and(|t| t.events.is_empty()) {
            turns.pop();
        }
        turns
    }

    #[test]
    fn context_tokens_adds_the_three_input_fields() {
        let usage = json!({"input_tokens": 10, "cache_read_input_tokens": 2000,
            "cache_creation_input_tokens": 300, "output_tokens": 99});
        assert_eq!(context_tokens(&usage), 2310);
        assert_eq!(context_tokens(&json!({})), 0);
    }

    #[test]
    fn context_window_is_the_largest_model_window() {
        let result = json!({"modelUsage": {
            "a": {"contextWindow": 200000}, "b": {"contextWindow": 1000000}}});
        assert_eq!(context_window(&result), Some(1_000_000));
        assert_eq!(context_window(&json!({"modelUsage": {}})), None);
        assert_eq!(context_window(&json!({})), None);
    }

    #[test]
    fn duplicate_assistant_events_count_one_time() {
        let mut t = Tracker::default();
        let usage = json!({"input_tokens": 5, "cache_read_input_tokens": 100});
        for block in ["thinking", "text"] {
            t.feed(&json!({"type": "assistant", "parent_tool_use_id": null,
                "message": {"id": "msg_1", "usage": usage,
                    "content": [{"type": block, "text": "x"}]}}));
        }
        // A subagent message does not count.
        t.feed(
            &json!({"type": "assistant", "parent_tool_use_id": "toolu_1",
            "message": {"id": "msg_2", "usage": {"input_tokens": 999999},
                "content": []}}),
        );
        assert_eq!(t.assistant_usage.len(), 1);
        assert_eq!(t.context_tokens(), Some(105));
    }

    #[test]
    fn status_events_show_their_status_in_the_key() {
        assert_eq!(
            event_key(&json!({"type": "system", "subtype": "status", "status": "compacting"})),
            "system/status(compacting)"
        );
        assert_eq!(
            event_key(&json!({"type": "system", "subtype": "status", "status": null})),
            "system/status(null)"
        );
    }

    const FIXTURES: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../fixtures/claude-2.1.335/context"
    );

    fn fixture(name: &str) -> String {
        let path = format!("{FIXTURES}/{name}/stdout.jsonl");
        std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {path}: {e}"))
    }

    /// The manual compaction on the long-lived process: one `/compact` turn
    /// has a boundary with the trigger `manual`, and the context of the next
    /// turn is smaller than `pre_tokens`.
    #[test]
    fn fixture_manual_compaction_long_lived() {
        let turns = replay(&fixture("manual-long-lived"));
        let n = turns
            .iter()
            .position(|t| !t.compact_boundaries.is_empty())
            .expect("a turn with a compact_boundary");
        let meta = &turns[n].compact_boundaries[0]["compact_metadata"];
        assert_eq!(meta["trigger"], "manual");
        let pre = meta["pre_tokens"].as_u64().unwrap();
        let before = turns[..n]
            .iter()
            .rev()
            .find_map(Tracker::context_tokens)
            .unwrap();
        let after = turns[n + 1..]
            .iter()
            .find_map(Tracker::context_tokens)
            .unwrap();
        assert!(after < before, "after {after} is not less than {before}");
        assert!(pre > 0);
        // The session ID does not change.
        let ids: Vec<&Value> = turns
            .iter()
            .filter_map(|t| t.result.as_ref())
            .map(|r| &r["session_id"])
            .collect();
        assert!(ids.windows(2).all(|w| w[0] == w[1]));
    }

    /// The automatic compaction: the boundary has the trigger `auto`, and it
    /// comes in a turn that the app started with a normal prompt.
    #[test]
    fn fixture_auto_compaction_long_lived() {
        let turns = replay(&fixture("auto-long-lived"));
        let boundary = turns
            .iter()
            .flat_map(|t| t.compact_boundaries.iter())
            .next()
            .expect("a compact_boundary");
        assert_eq!(boundary["compact_metadata"]["trigger"], "auto");
    }

    /// The process-per-turn fixtures have the same boundary events.
    #[test]
    fn fixture_compaction_per_turn() {
        for (name, trigger) in [("manual-per-turn", "manual"), ("auto-per-turn", "auto")] {
            let turns = replay(&fixture(name));
            assert_eq!(turns.len(), 1, "{name}");
            let t = &turns[0];
            assert_eq!(t.compact_boundaries.len(), 1, "{name}");
            let meta = &t.compact_boundaries[0]["compact_metadata"];
            assert_eq!(meta["trigger"], trigger, "{name}");
            assert!(meta["post_tokens"].as_u64().unwrap() < meta["pre_tokens"].as_u64().unwrap());
            // The last status event gives the result of the compaction.
            assert_eq!(t.statuses.last().unwrap()["compact_result"], "success");
            // Only the manual compaction is a local command.
            let local = &t.result.as_ref().unwrap()["local_command"];
            assert_eq!(local == "compact", trigger == "manual", "{name}");
        }
    }

    /// A failed automatic compaction has status events and no boundary.
    #[test]
    fn fixture_failed_auto_compaction_has_no_boundary() {
        let turns = replay(&fixture("auto-long-lived"));
        let t = &turns[0];
        assert!(t.compact_boundaries.is_empty());
        assert_eq!(t.statuses[0]["status"], "compacting");
        assert_eq!(t.statuses[1]["compact_result"], "failed");
        assert_eq!(t.statuses[1]["compact_error"], "too_few_groups");
    }

    /// A `/compact` that does nothing ends with a good `result` and has no
    /// status event and no boundary. Thus the `result` does not prove a
    /// compaction.
    #[test]
    fn fixture_compact_that_did_nothing() {
        for name in ["compact-no-messages", "compact-disabled"] {
            let turns = replay(&fixture(name));
            let t = &turns[0];
            assert!(t.compact_boundaries.is_empty(), "{name}");
            assert!(t.statuses.is_empty(), "{name}");
            let result = t.result.as_ref().unwrap();
            assert_eq!(result["is_error"], false, "{name}");
            assert_eq!(result["subtype"], "success", "{name}");
            assert_eq!(t.context_tokens(), None, "{name}");
        }
    }

    /// The `/context` prompt gives the usage as data on the `assistant` event.
    #[test]
    fn fixture_context_command() {
        let text = fixture("context-command-per-turn");
        let usage = text
            .lines()
            .filter_map(|l| serde_json::from_str::<Value>(l).ok())
            .find_map(|v| v.get("context_usage").cloned())
            .expect("an event with context_usage");
        assert!(usage["total_tokens"].as_u64().unwrap() > 0);
        assert!(usage["raw_max_tokens"].as_u64().unwrap() > 0);
    }
}

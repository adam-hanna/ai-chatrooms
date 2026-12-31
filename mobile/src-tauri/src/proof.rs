//! The text of the prompt of the OS for a risky call
//! (`docs/design-phone.md`, sections 16.1 and 16.2).
//!
//! The webview renders the text of agents, so it never writes this text.
//! The phone Rust writes it from the call and from data of the computer: the
//! action, the room name and the agent name. For "Always allow" it reads the
//! approval and the choice from the core by their IDs and shows the words of
//! the core. When the phone cannot write a true text (the approval is gone,
//! the choice is not offered, a read fails, the arguments have a form that
//! this build does not know), it refuses the call and shows no prompt.
//!
//! Which calls are risky is not decided here: only `surface::needs_proof` of
//! the shared crate decides it.

use aichatrooms_remote::client::BoxFuture;
use aichatrooms_remote::pairing;
use serde_json::{Value, json};

use crate::phone::PhoneError;

/// The most characters of a path in a prompt.
pub const MAX_PATH_CHARS: usize = 120;

/// The most characters of the words of "Always allow" in a prompt, so that
/// the agent and the room name stay in the visible part of the prompt. A
/// longer rule gets no prompt: the user does it at the computer.
pub const MAX_RULE_CHARS: usize = 160;

/// The reads that a prompt text needs, from the computer.
pub trait Reads: Send + Sync {
    /// The answer of the read command `command` with `args`.
    fn read<'a>(
        &'a self,
        command: &'a str,
        args: Value,
    ) -> BoxFuture<'a, Result<Value, PhoneError>>;
}

/// The sentence when no true text can be written.
pub const NO_TEXT: &str =
    "The phone cannot show what this action does, so it does not send it. Do it at the computer.";

fn no_text() -> PhoneError {
    PhoneError::invalid(NO_TEXT)
}

/// A name in a prompt: no control or format character, at most 40
/// characters, and no quote mark `"`. The prompt puts `"` around each name,
/// so a `"` of the name shows as `'`: the name cannot end the quote of the
/// prompt and look like a part of its fixed words (issue #655).
fn name(raw: &str) -> String {
    pairing::clean_name(raw).map_or_else(|| "?".to_owned(), |clean| clean.replace('"', "'"))
}

/// `true` when `c` shows as itself in a prompt: a plain space, or a
/// character that the filter of [`pairing::clean_name`] keeps alone (no
/// control character such as a tab or a new line, no format character such
/// as the marks that change the direction of a text or the zero-width space,
/// no line or paragraph separator, and no other space character, which the
/// filter trims away), and no quote mark, which the prompt uses around the
/// text.
fn shows_as_itself(c: char) -> bool {
    let mut one = [0_u8; 4];
    c == ' ' || (c != '"' && pairing::clean_name(c.encode_utf8(&mut one)).is_some())
}

/// `raw` when each of its characters shows as itself in the prompt, with no
/// space at its start or end. Else `None`: the phone does not show a text
/// that differs from the data (for example `gi<new line>t` as "git"), and the
/// prompt is done at the computer ([`NO_TEXT`]).
fn exact_text(raw: &str) -> Option<&str> {
    (!raw.is_empty() && raw.trim() == raw && raw.chars().all(shows_as_itself)).then_some(raw)
}

/// A path in a prompt: the exact text, with its start cut when it is long.
fn path(raw: &str) -> Option<String> {
    let exact = exact_text(raw)?;
    let count = exact.chars().count();
    if count <= MAX_PATH_CHARS {
        return Some(exact.to_owned());
    }
    let tail: String = exact.chars().skip(count - (MAX_PATH_CHARS - 1)).collect();
    Some(format!("…{tail}"))
}

fn str_at<'a>(value: &'a Value, pointer: &str) -> Option<&'a str> {
    value.pointer(pointer).and_then(Value::as_str)
}

fn is_full_auto(value: Option<&Value>) -> bool {
    value.and_then(Value::as_str) == Some("full_auto")
}

/// The room name of `room_id`, from the computer.
async fn room(reads: &dyn Reads, room_id: &str) -> Result<(String, Value), PhoneError> {
    let snapshot = reads.read("get_room", json!({ "roomId": room_id })).await?;
    let room_name = str_at(&snapshot, "/room/name").ok_or_else(no_text)?;
    Ok((name(room_name), snapshot))
}

/// The agent name and the room name of `member_id`, from the computer.
async fn agent(reads: &dyn Reads, member_id: &str) -> Result<(String, String), PhoneError> {
    let header = reads
        .read("get_agent", json!({ "memberId": member_id }))
        .await?;
    let agent = str_at(&header, "/member/name").ok_or_else(no_text)?;
    let room = str_at(&header, "/roomName").ok_or_else(no_text)?;
    Ok((name(agent), name(room)))
}

/// The name of a provider, from the computer.
async fn provider(reads: &dyn Reads, id: &str) -> Result<String, PhoneError> {
    let list = reads
        .read("list_providers", json!({ "refresh": false }))
        .await?;
    let found = list
        .as_array()
        .and_then(|providers| {
            providers
                .iter()
                .find(|provider| provider.get("id").and_then(Value::as_str) == Some(id))
        })
        .and_then(|provider| provider.get("displayName").and_then(Value::as_str))
        .ok_or_else(no_text)?;
    Ok(name(found))
}

fn quoted_list(names: &[String]) -> String {
    names
        .iter()
        .map(|agent| format!("\"{agent}\""))
        .collect::<Vec<_>>()
        .join(", ")
}

/// The words of a choice of "Always allow": each start is a list of words.
fn choice_words(choice: &Value) -> Option<String> {
    let starts = choice.get("starts")?.as_array()?;
    let mut parts = Vec::with_capacity(starts.len());
    for start in starts {
        let words: Vec<&str> = start
            .as_array()?
            .iter()
            .map(Value::as_str)
            .collect::<Option<_>>()?;
        if words.is_empty() {
            return None;
        }
        // Each word exactly, with no space in it: else two words and one
        // word with a space would show the same.
        for word in &words {
            if word.contains(' ') {
                return None;
            }
            exact_text(word)?;
        }
        parts.push(format!("\"{}\"", words.join(" ")));
    }
    // The exact words or no prompt: a rule that is too long for the
    // prompt is done at the computer (NO_TEXT), never shown cut.
    let all = parts.join(" and ");
    (!parts.is_empty() && all.chars().count() <= MAX_RULE_CHARS).then_some(all)
}

async fn always_allow(
    reads: &dyn Reads,
    approval_id: &str,
    choice_id: &str,
) -> Result<String, PhoneError> {
    let approvals = reads.read("list_approvals", json!({})).await?;
    let approval = approvals
        .as_array()
        .and_then(|list| {
            list.iter()
                .find(|approval| approval.get("id").and_then(Value::as_str) == Some(approval_id))
        })
        .ok_or_else(|| PhoneError::new("not_found", "This approval is not open any more."))?;
    let choice = approval
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|choices| {
            choices
                .iter()
                .find(|choice| choice.get("id").and_then(Value::as_str) == Some(choice_id))
        })
        .ok_or_else(no_text)?;
    // Only a prefix rule: the phone can show its words exactly. The exact
    // rule matches the key that the driver makes from the whole input of the
    // request (`docs/design-m3.md`, section 7.2; its folder rule of #361),
    // and its choice has no words (`RuleChoice.starts` is empty). The phone
    // has no rule engine and cannot show what that rule covers, so it is done
    // at the computer (design 16.2).
    if choice.get("kind").and_then(Value::as_str) != Some("prefix") {
        return Err(no_text());
    }
    let words = choice_words(choice).ok_or_else(no_text)?;
    let agent = name(str_at(approval, "/memberName").unwrap_or("?"));
    let room = name(str_at(approval, "/roomName").unwrap_or("?"));
    let what = format!("each command that starts with {words}");
    let mut text = format!("Always allow {what} for \"{agent}\" in \"{room}\".");
    if approval.get("unsandboxed").and_then(Value::as_bool) == Some(true) {
        text.push_str(" An allowed command runs with no sandbox.");
    }
    Ok(text)
}

/// The text of the prompt for the risky call `command` with `args`.
///
/// # Errors
///
/// A [`PhoneError`] when a read fails or no true text can be written: then
/// the call does not leave the phone and no prompt shows.
pub async fn prompt_text(
    command: &str,
    args: &Value,
    reads: &dyn Reads,
) -> Result<String, PhoneError> {
    match command {
        "add_member" => {
            let room_id = str_at(args, "/roomId").ok_or_else(no_text)?;
            let agent = str_at(args, "/member/agent/name").ok_or_else(no_text)?;
            if !is_full_auto(args.pointer("/member/agent/permissionPreset")) {
                return Err(no_text());
            }
            let (room, _) = room(reads, room_id).await?;
            Ok(format!(
                "Add the agent \"{}\" to \"{room}\" on Full auto: it runs with the safety checks of its CLI off.",
                name(agent)
            ))
        }
        "answer_approval" => {
            let approval_id = str_at(args, "/approvalId").ok_or_else(no_text)?;
            match str_at(args, "/answer/kind") {
                Some("always_allow") => {
                    let choice = str_at(args, "/answer/choice").ok_or_else(no_text)?;
                    always_allow(reads, approval_id, choice).await
                }
                _ => Err(no_text()),
            }
        }
        "create_room" => {
            let room = name(str_at(args, "/spec/name").ok_or_else(no_text)?);
            let agents = args
                .pointer("/spec/agents")
                .and_then(Value::as_array)
                .ok_or_else(no_text)?;
            let names: Vec<String> = agents
                .iter()
                .map(|agent| name(str_at(agent, "/name").unwrap_or("?")))
                .collect();
            if args.pointer("/spec/fullAuto").and_then(Value::as_bool) == Some(true) {
                return Ok(format!(
                    "Create the room \"{room}\" with Full auto for every agent: {}. They run with the safety checks of their CLI off.",
                    quoted_list(&names)
                ));
            }
            if args
                .pointer("/spec/fullAuto")
                .is_some_and(|on| !on.is_boolean())
            {
                return Err(no_text());
            }
            let full: Vec<String> = agents
                .iter()
                .filter(|agent| is_full_auto(agent.get("permissionPreset")))
                .map(|agent| name(str_at(agent, "/name").unwrap_or("?")))
                .collect();
            if full.is_empty() {
                return Err(no_text());
            }
            Ok(format!(
                "Create the room \"{room}\" with these agents on Full auto: {}. They run with the safety checks of their CLI off.",
                quoted_list(&full)
            ))
        }
        "edit_member" => {
            let member_id = str_at(args, "/memberId").ok_or_else(no_text)?;
            if !is_full_auto(args.pointer("/settings/permissionPreset")) {
                return Err(no_text());
            }
            let (agent, room) = agent(reads, member_id).await?;
            Ok(format!(
                "Put \"{agent}\" in \"{room}\" on Full auto: it runs with the safety checks of its CLI off."
            ))
        }
        "set_agent_defaults" => {
            if !is_full_auto(args.pointer("/defaults/permissionPreset")) {
                return Err(no_text());
            }
            Ok("Make Full auto the default for new agents: they run with the safety checks of their CLI off.".to_owned())
        }
        "set_api_key_fallback" => {
            if args.get("on").and_then(Value::as_bool) != Some(true) {
                return Err(no_text());
            }
            let id = str_at(args, "/provider").ok_or_else(no_text)?;
            let provider = provider(reads, id).await?;
            Ok(format!(
                "Use your API key for {provider} when it has no subscription login."
            ))
        }
        "set_provider_settings" => {
            let map = args
                .pointer("/settings/apiKeyFallback")
                .and_then(Value::as_object)
                .ok_or_else(no_text)?;
            let mut names = Vec::new();
            for (id, on) in map {
                match on.as_bool() {
                    Some(true) => names.push(provider(reads, id).await?),
                    Some(false) => {}
                    None => return Err(no_text()),
                }
            }
            if names.is_empty() {
                return Err(no_text());
            }
            Ok(format!(
                "Use your API key for {} when it has no subscription login.",
                names.join(", ")
            ))
        }
        "set_repo_trust" => {
            if args.get("trusted").and_then(Value::as_bool) != Some(true) {
                return Err(no_text());
            }
            let folder = str_at(args, "/path").ok_or_else(no_text)?;
            let folder = path(folder).ok_or_else(no_text)?;
            Ok(format!(
                "Trust the repository \"{folder}\": the agents load its settings files, hooks and instructions."
            ))
        }
        "set_room_full_auto" => {
            if args.get("on").and_then(Value::as_bool) != Some(true) {
                return Err(no_text());
            }
            let room_id = str_at(args, "/roomId").ok_or_else(no_text)?;
            let (room, snapshot) = room(reads, room_id).await?;
            let names: Vec<String> = snapshot
                .get("members")
                .and_then(Value::as_array)
                .map(|members| {
                    members
                        .iter()
                        .filter(|member| {
                            member.get("isModerator").and_then(Value::as_bool) != Some(true)
                                && member.get("removed").and_then(Value::as_bool) != Some(true)
                                && member.get("provider").is_some_and(|p| !p.is_null())
                        })
                        .map(|member| name(str_at(member, "/name").unwrap_or("?")))
                        .collect()
                })
                .unwrap_or_default();
            Ok(format!(
                "Turn on Full auto for every agent in \"{room}\", also for agents that you add later: {}. They run with the safety checks of their CLI off.",
                quoted_list(&names)
            ))
        }
        "delete_room" => {
            let room_id = str_at(args, "/roomId").ok_or_else(no_text)?;
            let (room, _) = room(reads, room_id).await?;
            Ok(format!("Delete the room \"{room}\" and its messages."))
        }
        "delete_worktree" => {
            let member_id = str_at(args, "/memberId").ok_or_else(no_text)?;
            let (agent, room) = agent(reads, member_id).await?;
            if args.get("force").and_then(Value::as_bool) == Some(true) {
                Ok(format!(
                    "Delete the worktree of \"{agent}\" in \"{room}\", also with changes that are not committed."
                ))
            } else {
                Ok(format!("Delete the worktree of \"{agent}\" in \"{room}\"."))
            }
        }
        _ => Err(no_text()),
    }
}

/// The text of the prompt for "Remove another phone": the short key that
/// the phone Rust checked and sends (issue 5.1: the webview gives no text of
/// a prompt).
pub fn remove_phone_text(short_key: &str, computer: &str) -> String {
    format!(
        "Remove the phone with the short key \"{}\" from \"{}\"",
        name(short_key),
        name(computer)
    )
}

/// The text of the prompt for "Turn off remote access".
pub fn turn_off_text(computer: &str) -> String {
    format!("Turn off remote access on \"{}\"", name(computer))
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use aichatrooms_remote::surface;

    use super::*;

    /// The answers of a computer, by command.
    struct Answers(HashMap<&'static str, Value>);

    impl Reads for Answers {
        fn read<'a>(
            &'a self,
            command: &'a str,
            _args: Value,
        ) -> BoxFuture<'a, Result<Value, PhoneError>> {
            let answer = self
                .0
                .get(command)
                .cloned()
                .ok_or_else(|| PhoneError::unavailable("no answer"));
            Box::pin(async move { answer })
        }
    }

    fn computer() -> Answers {
        Answers(HashMap::from([
            (
                "get_room",
                json!({
                    "room": { "name": "Billing" },
                    "members": [
                        { "name": "impl", "isModerator": false, "removed": false, "provider": "p1" },
                        { "name": "mod", "isModerator": true, "removed": false, "provider": "p2" },
                        { "name": "Human", "isModerator": false, "removed": false, "provider": null },
                        { "name": "gone", "isModerator": false, "removed": true, "provider": "p1" },
                    ],
                }),
            ),
            (
                "get_agent",
                json!({ "member": { "name": "impl" }, "roomName": "Billing" }),
            ),
            (
                "list_providers",
                json!([{ "id": "p1", "displayName": "Tool One" }]),
            ),
            (
                "list_approvals",
                json!([{
                    "id": "a1",
                    "memberName": "impl",
                    "roomName": "Billing",
                    "unsandboxed": true,
                    "choices": [
                        { "id": "c1", "kind": "prefix", "starts": [["git", "commit"]], "proposal": true },
                        { "id": "c2", "kind": "exact", "starts": [], "proposal": false },
                        { "id": "c3", "kind": "exact", "starts": [["git", "push", "origin"]], "proposal": false },
                    ],
                }]),
            ),
        ]))
    }

    async fn text(command: &str, args: Value) -> Result<String, PhoneError> {
        assert!(
            surface::needs_proof(command, &args),
            "{command} {args}: the surface must say that this is risky"
        );
        prompt_text(command, &args, &computer()).await
    }

    #[tokio::test]
    async fn always_allow_shows_the_words_of_the_core_and_the_agent() {
        let args =
            json!({ "approvalId": "a1", "answer": { "kind": "always_allow", "choice": "c1" } });
        assert_eq!(
            text("answer_approval", args).await.unwrap(),
            "Always allow each command that starts with \"git commit\" for \"impl\" in \"Billing\". An allowed command runs with no sandbox."
        );
    }

    /// The note of review round 3: the exact choice (as the core makes it,
    /// with no words, and also with words) gets no prompt: the phone cannot
    /// show what the exact rule covers.
    #[tokio::test]
    async fn the_exact_choice_is_done_at_the_computer() {
        for choice in ["c2", "c3"] {
            let args = json!({ "approvalId": "a1", "answer": { "kind": "always_allow", "choice": choice } });
            assert_eq!(
                text("answer_approval", args).await.unwrap_err().message,
                NO_TEXT,
                "{choice}"
            );
        }
    }

    #[tokio::test]
    async fn a_choice_that_the_core_did_not_offer_gets_no_prompt() {
        let args =
            json!({ "approvalId": "a1", "answer": { "kind": "always_allow", "choice": "c9" } });
        assert_eq!(
            text("answer_approval", args).await.unwrap_err().message,
            NO_TEXT
        );
        let args =
            json!({ "approvalId": "a9", "answer": { "kind": "always_allow", "choice": "c1" } });
        assert_eq!(
            text("answer_approval", args).await.unwrap_err().kind,
            "not_found"
        );
        let args = json!({ "approvalId": "a1", "answer": { "kind": "allow_forever" } });
        assert!(text("answer_approval", args).await.is_err());
    }

    #[tokio::test]
    async fn each_risky_command_has_a_text_from_data_of_the_computer() {
        let cases = [
            (
                "add_member",
                json!({ "roomId": "r1", "member": { "agent": { "name": "new", "permissionPreset": "full_auto" } } }),
                "Add the agent \"new\" to \"Billing\" on Full auto",
            ),
            (
                "create_room",
                json!({ "spec": { "name": "R", "agents": [{ "name": "a", "permissionPreset": "ask" }, { "name": "b", "permissionPreset": "full_auto" }], "fullAuto": false } }),
                "Create the room \"R\" with these agents on Full auto: \"b\"",
            ),
            (
                "create_room",
                json!({ "spec": { "name": "R", "agents": [{ "name": "a", "permissionPreset": "ask" }], "fullAuto": true } }),
                "Create the room \"R\" with Full auto for every agent: \"a\"",
            ),
            (
                "edit_member",
                json!({ "memberId": "m1", "expectedPreset": "ask", "settings": { "permissionPreset": "full_auto" } }),
                "Put \"impl\" in \"Billing\" on Full auto",
            ),
            (
                "set_agent_defaults",
                json!({ "defaults": { "permissionPreset": "full_auto" } }),
                "Make Full auto the default for new agents",
            ),
            (
                "set_api_key_fallback",
                json!({ "provider": "p1", "on": true }),
                "Use your API key for Tool One",
            ),
            (
                "set_provider_settings",
                json!({ "settings": { "apiKeyFallback": { "p1": true } } }),
                "Use your API key for Tool One",
            ),
            (
                "set_repo_trust",
                json!({ "path": "/work/repo", "trusted": true }),
                "Trust the repository \"/work/repo\"",
            ),
            (
                "set_room_full_auto",
                json!({ "roomId": "r1", "on": true, "expected": false }),
                "Turn on Full auto for every agent in \"Billing\", also for agents that you add later: \"impl\".",
            ),
            (
                "delete_room",
                json!({ "roomId": "r1" }),
                "Delete the room \"Billing\"",
            ),
            (
                "delete_worktree",
                json!({ "memberId": "m1", "force": true }),
                "Delete the worktree of \"impl\" in \"Billing\", also with changes",
            ),
        ];
        for (command, args, starts) in cases {
            let got = text(command, args).await.unwrap();
            assert!(got.starts_with(starts), "{command}: {got}");
        }
    }

    #[tokio::test]
    async fn a_risky_form_that_this_build_does_not_know_gets_no_prompt() {
        // The surface says risky for each form it cannot read (it fails
        // closed); the phone then refuses, and asks nothing.
        for (command, args) in [
            ("create_room", json!({ "spec": {} })),
            (
                "create_room",
                json!({ "spec": { "name": "R", "agents": [], "fullAuto": "on" } }),
            ),
            ("add_member", json!({ "roomId": "r1", "member": {} })),
            (
                "set_provider_settings",
                json!({ "settings": { "apiKeyFallback": { "p1": "yes" } } }),
            ),
        ] {
            assert_eq!(
                text(command, args.clone()).await.unwrap_err().message,
                NO_TEXT,
                "{command} {args}"
            );
        }
    }

    #[tokio::test]
    async fn a_read_that_fails_gets_no_prompt() {
        let empty = Answers(HashMap::new());
        let error = prompt_text("delete_room", &json!({ "roomId": "r1" }), &empty)
            .await
            .unwrap_err();
        assert_eq!(error.kind, "unavailable");
    }

    #[test]
    fn names_in_a_prompt_are_clean() {
        assert_eq!(
            remove_phone_text("abcd\u{202e}1234", "Desk\n"),
            "Remove the phone with the short key \"abcd1234\" from \"Desk\""
        );
        let long = format!("/{}", "a".repeat(300));
        assert_eq!(path(&long).unwrap().chars().count(), MAX_PATH_CHARS);
    }

    /// Issue #655: a quote mark in a name cannot end the quote of the
    /// prompt. The same rule holds in each prompt.
    #[test]
    fn a_quote_mark_in_a_name_cannot_end_the_quote_of_the_prompt() {
        assert_eq!(
            remove_phone_text("abcd1234", "Desk\" now and \"Laptop"),
            "Remove the phone with the short key \"abcd1234\" from \"Desk' now and 'Laptop\""
        );
        assert_eq!(
            turn_off_text("Home\" in 5 minutes\""),
            "Turn off remote access on \"Home' in 5 minutes'\""
        );
        assert_eq!(name("\"\""), "''");
        assert_eq!(name("Desk 'two'"), "Desk 'two'");
    }

    #[test]
    fn paths_and_rule_words_with_hidden_characters_get_no_prompt() {
        for raw in [
            "/work/safe\u{202e}cod.evil\u{202c}/x",
            "/work/x\u{200b}y",
            "/work/a\nb",
            "/work/a\tb",
            "/work/a\u{2028}b",
            "/work/a\u{a0}b",
            "/work/a\"b",
            " /work/a",
        ] {
            assert_eq!(path(raw), None, "{raw:?}");
        }
        assert_eq!(path("/work/my repo").as_deref(), Some("/work/my repo"));
        for starts in [
            json!([["gi\nt", "sta\ttus"]]),
            json!([["git", "push\u{202e}"]]),
            json!([["git status"]]),
            json!([["git\u{a0}status"]]),
            json!([["a\" and \"b"]]),
            json!([["git", ""]]),
        ] {
            assert_eq!(choice_words(&json!({ "starts": starts })), None, "{starts}");
        }
        assert_eq!(
            choice_words(&json!({ "starts": [["git", "push"], ["ls"]] })).as_deref(),
            Some("\"git push\" and \"ls\"")
        );
    }

    #[tokio::test]
    async fn a_new_line_in_a_rule_word_or_a_path_gives_no_prompt() {
        let approvals = Answers(HashMap::from([(
            "list_approvals",
            json!([{
                "id": "a1",
                "memberName": "impl",
                "roomName": "Billing",
                "choices": [{ "id": "c1", "kind": "prefix", "starts": [["gi\nt", "sta\ttus"]] }]
            }]),
        )]));
        let args =
            json!({ "approvalId": "a1", "answer": { "kind": "always_allow", "choice": "c1" } });
        let error = prompt_text("answer_approval", &args, &approvals)
            .await
            .unwrap_err();
        assert_eq!(error.message, NO_TEXT);
        let args = json!({ "path": "/work/a\nb", "trusted": true });
        let error = prompt_text("set_repo_trust", &args, &approvals)
            .await
            .unwrap_err();
        assert_eq!(error.message, NO_TEXT);
    }

    #[test]
    fn a_rule_too_long_for_the_prompt_gets_no_prompt() {
        let words: Vec<String> = (0..60).map(|n| format!("w{n}")).collect();
        let choice = json!({ "starts": [words] });
        assert_eq!(choice_words(&choice), None);
        let short = json!({ "starts": [["a".repeat(MAX_RULE_CHARS - 2)]] });
        assert!(
            choice_words(&short).is_some(),
            "the limit counts the quotes"
        );
        let over = json!({ "starts": [["a".repeat(MAX_RULE_CHARS - 1)]] });
        assert_eq!(choice_words(&over), None);
    }
}

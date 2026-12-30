//! #459 (`docs/design-agent-view.md`, section 6): the moderator tools
//! `stop_turn`, `compact` and `restart`. The bus checks the arguments (the
//! keep text with `check_keep_text`) and sends
//! `HubCommand::ModeratorControl` with the member of the token
//! (`HubHandle::moderator_control`). The hub makes the checks of section
//! 6.3 and answers before the action runs.
//!
//! `tools::call` checks the session and the moderator before it calls this
//! file (section 6.3, step 1). The hub checks both again. The caller is
//! always the member of the token: `member` names the target, never the
//! sender (section 8).
//!
//! No log line above debug holds the keep text: it is text of the
//! moderator (the redaction rule of `docs/design.md`, section 4.2).

use serde::Deserialize;
use serde_json::{Value, json};

use super::tools::{hub_error, moderator_answer, optional_string, parse_args, present};
use super::{MemberRef, ToolError, ToolOutcome};
use crate::hub::validate::{check_keep_text, keep_text_is_empty};
use crate::hub::{ControlAction, ControlReceipt, HubError, HubHandle};
use crate::model::ControlKind;
use crate::store::Store;

/// The arguments of `stop_turn` and `restart` (section 6.2).
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TargetArgs {
    member: String,
}

/// The arguments of `compact` (section 6.2).
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CompactArgs {
    member: String,
    #[serde(default, deserialize_with = "present")]
    keep: Option<Value>,
}

/// The control tool of `kind` for the member of a token. The caller is the
/// active moderator (`tools::call`).
pub(super) async fn control(
    hub: &HubHandle,
    store: &Store,
    member: &MemberRef,
    kind: ControlKind,
    args: Value,
) -> ToolOutcome {
    // `tools::call` read the store for the checks of step 1. The hub reads
    // the rows of each other check itself (section 6.3).
    let _ = store;
    let (target, action) = match kind {
        ControlKind::StopTurn => (
            parse_args::<TargetArgs>(args)?.member,
            ControlAction::StopTurn,
        ),
        ControlKind::Restart => (
            parse_args::<TargetArgs>(args)?.member,
            ControlAction::Restart,
        ),
        ControlKind::Compact => {
            let args: CompactArgs = parse_args(args)?;
            let keep = keep_text(optional_string("keep", args.keep)?)?;
            (args.member, ControlAction::Compact { keep })
        }
    };
    tracing::debug!(
        member = %member.member,
        tool = kind.as_str(),
        keep = matches!(&action, ControlAction::Compact { keep: Some(_) }),
        "a control tool of the moderator"
    );
    let answer = hub.moderator_control(member.member.clone(), target, action);
    let receipt = moderator_answer(answer, member, kind.as_str()).await?;
    Ok(result(&receipt))
}

/// The keep text of `compact` (section 6.2): at most `MAX_KEEP_BYTES` bytes
/// and the character rules of a body (`check_keep_text`). A text with no
/// visible character is no keep text.
fn keep_text(keep: Option<String>) -> Result<Option<String>, ToolError> {
    let Some(keep) = keep else {
        return Ok(None);
    };
    check_keep_text(&keep).map_err(|text| hub_error(&HubError::InvalidArguments(text)))?;
    Ok((!keep_text_is_empty(&keep)).then_some(keep))
}

/// The tool result of section 6.2: `{"member", "action", "status"}`.
fn result(receipt: &ControlReceipt) -> Value {
    json!({
        "member": receipt.member,
        "action": receipt.action.as_str(),
        "status": receipt.status.as_str(),
    })
}

#[cfg(test)]
mod tests {
    //! The bus part of the control tools (section 11, "Control, bus"). The
    //! checks of the hub are in `tests/hub_control.rs`.

    use std::sync::{Arc, Mutex};

    use serde_json::json;
    use tokio::sync::mpsc;

    use crate::bus_mcp::tools::testing::{Fixture, hub};
    use crate::bus_mcp::tools::{COMPACT, RESTART, STOP_TURN, call};
    use crate::hub::validate::MAX_KEEP_BYTES;
    use crate::hub::{ControlAction, ControlReceipt, HubCommand, HubError};
    use crate::model::{ControlKind, ControlStatus, MemberId};

    /// One `ModeratorControl` as the hub got it.
    type Seen = Arc<Mutex<Vec<(MemberId, String, ControlAction)>>>;

    /// Answers each `ModeratorControl` with `answer`, and records it.
    fn answer_control(
        mut rx: mpsc::Receiver<HubCommand>,
        answer: impl Fn(&ControlAction) -> Result<ControlStatus, HubError> + Send + 'static,
    ) -> Seen {
        let seen = Seen::default();
        let record = Arc::clone(&seen);
        tokio::spawn(async move {
            while let Some(command) = rx.recv().await {
                let HubCommand::ModeratorControl {
                    caller,
                    target,
                    action,
                    reply,
                } = command
                else {
                    panic!("unexpected command {command:?}");
                };
                let result = answer(&action).map(|status| ControlReceipt {
                    member: target.clone(),
                    action: action.kind(),
                    status,
                });
                record.lock().unwrap().push((caller, target, action));
                let _ = reply.send(result);
            }
        });
        seen
    }

    /// The moderator gets the result of section 6.2 for each tool, and the
    /// hub gets the member of the token as the caller, the target name and
    /// the action.
    #[tokio::test]
    async fn each_control_tool_sends_its_action_with_the_caller_of_the_token() {
        let fixture = Fixture::with_moderator().await;
        let (hub, rx) = hub();
        let seen = answer_control(rx, |action| {
            Ok(match action {
                ControlAction::StopTurn => ControlStatus::Asked,
                _ => ControlStatus::Queued,
            })
        });
        let moderator = fixture.member_ref(fixture.moderator.as_ref().unwrap());
        for (tool, args, status) in [
            (STOP_TURN, json!({"member": "impl"}), "asked"),
            (
                COMPACT,
                json!({"member": "@impl", "keep": "the task"}),
                "queued",
            ),
            (COMPACT, json!({"member": "lead"}), "queued"),
            (RESTART, json!({"member": "reviewer"}), "queued"),
        ] {
            let result = call(
                &hub,
                &fixture.store,
                &fixture.tokens,
                &moderator,
                tool,
                args.clone(),
            )
            .await
            .unwrap();
            assert_eq!(
                result,
                json!({ "member": args["member"], "action": tool, "status": status }),
                "{tool}"
            );
        }
        let seen = seen.lock().unwrap().clone();
        let lead = fixture.moderator.as_ref().unwrap().id.clone();
        assert_eq!(
            seen,
            vec![
                (lead.clone(), "impl".to_owned(), ControlAction::StopTurn),
                (
                    lead.clone(),
                    "@impl".to_owned(),
                    ControlAction::Compact {
                        keep: Some("the task".to_owned())
                    }
                ),
                (
                    lead.clone(),
                    "lead".to_owned(),
                    ControlAction::Compact { keep: None }
                ),
                (lead, "reviewer".to_owned(), ControlAction::Restart),
            ]
        );
    }

    /// The other answers of section 6.2, and a hub error is the tool error
    /// with its text.
    #[tokio::test]
    async fn the_answers_and_the_errors_of_the_hub_reach_the_moderator() {
        let fixture = Fixture::with_moderator().await;
        let (hub, rx) = hub();
        let _seen = answer_control(rx, |action| match action {
            ControlAction::StopTurn => Ok(ControlStatus::NotRunning),
            ControlAction::Compact { .. } => Ok(ControlStatus::AlreadyQueued),
            ControlAction::Restart => Err(HubError::RoomControlLimit),
        });
        let moderator = fixture.member_ref(fixture.moderator.as_ref().unwrap());
        let call = |tool: &'static str| {
            call(
                &hub,
                &fixture.store,
                &fixture.tokens,
                &moderator,
                tool,
                json!({"member": "impl"}),
            )
        };
        assert_eq!(call(STOP_TURN).await.unwrap()["status"], "not_running");
        assert_eq!(call(COMPACT).await.unwrap()["status"], "already_queued");
        assert_eq!(
            call(RESTART).await.unwrap_err().message,
            HubError::RoomControlLimit.to_string()
        );
    }

    /// The updater (`docs/design-updater.md`, section 7.1): during the hold
    /// on new work the hub refuses `compact` and `restart` with
    /// `AppUpdating`, and the moderator gets the tool error with the one
    /// text of the hold. `stop_turn` still works.
    #[tokio::test]
    async fn the_hold_on_new_work_reaches_the_moderator_as_a_tool_error() {
        let fixture = Fixture::with_moderator().await;
        let (hub, rx) = hub();
        let _seen = answer_control(rx, |action| match action {
            ControlAction::StopTurn => Ok(ControlStatus::Asked),
            ControlAction::Compact { .. } | ControlAction::Restart => Err(HubError::AppUpdating),
        });
        let moderator = fixture.member_ref(fixture.moderator.as_ref().unwrap());
        let call = |tool: &'static str| {
            call(
                &hub,
                &fixture.store,
                &fixture.tokens,
                &moderator,
                tool,
                json!({"member": "impl"}),
            )
        };
        assert_eq!(call(STOP_TURN).await.unwrap()["status"], "asked");
        for tool in [COMPACT, RESTART] {
            assert_eq!(
                call(tool).await.unwrap_err().message,
                crate::hub::UPDATE_HOLD_TEXT,
                "{tool}"
            );
        }
    }

    /// The bus checks the arguments before the hub: a keep text over 4096
    /// bytes, a refused character, a field of another tool, a missing or
    /// wrong `member`. No command reaches the hub.
    #[tokio::test]
    async fn the_bus_refuses_bad_arguments_before_the_hub() {
        let fixture = Fixture::with_moderator().await;
        let (hub, mut rx) = hub();
        let moderator = fixture.member_ref(fixture.moderator.as_ref().unwrap());
        let over = "k".repeat(MAX_KEEP_BYTES + 1);
        let cases = [
            (
                COMPACT,
                json!({"member": "impl", "keep": over}),
                "invalid arguments: the keep text has 4097 bytes; the limit is 4096 bytes"
                    .to_owned(),
            ),
            (
                COMPACT,
                json!({"member": "impl", "keep": "a \u{202e}b"}),
                format!(
                    "invalid arguments: {}",
                    crate::hub::validate::check_keep_text("a \u{202e}b").unwrap_err()
                ),
            ),
            (
                COMPACT,
                json!({"member": "impl", "keep": null}),
                "invalid arguments: keep must be a string".to_owned(),
            ),
            (
                STOP_TURN,
                json!({"member": "impl", "keep": "x"}),
                String::new(),
            ),
            (RESTART, json!({}), String::new()),
            (STOP_TURN, json!({"member": 7}), String::new()),
        ];
        for (tool, args, text) in cases {
            let error = call(
                &hub,
                &fixture.store,
                &fixture.tokens,
                &moderator,
                tool,
                args.clone(),
            )
            .await
            .unwrap_err();
            assert!(
                error.message.starts_with("invalid arguments: "),
                "{tool} {args}: {}",
                error.message
            );
            if !text.is_empty() {
                assert_eq!(error.message, text, "{tool} {args}");
            }
        }
        // The refused character is named, and the text does not repeat it.
        let error = call(
            &hub,
            &fixture.store,
            &fixture.tokens,
            &moderator,
            COMPACT,
            json!({"member": "impl", "keep": "x\u{1b}[2J"}),
        )
        .await
        .unwrap_err();
        assert!(error.message.contains("U+001B"), "{}", error.message);
        assert!(!error.message.contains('\u{1b}'), "{}", error.message);
        assert!(rx.try_recv().is_err(), "no call reached the hub");
    }

    /// A keep text of exactly 4096 bytes of multi-byte characters passes,
    /// and a keep text with no visible character is no keep text.
    #[tokio::test]
    async fn the_limit_counts_bytes_and_an_empty_keep_text_is_none() {
        let fixture = Fixture::with_moderator().await;
        let (hub, rx) = hub();
        let seen = answer_control(rx, |_| Ok(ControlStatus::Queued));
        let moderator = fixture.member_ref(fixture.moderator.as_ref().unwrap());
        let wide = "\u{e9}".repeat(MAX_KEEP_BYTES / 2);
        assert_eq!(wide.len(), MAX_KEEP_BYTES);
        for keep in [wide.as_str(), " \n\t", "\u{200b}\u{200b}"] {
            call(
                &hub,
                &fixture.store,
                &fixture.tokens,
                &moderator,
                COMPACT,
                json!({"member": "impl", "keep": keep}),
            )
            .await
            .unwrap();
        }
        let actions: Vec<_> = seen
            .lock()
            .unwrap()
            .iter()
            .map(|(_, _, action)| action.clone())
            .collect();
        assert_eq!(
            actions,
            vec![
                ControlAction::Compact { keep: Some(wide) },
                ControlAction::Compact { keep: None },
                ControlAction::Compact { keep: None },
            ]
        );
    }

    /// An agent that is not the moderator gets `NotModerator`, and no
    /// command reaches the hub (`tools::call`, section 6.3, step 1).
    #[tokio::test]
    async fn an_agent_that_is_not_the_moderator_gets_not_moderator() {
        let fixture = Fixture::with_moderator().await;
        let (hub, mut rx) = hub();
        let agent = fixture.member_ref(&fixture.implementer);
        for tool in [STOP_TURN, COMPACT, RESTART] {
            let error = call(
                &hub,
                &fixture.store,
                &fixture.tokens,
                &agent,
                tool,
                json!({"member": "reviewer"}),
            )
            .await
            .unwrap_err();
            assert_eq!(error.message, HubError::NotModerator.to_string(), "{tool}");
        }
        assert!(rx.try_recv().is_err(), "no call reached the hub");
        assert_eq!(ControlKind::StopTurn.as_str(), STOP_TURN);
    }
}

//! The routing decision of the hub: rules 2 to 5 of PRD 7.2, and the depth
//! of PRD 7.1, as pure functions with no store and no channel
//! (`docs/design.md`, section 4.1, steps 2 and 3; `docs/design-m2.md`,
//! section 5.3).
//!
//! The hub actor is the only caller. It calls
//! [`super::validate::validate_draft`] first. That function applies rule 1 (a
//! closed room rejects the send), resolves the names of `to`, and permits
//! `all` only from the human and an active moderator, so that [`route`] gets
//! only a [`CheckedDraft`]. The actor reads the facts of the room that the
//! rules need: the active moderator. The depth cap of PRD 7.5 applies after
//! the routing ([`cap_applies`]).

use crate::model::{Member, MemberId, MemberKind, Message, MessageKind, RoutingState, WaitReason};
use crate::store::NewMessage;

use super::HubError;
use super::validate::CheckedDraft;

/// The routing of one message: who gets a delivery, and the routing state of
/// the message row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Routing {
    /// One delivery for each of these members, in this order. Never the
    /// sender, never the human, no duplicate. For rule 4 it holds only the
    /// moderator, and the store marks the delivery `needs_routing`.
    pub recipients: Vec<MemberId>,
    pub routing_state: RoutingState,
}

/// Applies the routing rules of PRD 7.2 to a checked draft. The first rule
/// that matches wins (`docs/design-m2.md`, section 5.3).
///
/// - Rule 1 (closed room) is a reject of [`super::validate::validate_draft`].
/// - Rule 2: the kind `fyi`, or a message of the moderator with an empty
///   `to`, is stored only: no recipient, `stored_only`. So the moderator
///   never gets its own message as `needs_routing`.
/// - Rule 3: a `to` with a member gives one recipient for each named agent,
///   and the state `addressed`. The human is a valid name but gets no
///   delivery: the human reads the room log and has no turn.
/// - Rule 4: an empty `to` in a room with an active moderator gives one
///   recipient, the moderator, and the state `needs_routing`. This applies
///   to the human too.
/// - Rule 5: an empty `to` in a room with no active moderator gives no
///   recipient and the state `needs_human`. The human must name a recipient.
///
/// `to` is empty also when the sender named only itself, because the sender's
/// own name is ignored. `moderator` is the active moderator of the room.
///
/// M5 (`docs/design-m5.md`, sections 4.1 and 9.5): `gate` is the switch of
/// the gate. Issue 1.1 adds the rules of section 4.1 for `gate: true`. Until
/// then the function ignores it and applies the rules of M2.
///
/// # Errors
///
/// [`HubError::NoRecipient`]: the human sent a `to` with no member and a kind
/// that is not `fyi`, in a room with no moderator.
pub fn route(
    draft: &CheckedDraft,
    moderator: Option<&MemberId>,
    gate: bool,
) -> Result<Routing, HubError> {
    let _ = gate;
    let addressees = draft
        .addressees()
        .iter()
        .map(|member| (&member.id, member.kind));
    apply_rules(
        draft.kind(),
        draft.from(),
        draft.from_kind(),
        addressees,
        moderator,
    )
}

/// The routing of a stored message again, for Continue
/// (`docs/design-m2.md`, section 5.5): rules 2 to 5 with the roster of now.
/// A member of the stored `to` that is removed now gets no delivery. The
/// stored `to` does not change.
///
/// # Errors
///
/// [`HubError::NoRecipient`]: as [`route`].
pub fn route_again(
    message: &Message,
    sender: &Member,
    roster: &[Member],
    moderator: Option<&MemberId>,
) -> Result<Routing, HubError> {
    let addressees = message.to.iter().filter_map(|id| {
        roster
            .iter()
            .find(|member| {
                member.id == *id && member.removed_at.is_none() && member.id != sender.id
            })
            .map(|member| (&member.id, member.kind))
    });
    let routing = apply_rules(message.kind, &sender.id, sender.kind, addressees, moderator)?;
    // The stored `to` named members, but each one is removed now: the
    // message keeps the state of rule 3 with no delivery.
    if routing.routing_state != RoutingState::Addressed && !message.to.is_empty() {
        return Ok(Routing {
            recipients: Vec::new(),
            routing_state: RoutingState::Addressed,
        });
    }
    Ok(routing)
}

/// M5 (`docs/design-m5.md`, section 5.1, step 6): the `waiting` value of the
/// receipt of a post, from its routing and the stored row of the active
/// moderator. Pure. `moderator` (rule 6, with the moderator in `error`,
/// `held` or `stopped`: `moderator_unavailable`), or `no_moderator` (rule 7).
/// `None` for a message that does not wait. The hub calls it only with the
/// gate switch on.
///
/// Stub until issue 1.1: `None`.
pub fn wait_reason(routing: &Routing, moderator: Option<&Member>) -> Option<WaitReason> {
    let _ = (routing, moderator);
    None
}

/// The moderator of a room: its active agent with `is_moderator`
/// (`docs/design-m2.md`, section 5.3). A room has at most one (section 5.7).
pub fn moderator_of(roster: &[Member]) -> Option<&Member> {
    roster.iter().find(|member| {
        member.is_moderator && member.removed_at.is_none() && member.kind == MemberKind::Agent
    })
}

/// `true` when the depth cap applies to a message with this routing: after
/// rules 3 and 4, and only with a delivery (`docs/design-m2.md`, section
/// 5.3). A message of rule 2 or rule 5, and a message of rule 3 to the human
/// only, starts no turn, so the cap does not hold it.
pub fn cap_applies(routing: &Routing) -> bool {
    !routing.recipients.is_empty()
        && matches!(
            routing.routing_state,
            RoutingState::Addressed | RoutingState::NeedsRouting
        )
}

/// The rules 2 to 5 for a sender and the resolved members of its `to`.
fn apply_rules<'a>(
    kind: MessageKind,
    from: &MemberId,
    from_kind: MemberKind,
    addressees: impl Iterator<Item = (&'a MemberId, MemberKind)>,
    moderator: Option<&MemberId>,
) -> Result<Routing, HubError> {
    // `validate_draft` already removed the sender from `to`. The second
    // test of the sender is a guard: a sender never receives its own
    // message (PRD 7.2), also if a later change of the check forgets it.
    let addressees: Vec<(&MemberId, MemberKind)> =
        addressees.filter(|(id, _)| *id != from).collect();
    let stored_only = Routing {
        recipients: Vec::new(),
        routing_state: RoutingState::StoredOnly,
    };
    // Rule 2.
    if kind == MessageKind::Fyi {
        return Ok(stored_only);
    }
    let from_moderator = moderator.is_some_and(|moderator| moderator == from);
    if addressees.is_empty() && from_moderator {
        return Ok(stored_only);
    }
    // Rule 3.
    if !addressees.is_empty() {
        let mut recipients: Vec<MemberId> = Vec::with_capacity(addressees.len());
        for (id, member_kind) in addressees {
            if member_kind != MemberKind::Human && !recipients.contains(id) {
                recipients.push(id.clone());
            }
        }
        return Ok(Routing {
            recipients,
            routing_state: RoutingState::Addressed,
        });
    }
    // Rule 4.
    if let Some(moderator) = moderator {
        return Ok(Routing {
            recipients: vec![moderator.clone()],
            routing_state: RoutingState::NeedsRouting,
        });
    }
    // Rule 5.
    match from_kind {
        MemberKind::Human => Err(HubError::NoRecipient),
        MemberKind::Agent | MemberKind::External => Ok(Routing {
            recipients: Vec::new(),
            routing_state: RoutingState::NeedsHuman,
        }),
    }
}

/// The depth of a new message (PRD 7.1; `docs/design.md`, section 4.1,
/// step 3).
///
/// 0 for the human. For an agent: 1 plus the highest depth of the messages
/// that are the input of its running turn, and 1 with no input message (for
/// example its first turn). The result does not overflow: it stays at
/// `u32::MAX`.
pub fn depth(sender: &Member, depths_of_input_messages: &[u32]) -> u32 {
    match sender.kind {
        MemberKind::Human => 0,
        MemberKind::Agent | MemberKind::External => depths_of_input_messages
            .iter()
            .copied()
            .max()
            .unwrap_or(0)
            .saturating_add(1),
    }
}

impl CheckedDraft {
    /// The message row to append, from this draft, its routing and its
    /// depth. It leaves `sent_in_turn` empty (`docs/design.md`, section 4.1,
    /// step 3). M4: it keeps `urgent` of the draft (`docs/design-m4.md`,
    /// section 7.4). An urgent message is routed as each message: rule 3,
    /// because it always names a recipient.
    pub fn into_new_message(self, routing: &Routing, depth: u32) -> NewMessage {
        NewMessage {
            room_id: self.room().clone(),
            from: self.from().clone(),
            to: self.to(),
            kind: self.kind(),
            reply_to: self.reply_to(),
            depth,
            urgent: self.urgent(),
            routing_state: routing.routing_state,
            sent_in_turn: None,
            body: self.into_body(),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use proptest::prelude::*;

    use super::super::validate::{fixtures::*, validate_draft};
    use super::*;
    use crate::model::{ALL_MEMBERS, MessageDraft};

    /// Checks and routes a draft from `sender` in the room of `roster()`,
    /// which has no moderator.
    fn send(sender: &str, draft: &MessageDraft) -> Result<(CheckedDraft, Routing), HubError> {
        let roster = roster();
        let checked = validate_draft(draft, &room(10), &named(&roster, sender), &roster)?;
        let routing = route(&checked, None, false)?;
        Ok((checked, routing))
    }

    /// The roster of `roster()`, with `lead` as its moderator.
    fn moderated_roster() -> Vec<Member> {
        let mut lead = agent("lead");
        lead.is_moderator = true;
        let mut roster = roster();
        roster.insert(0, lead);
        roster
    }

    /// Checks and routes a draft from `sender` in a room whose moderator is
    /// `lead`.
    fn send_moderated(
        sender: &str,
        draft: &MessageDraft,
    ) -> Result<(CheckedDraft, Routing), HubError> {
        let roster = moderated_roster();
        let checked = validate_draft(draft, &room(10), &named(&roster, sender), &roster)?;
        let routing = route(&checked, Some(&id("lead")), false)?;
        Ok((checked, routing))
    }

    fn ids(names: &[&str]) -> Vec<MemberId> {
        names.iter().map(|name| id(name)).collect()
    }

    // ----- rule 2 -----

    #[test]
    fn rule_2_an_fyi_is_stored_only_with_no_recipient() {
        for sender in ["impl", "human"] {
            let (checked, routing) = send(
                sender,
                &draft_of_kind(&["reviewer", "tester"], MessageKind::Fyi),
            )
            .unwrap();
            assert_eq!(
                routing,
                Routing {
                    recipients: Vec::new(),
                    routing_state: RoutingState::StoredOnly
                }
            );
            // The message keeps the names that the sender wrote.
            assert_eq!(checked.to(), ids(&["reviewer", "tester"]));
        }
    }

    #[test]
    fn rule_2_an_fyi_with_an_empty_to_is_stored_only_also_from_the_human() {
        for sender in ["impl", "human"] {
            let (_, routing) = send(sender, &draft_of_kind(&[], MessageKind::Fyi)).unwrap();
            assert_eq!(routing.routing_state, RoutingState::StoredOnly);
            assert!(routing.recipients.is_empty());
        }
    }

    #[test]
    fn rule_2_an_fyi_to_all_from_the_human_is_stored_only() {
        let (checked, routing) =
            send("human", &draft_of_kind(&[ALL_MEMBERS], MessageKind::Fyi)).unwrap();
        assert_eq!(routing.routing_state, RoutingState::StoredOnly);
        assert!(routing.recipients.is_empty());
        assert_eq!(checked.to(), ids(&["impl", "reviewer", "tester"]));
    }

    // ----- rule 3 -----

    #[test]
    fn rule_3_one_recipient_for_each_named_member_in_the_state_addressed() {
        let (checked, routing) = send("impl", &draft(&["tester", "reviewer"], "review")).unwrap();
        assert_eq!(
            routing,
            Routing {
                recipients: ids(&["tester", "reviewer"]),
                routing_state: RoutingState::Addressed
            }
        );
        assert_eq!(checked.to(), ids(&["tester", "reviewer"]));
    }

    #[test]
    fn rule_3_each_kind_except_fyi_is_addressed() {
        for kind in [
            MessageKind::Message,
            MessageKind::Task,
            MessageKind::Result,
            MessageKind::Question,
        ] {
            let (_, routing) = send("impl", &draft_of_kind(&["reviewer"], kind)).unwrap();
            assert_eq!(routing.routing_state, RoutingState::Addressed, "{kind}");
            assert_eq!(routing.recipients, ids(&["reviewer"]));
        }
    }

    #[test]
    fn rule_3_all_from_the_human_expands_to_each_agent_except_the_sender() {
        let (checked, routing) = send("human", &draft(&[ALL_MEMBERS], "start")).unwrap();
        assert_eq!(routing.recipients, ids(&["impl", "reviewer", "tester"]));
        assert_eq!(routing.routing_state, RoutingState::Addressed);
        assert_eq!(checked.to(), ids(&["impl", "reviewer", "tester"]));
    }

    #[test]
    fn rule_3_all_expands_to_the_active_agents_only() {
        let mut roster = roster();
        roster[1].removed_at = Some(3);
        let checked = validate_draft(
            &draft(&["@all"], "start"),
            &room(10),
            &named(&roster, "human"),
            &roster,
        )
        .unwrap();
        assert_eq!(
            route(&checked, None, false).unwrap().recipients,
            ids(&["impl", "tester"])
        );
    }

    #[test]
    fn rule_3_all_from_an_agent_is_rejected() {
        let error = send("impl", &draft(&[ALL_MEMBERS], "hi")).unwrap_err();
        assert!(matches!(error, HubError::AllNotAllowed));
        let error = send("impl", &draft(&["reviewer", "@all"], "hi")).unwrap_err();
        assert!(matches!(error, HubError::AllNotAllowed));
    }

    #[test]
    fn rule_3_all_and_a_name_give_each_agent_one_time() {
        let (_, routing) = send("human", &draft(&["tester", ALL_MEMBERS, "impl"], "go")).unwrap();
        assert_eq!(routing.recipients, ids(&["tester", "impl", "reviewer"]));
    }

    #[test]
    fn rule_3_a_leading_at_sign_on_a_name_is_ignored() {
        let (_, routing) = send("impl", &draft(&["@reviewer", "tester"], "hi")).unwrap();
        assert_eq!(routing.recipients, ids(&["reviewer", "tester"]));
    }

    #[test]
    fn rule_3_a_sender_never_receives_its_own_message() {
        let (checked, routing) = send("impl", &draft(&["impl", "reviewer"], "hi")).unwrap();
        assert_eq!(routing.recipients, ids(&["reviewer"]));
        assert_eq!(checked.to(), ids(&["reviewer"]));

        let (_, routing) = send("impl", &draft(&["@impl", "reviewer", "impl"], "hi")).unwrap();
        assert_eq!(routing.recipients, ids(&["reviewer"]));
    }

    #[test]
    fn rule_3_a_name_two_times_gives_one_recipient() {
        let (checked, routing) =
            send("impl", &draft(&["reviewer", "@reviewer", "reviewer"], "hi")).unwrap();
        assert_eq!(routing.recipients, ids(&["reviewer"]));
        assert_eq!(checked.to(), ids(&["reviewer"]));
    }

    #[test]
    fn rule_3_a_removed_member_is_unknown() {
        let mut roster = roster();
        roster[2].removed_at = Some(4);
        let error = validate_draft(
            &draft(&["reviewer", "tester"], "hi"),
            &room(10),
            &named(&roster, "impl"),
            &roster,
        )
        .unwrap_err();
        assert_eq!(
            error.to_string(),
            "unknown member \"tester\"; members are: impl, reviewer, human"
        );
    }

    #[test]
    fn rule_3_an_unknown_name_rejects_the_send_and_lists_the_member_names() {
        let error = send("impl", &draft(&["reviewer", "reviwer"], "hi")).unwrap_err();
        assert_eq!(
            error.to_string(),
            "unknown member \"reviwer\"; members are: impl, reviewer, tester, human"
        );
    }

    #[test]
    fn rule_3_a_message_to_the_human_is_addressed_with_no_delivery() {
        let (checked, routing) = send("impl", &draft(&["human"], "a question")).unwrap();
        assert_eq!(routing.routing_state, RoutingState::Addressed);
        assert!(routing.recipients.is_empty());
        assert_eq!(checked.to(), ids(&["human"]));

        let (checked, routing) = send("impl", &draft(&["@human", "reviewer"], "hi")).unwrap();
        assert_eq!(routing.recipients, ids(&["reviewer"]));
        assert_eq!(checked.to(), ids(&["human", "reviewer"]));
    }

    #[test]
    fn rule_3_to_human_says_that_the_human_got_the_message() {
        let (checked, routing) = send("impl", &draft(&["human"], "a question")).unwrap();
        assert!(checked.to_human());
        assert!(routing.recipients.is_empty());

        let (checked, _) = send("impl", &draft(&["@human", "reviewer"], "hi")).unwrap();
        assert!(checked.to_human());

        let (checked, _) = send("impl", &draft_of_kind(&["human"], MessageKind::Fyi)).unwrap();
        assert!(checked.to_human());

        for (sender, to) in [
            ("impl", &["reviewer"][..]),
            ("impl", &[][..]),
            ("human", &["all"][..]),
        ] {
            let (checked, _) = send(sender, &draft(to, "hi")).unwrap();
            assert!(!checked.to_human(), "{sender} to {to:?}");
        }
    }

    #[test]
    fn the_kind_system_from_the_human_is_rejected() {
        let error = send("human", &draft_of_kind(&["impl"], MessageKind::System)).unwrap_err();
        assert!(matches!(
            error,
            HubError::KindNotAllowed(MessageKind::System)
        ));
    }

    // ----- empty `to`: rules 4 and 5 -----

    #[test]
    fn rule_5_an_empty_to_from_an_agent_with_no_moderator_needs_the_human() {
        let (checked, routing) = send("impl", &draft(&[], "who can review this?")).unwrap();
        assert_eq!(
            routing,
            Routing {
                recipients: Vec::new(),
                routing_state: RoutingState::NeedsHuman
            }
        );
        assert!(checked.to().is_empty());
    }

    #[test]
    fn rule_5_a_to_with_only_the_sender_needs_the_human() {
        let (_, routing) = send("impl", &draft(&["impl", "@impl"], "note to self")).unwrap();
        assert_eq!(routing.routing_state, RoutingState::NeedsHuman);
        assert!(routing.recipients.is_empty());
    }

    #[test]
    fn no_rule_gives_needs_routing_with_no_moderator() {
        for sender in ["impl", "reviewer", "tester"] {
            for kind in MessageKind::ALL.iter().copied() {
                if let Ok((_, routing)) = send(sender, &draft_of_kind(&[], kind)) {
                    assert_ne!(routing.routing_state, RoutingState::NeedsRouting, "{kind}");
                }
            }
        }
    }

    #[test]
    fn rule_4_an_empty_to_goes_to_the_moderator_as_needs_routing() {
        for sender in ["impl", "human"] {
            let (checked, routing) = send_moderated(sender, &draft(&[], "who can?")).unwrap();
            assert_eq!(
                routing,
                Routing {
                    recipients: ids(&["lead"]),
                    routing_state: RoutingState::NeedsRouting
                },
                "{sender}"
            );
            // The moderator is a recipient, not a name of `to`.
            assert!(checked.to().is_empty());
        }
        let (_, routing) = send_moderated("impl", &draft(&["@impl"], "me")).unwrap();
        assert_eq!(routing.recipients, ids(&["lead"]));
    }

    #[test]
    fn rule_2_the_moderator_with_an_empty_to_is_stored_only() {
        for to in [&[][..], &["lead"][..], &["@lead", "lead"][..]] {
            let (_, routing) = send_moderated("lead", &draft(to, "a note")).unwrap();
            assert_eq!(
                routing,
                Routing {
                    recipients: Vec::new(),
                    routing_state: RoutingState::StoredOnly
                },
                "{to:?}"
            );
        }
    }

    #[test]
    fn rule_3_the_moderator_addresses_named_members_and_never_itself() {
        let (_, routing) = send_moderated("lead", &draft(&["lead", "impl"], "go")).unwrap();
        assert_eq!(routing.recipients, ids(&["impl"]));
        assert_eq!(routing.routing_state, RoutingState::Addressed);
        // An agent can name the moderator: rule 3, no routing label.
        let (_, routing) = send_moderated("impl", &draft(&["lead"], "a question")).unwrap();
        assert_eq!(routing.recipients, ids(&["lead"]));
        assert_eq!(routing.routing_state, RoutingState::Addressed);
    }

    #[test]
    fn all_from_the_moderator_expands_to_each_agent_but_the_moderator() {
        let (checked, routing) = send_moderated("lead", &draft(&[ALL_MEMBERS], "plan")).unwrap();
        assert_eq!(routing.recipients, ids(&["impl", "reviewer", "tester"]));
        assert_eq!(routing.routing_state, RoutingState::Addressed);
        assert_eq!(checked.to(), ids(&["impl", "reviewer", "tester"]));
        // From the human, `all` holds the moderator.
        let (_, routing) = send_moderated("human", &draft(&[ALL_MEMBERS], "go")).unwrap();
        assert_eq!(
            routing.recipients,
            ids(&["lead", "impl", "reviewer", "tester"])
        );
    }

    #[test]
    fn all_from_another_agent_of_a_moderated_room_is_rejected_with_the_new_text() {
        let error = send_moderated("impl", &draft(&[ALL_MEMBERS], "hi")).unwrap_err();
        assert!(matches!(error, HubError::AllNotAllowed));
        assert_eq!(
            error.to_string(),
            "only the human and the moderator can send to all; name the members"
        );
    }

    #[test]
    fn a_removed_moderator_sends_nothing_and_its_room_uses_rule_5() {
        let mut roster = moderated_roster();
        roster[0].removed_at = Some(9);
        let error = validate_draft(
            &draft(&[ALL_MEMBERS], "x"),
            &room(1),
            &named(&roster, "lead"),
            &roster,
        )
        .unwrap_err();
        assert!(matches!(error, HubError::MemberNotFound(_)));
        // The actor gives no moderator for a room whose moderator is removed.
        let checked =
            validate_draft(&draft(&[], "x"), &room(1), &named(&roster, "impl"), &roster).unwrap();
        assert_eq!(
            route(&checked, None, false).unwrap().routing_state,
            RoutingState::NeedsHuman
        );
    }

    #[test]
    fn the_cap_applies_after_rules_3_and_4_only() {
        let routing = |state| Routing {
            recipients: vec![id("reviewer")],
            routing_state: state,
        };
        assert!(cap_applies(&routing(RoutingState::Addressed)));
        assert!(cap_applies(&routing(RoutingState::NeedsRouting)));
        assert!(!cap_applies(&routing(RoutingState::StoredOnly)));
        assert!(!cap_applies(&routing(RoutingState::NeedsHuman)));
        // Rule 3 to the human only: no delivery, so no cap.
        let to_human = Routing {
            recipients: Vec::new(),
            routing_state: RoutingState::Addressed,
        };
        assert!(!cap_applies(&to_human));
    }

    // ----- Continue: the routing again -----

    fn stored(from: &str, to: &[&str], kind: MessageKind) -> Message {
        Message {
            room_id: crate::model::RoomId::from(ROOM),
            seq: 4,
            from: id(from),
            to: ids(to),
            kind,
            body: "b".into(),
            reply_to: None,
            depth: 13,
            urgent: false,
            routing_state: RoutingState::Capped,
            sent_in_turn: None,
            created_at: 0,
        }
    }

    #[test]
    fn route_again_uses_rules_2_to_5_with_the_roster_of_now() {
        let roster = moderated_roster();
        let lead = Some(id("lead"));
        let again = |message: &Message, moderator: Option<&MemberId>| {
            let sender = named(
                &roster,
                &roster.iter().find(|m| m.id == message.from).unwrap().name,
            );
            route_again(message, &sender, &roster, moderator).unwrap()
        };
        let addressed = stored("impl", &["reviewer", "human"], MessageKind::Message);
        assert_eq!(
            again(&addressed, lead.as_ref()),
            Routing {
                recipients: ids(&["reviewer"]),
                routing_state: RoutingState::Addressed
            }
        );
        let empty = stored("impl", &[], MessageKind::Message);
        assert_eq!(
            again(&empty, lead.as_ref()),
            Routing {
                recipients: ids(&["lead"]),
                routing_state: RoutingState::NeedsRouting
            }
        );
        assert_eq!(again(&empty, None).routing_state, RoutingState::NeedsHuman);
        let from_lead = stored("lead", &[], MessageKind::Message);
        assert_eq!(
            again(&from_lead, lead.as_ref()).routing_state,
            RoutingState::StoredOnly
        );
    }

    #[test]
    fn route_again_gives_no_delivery_to_a_member_that_is_removed_now() {
        let mut roster = moderated_roster();
        roster[2].removed_at = Some(3); // reviewer
        let message = stored("impl", &["reviewer"], MessageKind::Task);
        let sender = named(&roster, "impl");
        assert_eq!(
            route_again(&message, &sender, &roster, Some(&id("lead"))).unwrap(),
            Routing {
                recipients: Vec::new(),
                routing_state: RoutingState::Addressed
            }
        );
        let message = stored("impl", &["reviewer", "tester"], MessageKind::Task);
        assert_eq!(
            route_again(&message, &sender, &roster, None)
                .unwrap()
                .recipients,
            ids(&["tester"])
        );
    }

    #[test]
    fn an_empty_to_from_the_human_is_rejected_with_no_recipient() {
        for to in [&[][..], &["human"][..], &["@human", "human"][..]] {
            let error = send("human", &draft(to, "hello")).unwrap_err();
            assert!(matches!(error, HubError::NoRecipient), "{to:?}");
            assert_eq!(error.to_string(), "name at least one recipient");
        }
    }

    #[test]
    fn all_from_the_human_with_no_active_agent_is_rejected_with_no_recipient() {
        let mut roster = roster();
        for member in &mut roster {
            if member.kind == MemberKind::Agent {
                member.removed_at = Some(1);
            }
        }
        let checked = validate_draft(
            &draft(&[ALL_MEMBERS], "anyone?"),
            &room(1),
            &named(&roster, "human"),
            &roster,
        )
        .unwrap();
        assert!(matches!(
            route(&checked, None, false),
            Err(HubError::NoRecipient)
        ));
    }

    // ----- depth -----

    #[test]
    fn depth_is_0_for_the_human() {
        assert_eq!(depth(&human(), &[]), 0);
        assert_eq!(depth(&human(), &[4, 11]), 0);
    }

    #[test]
    fn depth_is_1_for_an_agent_with_no_input_message() {
        assert_eq!(depth(&agent("impl"), &[]), 1);
    }

    #[test]
    fn depth_is_1_plus_the_highest_input_depth_for_an_agent() {
        assert_eq!(depth(&agent("impl"), &[0]), 1);
        assert_eq!(depth(&agent("impl"), &[2, 7, 3]), 8);
    }

    #[test]
    fn depth_does_not_overflow() {
        assert_eq!(depth(&agent("impl"), &[u32::MAX]), u32::MAX);
    }

    // ----- the message row -----

    #[test]
    fn the_new_message_takes_from_from_the_sender_and_the_state_from_the_routing() {
        let mut d = draft_of_kind(&["@reviewer", "impl"], MessageKind::Task);
        d.reply_to = Some(9);
        let (checked, routing) = send("impl", &d).unwrap();
        let message = checked.into_new_message(&routing, 3);
        assert_eq!(
            message,
            NewMessage {
                room_id: crate::model::RoomId::from(ROOM),
                from: id("impl"),
                to: ids(&["reviewer"]),
                kind: MessageKind::Task,
                body: "hello".into(),
                reply_to: Some(9),
                depth: 3,
                urgent: false,
                routing_state: RoutingState::Addressed,
                sent_in_turn: None,
            }
        );
    }

    // ----- M4: urgent messages (`docs/design-m4.md`, section 7.4) -----

    fn urgent(to: &[&str]) -> MessageDraft {
        MessageDraft {
            urgent: true,
            ..draft(to, "stop and read this")
        }
    }

    #[test]
    fn an_urgent_message_is_routed_by_rule_3_and_stored_urgent() {
        let (checked, routing) = send_moderated("human", &urgent(&["impl"])).unwrap();
        assert_eq!(
            routing,
            Routing {
                recipients: ids(&["impl"]),
                routing_state: RoutingState::Addressed,
            }
        );
        let message = checked.into_new_message(&routing, 0);
        assert!(message.urgent);
        assert_eq!(message.to, ids(&["impl"]));
    }

    #[test]
    fn an_urgent_message_to_all_reaches_each_agent_and_not_the_human() {
        let (checked, routing) = send_moderated("human", &urgent(&[ALL_MEMBERS])).unwrap();
        assert_eq!(routing.routing_state, RoutingState::Addressed);
        assert_eq!(
            routing.recipients,
            ids(&["lead", "impl", "reviewer", "tester"])
        );
        assert!(checked.into_new_message(&routing, 0).urgent);
    }

    #[test]
    fn a_normal_message_is_not_stored_urgent() {
        let (checked, routing) = send("human", &draft(&["impl"], "b")).unwrap();
        assert!(!checked.into_new_message(&routing, 0).urgent);
    }

    // ----- properties -----

    /// A name of `to`: a member, `all`, an unknown name, each with or without
    /// a leading `@`.
    fn to_name() -> impl Strategy<Value = String> {
        let base = prop_oneof![
            Just("impl".to_owned()),
            Just("reviewer".to_owned()),
            Just("tester".to_owned()),
            Just("human".to_owned()),
            Just(ALL_MEMBERS.to_owned()),
            "[a-z]{1,8}",
        ];
        (base, any::<bool>()).prop_map(|(name, at)| if at { format!("@{name}") } else { name })
    }

    fn kind() -> impl Strategy<Value = MessageKind> {
        proptest::sample::select(MessageKind::ALL)
    }

    proptest! {
        #[test]
        fn the_routing_keeps_its_invariants(
            sender in proptest::sample::select(vec!["impl", "reviewer", "tester", "human"]),
            to in proptest::collection::vec(to_name(), 0..8),
            kind in kind(),
            removed in proptest::collection::vec(any::<bool>(), 3),
        ) {
            let mut roster = roster();
            for (member, removed) in roster.iter_mut().zip(&removed) {
                if *removed && member.name != sender {
                    member.removed_at = Some(1);
                }
            }
            let sender_member = named(&roster, sender);
            let is_human = sender_member.kind == MemberKind::Human;
            let draft = MessageDraft { kind: Some(kind), ..draft(&to.iter().map(String::as_str).collect::<Vec<_>>(), "x") };
            let active = |name: &str| roster.iter().any(|m| m.name == name && m.removed_at.is_none());
            let bare: Vec<&str> = to.iter().map(|n| n.strip_prefix('@').unwrap_or(n)).collect();

            let result = validate_draft(&draft, &room(10), &sender_member, &roster)
                .and_then(|checked| route(&checked, None, false).map(|routing| (checked, routing)));

            // Each reject has its reason in the draft.
            let first_bad = bare.iter().find(|n| {
                if **n == ALL_MEMBERS { !is_human } else { !active(n) }
            });
            // M5: `decision` is refused as `system` is.
            if matches!(kind, MessageKind::System | MessageKind::Decision) {
                prop_assert!(matches!(result, Err(HubError::KindNotAllowed(_))));
                return Ok(());
            }
            match first_bad {
                Some(&ALL_MEMBERS) => {
                    prop_assert!(matches!(result, Err(HubError::AllNotAllowed)));
                    return Ok(());
                }
                Some(name) => {
                    let is_unknown = matches!(&result, Err(HubError::UnknownMember { name: n, .. }) if n == name);
                    prop_assert!(is_unknown, "{:?}", result);
                    return Ok(());
                }
                None => {}
            }
            let expected_to: HashSet<&str> = bare
                .iter()
                .flat_map(|n| {
                    if *n == ALL_MEMBERS {
                        roster
                            .iter()
                            .filter(|m| m.kind == MemberKind::Agent && m.removed_at.is_none())
                            .map(|m| m.name.as_str())
                            .collect::<Vec<_>>()
                    } else {
                        vec![*n]
                    }
                })
                .filter(|n| *n != sender)
                .collect();
            if kind != MessageKind::Fyi && expected_to.is_empty() && is_human {
                prop_assert!(matches!(result, Err(HubError::NoRecipient)));
                return Ok(());
            }
            let (checked, routing) = result.unwrap();
            let to_ids = checked.to();
            let to_set: HashSet<MemberId> = to_ids.iter().cloned().collect();
            prop_assert_eq!(to_set.len(), to_ids.len(), "no duplicate in to");
            prop_assert_eq!(checked.to_human(), to_set.contains(&id("human")));
            let expected_ids: HashSet<MemberId> = expected_to.iter().map(|n| id(n)).collect();
            prop_assert_eq!(&to_set, &expected_ids);

            let recipients: HashSet<MemberId> = routing.recipients.iter().cloned().collect();
            prop_assert_eq!(recipients.len(), routing.recipients.len(), "no duplicate recipient");
            prop_assert!(!recipients.contains(&sender_member.id), "the sender gets no delivery");
            prop_assert!(!recipients.contains(&id("human")), "the human gets no delivery");
            prop_assert!(recipients.is_subset(&to_set));
            if kind == MessageKind::Fyi {
                prop_assert_eq!(routing.routing_state, RoutingState::StoredOnly);
                prop_assert!(recipients.is_empty());
            } else if to_set.is_empty() {
                // Rule 5: the room of `roster()` has no moderator.
                prop_assert_eq!(routing.routing_state, RoutingState::NeedsHuman);
                prop_assert!(recipients.is_empty());
            } else {
                prop_assert_eq!(routing.routing_state, RoutingState::Addressed);
                let mut agents = to_set.clone();
                agents.remove(&id("human"));
                prop_assert_eq!(recipients, agents);
            }
        }

        #[test]
        fn an_agent_message_is_deeper_than_each_input(inputs in proptest::collection::vec(0u32..1000, 0..10)) {
            let d = depth(&agent("impl"), &inputs);
            prop_assert!(d >= 1);
            prop_assert!(inputs.iter().all(|input| d > *input));
            prop_assert_eq!(d, inputs.iter().max().map_or(1, |max| max + 1));
            prop_assert_eq!(depth(&human(), &inputs), 0);
        }
    }
}

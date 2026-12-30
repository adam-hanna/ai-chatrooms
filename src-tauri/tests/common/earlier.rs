//! A room of an earlier version (`docs/design-m5.md`, sections 13.5 to
//! 13.8), for the tests of M5.
//!
//! The hub of M5 refuses a create with no moderator, and it makes the
//! moderator row of section 13.2. A room of an earlier version has rows that
//! the hub of M4 wrote: no moderator, or an agent with `is_moderator` (the
//! moderator of M2) that works in the repository. Such rows come only from a
//! database of an earlier app. This helper writes the same rows with the
//! store API of the hub writer, before the hub starts. The caller then runs
//! `recover` and starts the hub, as the core does at a start on such a
//! database.
//!
//! The rows are those of the M4 hub (`CreateRoom` of `hub/actor.rs` before
//! issue 3.1 of M5): the agents in the order of the spec, then the human. An
//! agent with `worktree` gets the planned worktree path and branch, as the
//! M4 hub gave it; the helper makes no folder. [`earlier_post`] writes a
//! message by the routing rules of M2 (`docs/design-m2.md`, section 5.2).

#![allow(dead_code, reason = "Each test binary uses a part of the helpers.")]

use ai_chatrooms::model::{
    CatchUp, ContextPolicy, ContextRevs, DEFAULT_COMPACT_THRESHOLD, HUMAN_MEMBER_NAME, LaunchEnv,
    Member, MemberId, MemberKind, MemberState, MemberStatus, MessageKind, NewRoom, Room, RoomId,
    RoomState, RoutingState, Seq, UnixMillis,
};
use ai_chatrooms::store::{HubWriter, NewMessage, Store};

/// Writes a running room of an earlier version from `spec` and returns its
/// row. `spec.moderator` must be `None`: the agent with `is_moderator`, if
/// any, is the moderator of M2.
pub async fn earlier_room(writer: &mut HubWriter, spec: NewRoom, now: UnixMillis) -> Room {
    assert!(
        spec.moderator.is_none(),
        "a room of an earlier version has no moderator row of M5"
    );
    let room = Room {
        full_auto: false,
        id: RoomId::new_v7(),
        name: spec.name,
        brief: spec.brief,
        repo_path: Some(spec.repo_path.clone()),
        state: RoomState::Running,
        next_seq: 1,
        created_at: now,
        base_branch: spec.base_branch,
        settings: spec.settings,
        pause_reason: None,
        quiet: false,
        read_seq: 0,
        turns_used: 0,
        roster_rev: 0,
        brief_rev: 0,
        close_proposal: None,
        moderator_turns: 0,
    };
    let seen = ContextRevs::default();
    let mut members: Vec<Member> = spec
        .agents
        .into_iter()
        .map(|agent| {
            let worktree = agent.worktree.then(|| {
                ai_chatrooms::worktree::plan(
                    &spec.repo_path,
                    &room.name,
                    &room.id,
                    &agent.name,
                    room.base_branch.as_deref(),
                )
            });
            let worktree_path = worktree
                .as_ref()
                .map(|plan| plan.path.to_string_lossy().into_owned());
            Member {
                about: String::new(),
                id: MemberId::new_v7(),
                room_id: room.id.clone(),
                name: agent.name,
                kind: MemberKind::Agent,
                role: agent.role,
                is_moderator: agent.is_moderator,
                provider: Some(agent.provider),
                model: agent.model,
                effort: agent.effort,
                prompt: agent.prompt,
                permission_preset: Some(agent.permission_preset),
                launch_env: LaunchEnv::Native,
                cwd: Some(
                    worktree_path
                        .clone()
                        .unwrap_or_else(|| spec.repo_path.clone()),
                ),
                status: MemberStatus::new(MemberState::Starting),
                joined_seq: 0,
                removed_at: None,
                worktree_path,
                branch: worktree.map(|plan| plan.branch),
                catch_up: CatchUp::default(),
                seen,
                context_policy: agent
                    .context_policy
                    .unwrap_or_else(|| ContextPolicy::default_for(agent.is_moderator)),
                compact_threshold: agent.compact_threshold.unwrap_or(DEFAULT_COMPACT_THRESHOLD),
                prompt_rev: 0,
                adopt_session: None,
                replace_count: 0,
                roster_at: 0,
            }
        })
        .collect();
    members.push(Member {
        about: String::new(),
        id: MemberId::new_v7(),
        room_id: room.id.clone(),
        name: HUMAN_MEMBER_NAME.to_owned(),
        kind: MemberKind::Human,
        role: String::new(),
        is_moderator: false,
        provider: None,
        model: None,
        effort: None,
        prompt: String::new(),
        permission_preset: None,
        launch_env: LaunchEnv::Native,
        cwd: None,
        status: MemberStatus::new(MemberState::Idle),
        joined_seq: 0,
        removed_at: None,
        worktree_path: None,
        branch: None,
        catch_up: CatchUp::default(),
        seen,
        context_policy: ContextPolicy::default(),
        compact_threshold: DEFAULT_COMPACT_THRESHOLD,
        prompt_rev: 0,
        adopt_session: None,
        replace_count: 0,
        roster_at: 0,
    });
    writer.create_room(&room, &members).await.unwrap();
    room
}

/// Writes a message of `from` (a member name) to the names of `to` by the
/// routing rules of M2, as the hub of M4 did. A message that names nobody
/// is `stored_only` from the moderator (M2 rule 2), goes to the active agent
/// with `is_moderator` as `needs_routing` (M2 rule 4), or waits for the human
/// with no moderator (M2 rule 5). Each other message is `addressed`, with a
/// delivery to each named agent (M2 rule 3). Returns its `seq`.
///
/// # Panics
///
/// For a post that no earlier version wrote: a message of the human that
/// names nobody in a room with no moderator (M4 refused it with
/// `NoRecipient`), or a name that is not an active member of the room. So a
/// test cannot write rows that no earlier version made (review of PR #419,
/// P3-5).
pub async fn earlier_post(
    writer: &mut HubWriter,
    store: &Store,
    room: &RoomId,
    from: &str,
    to: &[&str],
    body: &str,
) -> Seq {
    let members = store.members(room).await.unwrap();
    let named = |name: &str| {
        members
            .iter()
            .find(|member| member.name == name && member.removed_at.is_none())
            .unwrap()
    };
    let sender = named(from);
    let to: Vec<&Member> = to
        .iter()
        .map(|name| named(name))
        .filter(|member| member.id != sender.id)
        .collect();
    let (routing_state, recipients) = if to.is_empty() {
        let moderator = members.iter().find(|member| {
            member.is_moderator && member.removed_at.is_none() && member.id != sender.id
        });
        match moderator {
            _ if sender.is_moderator => (RoutingState::StoredOnly, Vec::new()),
            Some(moderator) => (RoutingState::NeedsRouting, vec![moderator.id.clone()]),
            None => {
                assert!(
                    sender.kind != MemberKind::Human,
                    "M4 refused a message of the human to nobody with no moderator (NoRecipient)"
                );
                (RoutingState::NeedsHuman, Vec::new())
            }
        }
    } else {
        let agents = to
            .iter()
            .filter(|member| member.kind == MemberKind::Agent)
            .map(|member| member.id.clone())
            .collect();
        (RoutingState::Addressed, agents)
    };
    let draft = NewMessage {
        room_id: room.clone(),
        from: sender.id.clone(),
        to: to.iter().map(|member| member.id.clone()).collect(),
        kind: MessageKind::Message,
        body: body.to_owned(),
        reply_to: None,
        depth: 0,
        urgent: false,
        routing_state,
        sent_in_turn: None,
    };
    writer
        .append_message(&draft, &recipients)
        .await
        .unwrap()
        .seq
}

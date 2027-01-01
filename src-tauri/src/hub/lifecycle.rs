//! The room lifecycle and the members of a room (PRD F2, F7;
//! `docs/design-m2.md`, sections 5.6, 5.7 and 5.9): pause, resume, close,
//! reopen, add and remove a member, the room settings and the read `seq`.
//!
//! Each method is a hook of the dispatch in `actor.rs`
//! (`docs/design-m2.md`, section 5.2), and keeps the rules of that file: it
//! reads the rows that it needs before its write, and after its main commit
//! it does no step that can fail the command. A room event, a status or a
//! message that a command writes after its main commit is a separate write:
//! its failure is logged, and the command still answers with the committed
//! change. The main commit of each command:
//!
//! | Command | Main commit |
//! | --- | --- |
//! | `SetRoomState` | `set_room_state` (Close first clears an open close proposal) |
//! | `UpdateRoom` | `update_room` |
//! | `AddMember` | `add_member` |
//! | `RemoveMember` | `remove_member` |
//! | `MarkRead` | `set_read_seq` |

use std::collections::HashMap;

use super::HubError;
use super::actor::{After, Hub};
use super::members::agent_fields;
use super::validate::{
    check_brief, check_new_member_gate, stored_about, validate_new_member, validate_settings,
};
use crate::events::UiEvent;
use crate::model::{
    CatchUp, CatchUpKind, ContextRevs, LaunchEnv, Member, MemberId, MemberKind, MemberState,
    MemberStatus, MemberView, MessageKind, MessageView, NewMember, PauseReason, Room, RoomAction,
    RoomEventKind, RoomId, RoomPatch, RoomState, RoomSummary, RoutingState, Seq,
};
use crate::store::{NewMessage, StoreError};
use crate::worktree::plan;

/// The body of the `system` message to the moderator for the catch-up
/// `ModeratorSummary` (`docs/design-m2.md`, section 7.4). `{name}` is the
/// name of the new agent.
const SUMMARY_REQUEST: &str = include_str!("../../templates/summary_request.txt");

/// The body of the summary request for the new agent `name`.
pub(super) fn summary_request(name: &str) -> String {
    SUMMARY_REQUEST.trim_end().replace("{name}", name)
}

/// True for an agent that is not removed.
fn is_active_agent(member: &Member) -> bool {
    member.kind == MemberKind::Agent && member.removed_at.is_none()
}

impl Hub {
    /// `UpdateRoom`: a new brief (`brief_rev + 1`, room event
    /// `BriefChanged`) or new settings (room event `SettingsChanged`, a wake
    /// for each active agent, because a higher limit can free held
    /// deliveries). Allowed in `running` and `paused` (`docs/design-m2.md`,
    /// sections 5.5 and 5.6).
    ///
    /// A part that is equal to the current value is no change: it writes
    /// nothing and adds no room event. A brief change starts no turn: each
    /// agent gets the new brief with its next delivery turn (section 7.1).
    pub(super) async fn update_room(
        &mut self,
        room: &RoomId,
        patch: RoomPatch,
    ) -> Result<(RoomSummary, After), HubError> {
        let row = self.room_row(room).await?;
        if !matches!(row.state, RoomState::Running | RoomState::Paused) {
            return Err(HubError::InvalidRoomState { state: row.state });
        }
        if let Some(settings) = &patch.settings {
            validate_settings(settings)?;
        }
        let brief = patch.brief.filter(|brief| *brief != row.brief);
        // M4 (`docs/design-m4.md`, section 13.3): the size limit of a new
        // brief. A stored brief over the limit does not block a change of
        // the settings.
        if let Some(brief) = &brief {
            check_brief(brief).map_err(HubError::InvalidSettings)?;
        }
        let settings = patch.settings.filter(|settings| *settings != row.settings);
        let timeout_changed = settings.as_ref().is_some_and(|settings| {
            settings.routing_timeout_secs != row.settings.routing_timeout_secs
        });
        let members = self.store.members(room).await?;
        let needs_human = self.store.needs_human_count(room).await?;
        if brief.is_none() && settings.is_none() {
            let summary = self.summary(&row, &members, needs_human).await;
            return Ok((summary, After::default()));
        }

        let updated = self
            .writer
            .update_room(room, brief.as_deref(), settings.as_ref())
            .await?;
        tracing::info!(
            room = %room,
            brief = brief.is_some(),
            settings = settings.is_some(),
            "the hub changed the room settings"
        );

        // After the commit: no step that can fail the command.
        let mut after = After::default();
        if brief.is_some() {
            self.logged_room_event(room, RoomEventKind::BriefChanged, &mut after)
                .await;
        }
        if settings.is_some() {
            self.logged_room_event(room, RoomEventKind::SettingsChanged, &mut after)
                .await;
            after.wakes = members
                .iter()
                .filter(|member| is_active_agent(member))
                .map(|member| member.id.clone())
                .collect();
        }
        // A new timeout applies at once to each message that waits, from the
        // same start (`docs/design-m2.md`, section 5.4).
        if timeout_changed && let Err(error) = self.rearm_room(&updated).await {
            tracing::warn!(room = %room, %error, "cannot apply the new routing timeout; the old deadlines stay");
        }
        let summary = self.summary(&updated, &members, needs_human).await;
        let summary = self.changed(summary, &mut after).await;
        Ok((summary, after))
    }

    /// `SetRoomFullAuto` (issue #500; `docs/design-m3.md`, section 19.3):
    /// the room switch "Full auto for every agent". Allowed in `running` and
    /// `paused`, as `UpdateRoom`.
    ///
    /// The hub compares `expected` with the stored value first: when they
    /// differ, it writes nothing and gives [`HubError::Changed`]. A value
    /// equal to the stored value is no change. After the commit: the room
    /// event `FullAutoSwitched`, `RoomChanged`, then `member_edited` for each
    /// active agent that is not the moderator. The actor of each agent reads
    /// the room and the member row again, and the new effective preset
    /// applies as an Edit of the preset (section 10.1): at the next step to
    /// `idle`, so a running turn and a request that waits in the tray keep
    /// the preset of their start.
    pub(super) async fn set_room_full_auto(
        &mut self,
        room: &RoomId,
        on: bool,
        expected: bool,
    ) -> Result<(RoomSummary, After), HubError> {
        let row = self.room_row(room).await?;
        if !matches!(row.state, RoomState::Running | RoomState::Paused) {
            return Err(HubError::InvalidRoomState { state: row.state });
        }
        if row.full_auto != expected {
            return Err(HubError::Changed);
        }
        let members = self.store.members(room).await?;
        let needs_human = self.store.needs_human_count(room).await?;
        if row.full_auto == on {
            let summary = self.summary(&row, &members, needs_human).await;
            return Ok((summary, After::default()));
        }

        // The active agents that the switch changes: not the moderator.
        let agents: Vec<MemberId> = members
            .iter()
            .filter(|member| is_active_agent(member) && !member.is_moderator)
            .map(|member| member.id.clone())
            .collect();
        let kind = RoomEventKind::FullAutoSwitched {
            on,
            members: agents.clone(),
        };
        // The switch and its room event are one transaction.
        let (updated, event) = self
            .writer
            .set_room_full_auto(room, on, &kind, self.clock.now())
            .await?;
        tracing::info!(room = %room, on, "the hub changed the room switch Full auto");

        // After the commit: no step that can fail the command.
        let mut after = After::default();
        after
            .events
            .push(UiEvent::RoomEvent(crate::model::RoomEventView::from_event(
                &event,
            )));
        let summary = self.summary(&updated, &members, needs_human).await;
        let summary = self.changed(summary, &mut after).await;
        // The events first, then the signals, then the answer (as
        // `EditMember`).
        self.apply(after);
        for agent in agents {
            self.link.member_edited(agent);
        }
        Ok((summary, After::default()))
    }

    /// `SetRoomState`: the table of `docs/design-m2.md`, section 5.6.
    ///
    /// | Action | From | Signals |
    /// | --- | --- | --- |
    /// | `Pause` | `running` | none: running turns finish, later claims hold |
    /// | `Resume` | `paused` | `wake` for each active agent |
    /// | `Close` | `running`, `paused` | `stop_member(m, false)` for each active agent |
    /// | `Reopen` | `closed` | status `starting` and `member_added(m)` for each active agent |
    ///
    /// `Resume` is refused while the turn budget is used. `Close` clears an
    /// open close proposal, and drops the deadlines and the slot waiters of
    /// the room. `Reopen` adds the deadlines of the room again.
    ///
    /// The updater (`docs/design-updater.md`, section 7.1): during the hold
    /// on new work, `Resume` and `Reopen` are refused (`AppUpdating`), first:
    /// they start the agents of the room. `Pause` and `Close` stop work and
    /// stay permitted.
    pub(super) async fn set_room_state(
        &mut self,
        room: &RoomId,
        action: RoomAction,
    ) -> Result<(RoomSummary, After), HubError> {
        if matches!(action, RoomAction::Resume | RoomAction::Reopen) {
            self.refuse_during_hold("set_room_state")?;
        }
        let row = self.room_row(room).await?;
        let (from_ok, state, reason, kind) = match action {
            RoomAction::Pause => (
                row.state == RoomState::Running,
                RoomState::Paused,
                Some(PauseReason::Human),
                RoomEventKind::Paused {
                    reason: PauseReason::Human,
                },
            ),
            RoomAction::Resume => (
                row.state == RoomState::Paused,
                RoomState::Running,
                None,
                RoomEventKind::Resumed,
            ),
            RoomAction::Close => (
                matches!(row.state, RoomState::Running | RoomState::Paused),
                RoomState::Closed,
                None,
                RoomEventKind::Closed,
            ),
            RoomAction::Reopen => (
                row.state == RoomState::Closed,
                RoomState::Running,
                None,
                RoomEventKind::Reopened,
            ),
        };
        if !from_ok {
            return Err(HubError::InvalidRoomState { state: row.state });
        }
        if action == RoomAction::Resume
            && let Some(budget) = row.settings.turn_budget
            && row.turns_used >= budget
        {
            return Err(HubError::TurnBudgetReached { budget });
        }
        let mut members = self.store.members(room).await?;
        let mut needs_human = self.store.needs_human_count(room).await?;
        let mut pending = match action {
            RoomAction::Reopen => self.pending_counts(room).await?,
            RoomAction::Pause | RoomAction::Resume | RoomAction::Close => HashMap::new(),
        };
        let agents: Vec<Member> = members
            .iter()
            .filter(|member| is_active_agent(member))
            .cloned()
            .collect();

        // A failure here changes no state: the human can close again.
        if action == RoomAction::Close && row.close_proposal.is_some() {
            self.writer.set_close_proposal(room, None).await?;
        }
        let mut updated = self.writer.set_room_state(room, state, reason).await?;
        tracing::info!(room = %room, %action, "the hub changed the state of a room");

        // After the commit: no step that can fail the command.
        let mut after = After::default();
        self.logged_room_event(room, kind, &mut after).await;
        match action {
            RoomAction::Pause => {}
            RoomAction::Resume => {
                after.wakes = agents.iter().map(|agent| agent.id.clone()).collect();
            }
            RoomAction::Close => {
                // Each agent process stops, and its session row stays open
                // for the reopen (PRD F7).
                after.stops = agents
                    .iter()
                    .map(|agent| (agent.id.clone(), false))
                    .collect();
                // A closed room gets no timeout and no turn slot.
                self.slot_waiters.remove(room);
                self.deadlines.retain(|(_, of, _)| of != room);
                self.parked.retain(|(of, _), _| of != room);
            }
            RoomAction::Reopen => {
                // M5 (`docs/design-m5.md`, sections 9.1, 13.6 and 13.8): the
                // upgrade of the room, before the deadlines and before the
                // supervisor starts the agents.
                let mut agents = agents;
                match self.upgrade_room(&updated, &mut after).await {
                    // The upgrade can change the room, the moderator row and
                    // the counts: the events, `seen` and the summary below
                    // carry the rows after it (review of PR #413, P2-2).
                    Ok(()) => match self.reopen_rows(room).await {
                        Ok((row, rows, count, counts)) => {
                            updated = row;
                            agents = rows
                                .iter()
                                .filter(|member| is_active_agent(member))
                                .cloned()
                                .collect();
                            members = rows;
                            needs_human = count;
                            pending = counts;
                        }
                        Err(error) => {
                            tracing::warn!(room = %room, %error, "cannot read the room after its upgrade")
                        }
                    },
                    // The actor of the moderator runs the upgrade again
                    // before it launches (`UpgradeRoomOf`), and shows a
                    // failure. The claim of the moderator and each escalation
                    // convert a message of the human of an earlier version
                    // first, so the gate stays closed to it.
                    Err(error) => {
                        tracing::error!(room = %room, %error, "cannot upgrade a reopened room");
                    }
                }
                for agent in &agents {
                    // The status keeps the stored route, so that the new
                    // actor gives no second `RouteChanged` (issue #347).
                    let status = MemberStatus {
                        route: agent.status.route,
                        ..MemberStatus::new(MemberState::Starting)
                    };
                    match self.writer.set_member_status(&agent.id, &status).await {
                        Ok(()) => {
                            let mut view = (*agent).clone();
                            view.status = status;
                            let count = pending.get(&agent.id).copied().unwrap_or(0);
                            after
                                .events
                                .push(UiEvent::MemberChanged(MemberView::from_member(
                                    &view, count,
                                )));
                        }
                        // The actor of the member writes its status as it
                        // starts.
                        Err(error) => tracing::warn!(
                            member = %agent.id,
                            %error,
                            "cannot write the status of an agent of a reopened room"
                        ),
                    }
                    after.added.push(agent.id.clone());
                }
                if let Err(error) = self.rearm_room(&updated).await {
                    tracing::warn!(room = %room, %error, "cannot add the routing deadlines of a reopened room");
                }
                // An agent with no open session row starts a new session,
                // whose card holds the revisions of now (section 7.1).
                self.seen_at_start(&updated, &members).await;
            }
        }
        let summary = self.summary(&updated, &members, needs_human).await;
        let summary = self.changed(summary, &mut after).await;
        Ok((summary, after))
    }

    /// The rows of a reopened room after its upgrade: the room, the
    /// members, the count of `needs_human` and the pending counts.
    async fn reopen_rows(
        &self,
        room: &RoomId,
    ) -> Result<(Room, Vec<Member>, u32, HashMap<MemberId, u32>), HubError> {
        let row = self.room_row(room).await?;
        let members = self.store.members(room).await?;
        let needs_human = self.store.needs_human_count(room).await?;
        let pending = self.pending_counts(room).await?;
        Ok((row, members, needs_human, pending))
    }

    /// `AddMember`: a late joiner with its catch-up (`docs/design-m2.md`,
    /// sections 5.7, 7.4 and 9). The room is `running` or `paused`.
    ///
    /// The store sets `joined_seq` to the next `seq`, adds `roster_rev + 1`
    /// and sets `seen` to the new revisions. The hub adds the room event
    /// `MemberJoined` and calls `member_added`. For `ModeratorSummary` it
    /// then appends a `system` message from the human to the moderator with
    /// the summary request. Joining starts no turn for the other agents.
    ///
    /// The updater (`docs/design-updater.md`, section 7.1): the hold on new
    /// work refuses it first (`AppUpdating`): a new agent starts a process.
    pub(super) async fn add_member(
        &mut self,
        room: &RoomId,
        member: NewMember,
    ) -> Result<(MemberView, After), HubError> {
        self.refuse_during_hold("add_member")?;
        let row = self.room_row(room).await?;
        if !matches!(row.state, RoomState::Running | RoomState::Paused) {
            return Err(HubError::InvalidRoomState { state: row.state });
        }
        let roster = self.store.members(room).await?;
        validate_new_member(&member, &row, &roster)?;
        // M5 (`docs/design-m5.md`, sections 9.1, 12.2 and 13.1): no marked
        // agent, and the prompt limit of the room.
        check_new_member_gate(&member, &roster)?;
        let needs_human = self.store.needs_human_count(room).await?;
        // The summary request needs the human and the moderator.
        let request = match member.catch_up.kind {
            CatchUpKind::ModeratorSummary => {
                let human = roster
                    .iter()
                    .find(|m| m.kind == MemberKind::Human && m.removed_at.is_none());
                let moderator = roster.iter().find(|m| is_active_agent(m) && m.is_moderator);
                match (human, moderator) {
                    (Some(human), Some(moderator)) => Some((
                        human.id.clone(),
                        moderator.clone(),
                        self.pending_of(moderator).await?,
                    )),
                    // `validate_new_member` found the moderator.
                    _ => {
                        return Err(HubError::Store(crate::store::StoreError::Corrupt(format!(
                            "room {room} has no human member"
                        ))));
                    }
                }
            }
            CatchUpKind::None | CatchUpKind::LastMessages => None,
        };

        // `docs/design-m3.md`, sections 3.3, 7.1 and 9.2 (`members.rs`).
        let adoption = self.adoption_of(&member).await?;
        let fields = agent_fields(&member.agent);
        let NewMember {
            agent, catch_up, ..
        } = member;
        // Only `LastMessages` has a count.
        let catch_up = match catch_up.kind {
            CatchUpKind::LastMessages => catch_up,
            kind @ (CatchUpKind::None | CatchUpKind::ModeratorSummary) => {
                CatchUp { kind, count: 0 }
            }
        };
        // `validate_new_member` refuses a worktree with no repository path.
        // The plan runs no git: the supervisor makes the worktree at the
        // start (`docs/design-m2.md`, section 9).
        let worktree = match (&row.repo_path, agent.worktree) {
            (Some(repo), true) => Some(plan(
                repo,
                &row.name,
                &row.id,
                &agent.name,
                row.base_branch.as_deref(),
            )),
            _ => None,
        };
        let worktree_path = worktree
            .as_ref()
            .map(|plan| plan.path.to_string_lossy().into_owned());
        let mut joiner = Member {
            id: MemberId::new_v7(),
            room_id: row.id.clone(),
            name: agent.name,
            kind: MemberKind::Agent,
            role: agent.role,
            about: stored_about(&agent.about),
            is_moderator: agent.is_moderator,
            provider: Some(agent.provider),
            model: agent.model,
            effort: agent.effort,
            prompt: agent.prompt,
            permission_preset: Some(fields.permission_preset),
            launch_env: LaunchEnv::Native,
            // An adopted session runs in the folder of the CLI, with no
            // worktree (section 9.2).
            cwd: match &adoption {
                Some((_, cwd)) => Some(cwd.clone()),
                None => worktree_path.clone().or_else(|| row.repo_path.clone()),
            },
            status: MemberStatus::new(MemberState::Starting),
            // The store sets `joined_seq` and `seen`.
            joined_seq: 0,
            removed_at: None,
            worktree_path,
            branch: worktree.map(|plan| plan.branch),
            catch_up,
            seen: ContextRevs::default(),
            context_policy: fields.context_policy,
            compact_threshold: fields.compact_threshold,
            prompt_rev: 0,
            adopt_session: adoption.as_ref().map(|(session, _)| session.clone()),
            replace_count: 0,
            roster_at: 0,
        };

        let updated = match self.writer.add_member(&joiner).await {
            Ok(updated) => updated,
            // The checks above ran in this task, so for an adopted session
            // only `one_adopter` can refuse the row: the last guard of the
            // adopt check (`docs/design-m3.md`, section 9.2).
            Err(StoreError::Conflict(_)) if adoption.is_some() => {
                return Err(HubError::SessionInUse);
            }
            Err(error) => return Err(error.into()),
        };
        joiner.joined_seq = updated.next_seq;
        joiner.seen = ContextRevs {
            roster: updated.roster_rev,
            brief: updated.brief_rev,
            prompt: joiner.prompt_rev,
        };
        tracing::info!(room = %room, member = %joiner.id, catch_up = %catch_up.kind, "the hub added an agent");

        // After the commit: no step that can fail the command.
        let mut after = After::default();
        let view = MemberView::from_member(&joiner, 0);
        after.events.push(UiEvent::MemberChanged(view.clone()));
        let mut roster = roster;
        roster.push(joiner.clone());
        after.events.push(UiEvent::RoomChanged(
            self.summary(&updated, &roster, needs_human).await,
        ));
        let kind = RoomEventKind::MemberJoined {
            member: joiner.id.clone(),
            catch_up: catch_up.kind,
            adopted: joiner.adopt_session.is_some(),
        };
        self.logged_room_event(room, kind, &mut after).await;
        after.added.push(joiner.id.clone());
        if let Some((human, moderator, pending)) = request {
            self.request_summary(&joiner, &human, &moderator, pending, &mut after)
                .await;
        }
        self.refresh_quiet(room, &mut after).await;
        Ok((view, after))
    }

    /// Appends the summary request: a `system` message from the human to
    /// the moderator (`docs/design-m2.md`, sections 5.7 and 7.4; decision
    /// 8). It comes after the commit of the member, so a failure is logged:
    /// the member stays, with no summary.
    async fn request_summary(
        &mut self,
        joiner: &Member,
        human: &MemberId,
        moderator: &Member,
        pending: u32,
        after: &mut After,
    ) {
        let draft = NewMessage {
            room_id: joiner.room_id.clone(),
            from: human.clone(),
            to: vec![moderator.id.clone()],
            kind: MessageKind::System,
            body: summary_request(&joiner.name),
            reply_to: None,
            // A message of the human has the depth 0 (PRD 7.1).
            depth: 0,
            urgent: false,
            routing_state: RoutingState::Addressed,
            sent_in_turn: None,
        };
        match self
            .writer
            .append_message(&draft, std::slice::from_ref(&moderator.id))
            .await
        {
            Ok(message) => {
                after
                    .events
                    .push(UiEvent::MessageAppended(MessageView::from_message(
                        &message,
                        Vec::new(),
                    )));
                after
                    .events
                    .push(UiEvent::MemberChanged(MemberView::from_member(
                        moderator,
                        pending.saturating_add(1),
                    )));
                after.wakes.push(moderator.id.clone());
            }
            Err(error) => tracing::error!(
                room = %joiner.room_id,
                member = %joiner.id,
                %error,
                "cannot append the summary request for a new agent"
            ),
        }
    }

    /// `RemoveMember`: `removed_at`, `roster_rev + 1`, room event
    /// `MemberLeft`, each `pending` delivery to `failed` (with
    /// `MessageAppended` and its `failedFor`), and
    /// `stop_member(m, end_session: true)` (`docs/design-m2.md`, section
    /// 5.7). M5 (`docs/design-m5.md`, section 13.1): the moderator is never
    /// removed (`ModeratorRequired`): `SetModerator` replaces it.
    ///
    /// A delivery that is `in_turn` stays: the stop of the actor finishes
    /// its input with `Retry`, and the store then sets it `failed`. The
    /// worktree stays on disk.
    pub(super) async fn remove_member(
        &mut self,
        member: &MemberId,
    ) -> Result<((), After), HubError> {
        let row = self.member_row(member).await?;
        // A removed member is not a member (design 5.1).
        if row.removed_at.is_some() {
            return Err(HubError::MemberNotFound(member.clone()));
        }
        if row.kind != MemberKind::Agent {
            return Err(HubError::InvalidArguments(
                "only an agent can be removed from a room".into(),
            ));
        }
        // M5 (`docs/design-m5.md`, sections 9.1 and 13.1): the moderator is
        // replaced, never removed.
        if row.is_moderator {
            return Err(HubError::ModeratorRequired);
        }
        let room = self.room_row(&row.room_id).await?;
        let roster = self.store.members(&room.id).await?;
        let needs_human = self.store.needs_human_count(&room.id).await?;
        let now = self.clock.now();

        let failed = self.writer.remove_member(member, now).await?;
        tracing::info!(room = %room.id, member = %member, failed = failed.len(), "the hub removed an agent");

        // After the commit: no step that can fail the command.
        let mut after = After::default();
        self.failed_views(&room.id, &failed, &mut after).await;
        let mut removed = row.clone();
        removed.removed_at = Some(now);
        after
            .events
            .push(UiEvent::MemberChanged(MemberView::from_member(&removed, 0)));
        let roster: Vec<Member> = roster
            .into_iter()
            .map(|m| if m.id == *member { removed.clone() } else { m })
            .collect();
        after.events.push(UiEvent::RoomChanged(
            self.summary(&room, &roster, needs_human).await,
        ));
        let kind = RoomEventKind::MemberLeft {
            member: member.clone(),
        };
        self.logged_room_event(&room.id, kind, &mut after).await;
        after.stops.push((member.clone(), true));
        if let Some(waiters) = self.slot_waiters.get_mut(&room.id) {
            waiters.retain(|waiter| waiter != member);
        }
        self.last_turn_depths.remove(member);
        self.refresh_quiet(&room.id, &mut after).await;
        Ok(((), after))
    }

    /// Adds a `MessageAppended` with its full `failedFor` and its decision
    /// for each message whose delivery failed at a remove. The reads come
    /// after the commit, because only the store knows which deliveries were
    /// `pending`. A failed read is logged: the timeline then shows the
    /// failure at the next read of the messages.
    async fn failed_views(&self, room: &RoomId, failed: &[Seq], after: &mut After) {
        let (Some(first), Some(last)) = (failed.first(), failed.last()) else {
            return;
        };
        let failed_for = match self.store.failed_deliveries(room, *first, *last).await {
            Ok(rows) => rows,
            Err(error) => {
                tracing::warn!(room = %room, %error, "cannot read the failed deliveries of a removed agent");
                return;
            }
        };
        // A routed message keeps its decision line in the UI (review of PR
        // #241, P2-2).
        // A failed read keeps the failure events, with no decision line.
        let decisions = match self.store.decisions(room, *first, *last).await {
            Ok(decisions) => decisions,
            Err(error) => {
                tracing::warn!(room = %room, %error, "cannot read the decisions of the messages of a removed agent");
                Vec::new()
            }
        };
        for seq in failed {
            let message = match self.store.messages(room, Some(seq - 1), 1, None).await {
                Ok(mut messages) if messages.first().is_some_and(|m| m.seq == *seq) => {
                    messages.remove(0)
                }
                Ok(_) => continue,
                Err(error) => {
                    tracing::warn!(room = %room, seq, %error, "cannot read a message whose delivery failed");
                    continue;
                }
            };
            let recipients = failed_for
                .iter()
                .filter(|(of, _)| of == seq)
                .map(|(_, recipient)| recipient.clone())
                .collect();
            let decision = decisions.iter().find(|decision| decision.seq == *seq);
            after.events.push(UiEvent::MessageAppended(
                MessageView::from_message(&message, recipients).with_decision(decision),
            ));
        }
    }

    /// `MarkRead`: moves `rooms.read_seq` forward only, never past the last
    /// message, and emits `RoomChanged` when it moved (`docs/design-m2.md`,
    /// section 5.9). Any room state.
    pub(super) async fn mark_read(
        &mut self,
        room: &RoomId,
        seq: Seq,
    ) -> Result<((), After), HubError> {
        let mut row = self.room_row(room).await?;
        let target = seq.min(row.next_seq - 1);
        if target <= row.read_seq {
            return Ok(((), After::default()));
        }
        let members = self.store.members(room).await?;
        let needs_human = self.store.needs_human_count(room).await?;
        self.writer.set_read_seq(room, target).await?;
        row.read_seq = target;
        let after = After {
            events: vec![UiEvent::RoomChanged(
                self.summary(&row, &members, needs_human).await,
            )],
            ..After::default()
        };
        Ok(((), after))
    }

    /// Writes a room event after the main commit of a command. A failure is
    /// logged: the room event is a line of the timeline, and the change
    /// stays.
    async fn logged_room_event(&mut self, room: &RoomId, kind: RoomEventKind, after: &mut After) {
        if let Err(error) = self.room_event(room, kind, after).await {
            tracing::warn!(room = %room, %error, "cannot write a room event");
        }
    }

    /// Adds `RoomChanged` with `summary`, then updates the quiet flag.
    /// Returns the summary of the last `RoomChanged` of the room, so that
    /// the answer and the last event agree.
    async fn changed(&mut self, summary: RoomSummary, after: &mut After) -> RoomSummary {
        let room = summary.id.clone();
        after.events.push(UiEvent::RoomChanged(summary.clone()));
        self.refresh_quiet(&room, after).await;
        after
            .events
            .iter()
            .rev()
            .find_map(|event| match event {
                UiEvent::RoomChanged(newer) if newer.id == room => Some(newer.clone()),
                _ => None,
            })
            .unwrap_or(summary)
    }
}

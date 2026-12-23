//! The M3 commands of the hub (`docs/design-m3.md`, sections 9.2, 10.1 and
//! 11): `EditMember`, `RequestCompact`, `ResetSeen`, the room events of the
//! supervisor (`MemberEvent`, `MeasureCompaction`), the M3 fields of a new
//! agent, and the adoption of a session at `AddMember`.
//!
//! M4 (`docs/design-m4.md`, sections 7.4 and 8.3): `ClaimUrgent` and
//! `DeleteRoom`. `MemberEvent` also takes `RouteChanged` (section 6.3).
//!
//! M5 (`docs/design-m5.md`, sections 9.1, 13.4, 13.6, 13.7 and 13.8): the
//! hooks `set_moderator` and `upgrade_room` (issue 3.1), and the edit rules
//! of the moderator.
//!
//! `actor.rs` dispatches each command to this file. Each command keeps the
//! rules of that file: it reads the rows that it needs before its write, and
//! after its commit it does no step that can fail the command. The order
//! after the commit is the UI events, then the signal to the supervisor,
//! then the answer. [`After`] has no field for the M3 signals
//! (`member_edited`, `context_request`), so a command that sends one applies
//! its events itself first.

use super::actor::{After, Hub};
use super::validate::{
    check_edit_gate, check_edited_texts, check_set_moderator, compact_target, stored_about,
    validate_agent_settings,
};
use super::{Claim, ContextAction, HubError};
use crate::events::UiEvent;
use crate::model::{
    AgentSettings, CatchUp, CatchUpKind, ContextPolicy, ContextRequest, ContextRevs,
    ContextTrigger, DEFAULT_CATCH_UP_COUNT, DEFAULT_COMPACT_THRESHOLD, InputId, LaunchEnv,
    MODERATOR_ROLE, Member, MemberId, MemberKind, MemberState, MemberStatus, MemberView,
    MessageView, NewAgent, NewMember, NewModerator, PermissionPreset, Room, RoomDeleted, RoomEvent,
    RoomEventKind, RoomEventView, RoomId, RoomState, Seq, SessionId, UnixMillis,
    clamp_compact_threshold,
};
use crate::store::DeletedRoom;

/// The M3 fields of the member row of a new agent (`docs/design-m3.md`,
/// sections 3.3 and 7.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AgentFields {
    pub permission_preset: PermissionPreset,
    pub context_policy: ContextPolicy,
    pub compact_threshold: u8,
}

/// The M3 fields of a new agent. `create_room` and `add_member` call it.
///
/// The preset is the preset of the agent form: the interim rule of M1 and
/// M2 (each agent runs on Full auto) ends with M3 (section 7.1). The
/// context policy and the threshold come from the form, else from the
/// defaults of section 8.7. A threshold out of its range is clamped, as the
/// row mapping does.
pub fn agent_fields(agent: &NewAgent) -> AgentFields {
    AgentFields {
        permission_preset: agent.permission_preset,
        context_policy: agent
            .context_policy
            .unwrap_or_else(|| ContextPolicy::default_for(agent.is_moderator)),
        compact_threshold: agent
            .compact_threshold
            .map_or(DEFAULT_COMPACT_THRESHOLD, |threshold| {
                clamp_compact_threshold(f64::from(threshold))
            }),
    }
}

/// M5 (`docs/design-m5.md`, sections 10.2 and 13.4): the catch-up of a
/// moderator of `SetModerator`: the last messages. A replaced moderator gets
/// it, and an added moderator too (a decision of the owner, issue 4.1): the
/// new moderator of a room of an earlier version reads the last messages of
/// the room, as a replaced one does.
fn moderator_catch_up() -> CatchUp {
    CatchUp {
        kind: CatchUpKind::LastMessages,
        count: DEFAULT_CATCH_UP_COUNT,
    }
}

/// M5 (`docs/design-m5.md`, sections 13.2 and 13.4): the moderator row that
/// `SetModerator` gives to the store. An add (`current` is `None`) gets a
/// new row of section 13.2. A replace keeps the row of `current` (its ID,
/// name, role, worktree path and branch) with the settings of the spec.
/// Both get the catch-up of the last messages ([`moderator_catch_up`]). The store sets the preset Ask, no
/// folder, `joined_seq`, `seen`, `roster_at` and the counts. A setting with
/// no value takes the default of the role, as at a create.
fn moderator_row(room: &Room, current: Option<&Member>, moderator: NewModerator) -> Member {
    let settings = moderator.settings;
    let context_policy = settings
        .context_policy
        .unwrap_or_else(|| ContextPolicy::default_for(true));
    let compact_threshold = settings
        .compact_threshold
        .map_or(DEFAULT_COMPACT_THRESHOLD, |threshold| {
            clamp_compact_threshold(f64::from(threshold))
        });
    if let Some(current) = current {
        return Member {
            provider: Some(settings.provider),
            model: settings.model,
            effort: settings.effort,
            about: stored_about(&settings.about),
            prompt: settings.prompt,
            context_policy,
            compact_threshold,
            catch_up: moderator_catch_up(),
            ..current.clone()
        };
    }
    Member {
        id: MemberId::new_v7(),
        room_id: room.id.clone(),
        name: moderator.name,
        kind: MemberKind::Agent,
        role: MODERATOR_ROLE.to_owned(),
        about: stored_about(&settings.about),
        is_moderator: true,
        provider: Some(settings.provider),
        model: settings.model,
        effort: settings.effort,
        prompt: settings.prompt,
        permission_preset: Some(PermissionPreset::Ask),
        launch_env: LaunchEnv::Native,
        cwd: None,
        status: MemberStatus::new(MemberState::Starting),
        joined_seq: 0,
        removed_at: None,
        worktree_path: None,
        branch: None,
        catch_up: moderator_catch_up(),
        seen: ContextRevs::default(),
        context_policy,
        compact_threshold,
        prompt_rev: 0,
        adopt_session: None,
        replace_count: 0,
        roster_at: 0,
    }
}

/// `true` for an agent that is not removed.
fn is_active_agent(member: &Member) -> bool {
    member.kind == MemberKind::Agent && member.removed_at.is_none()
}

/// The member that a room event of the supervisor is about, for the kinds
/// that `MemberEvent` accepts (section 11.2). `None` for each other kind.
fn event_member(kind: &RoomEventKind) -> Option<&MemberId> {
    match kind {
        RoomEventKind::Compacted { member, .. }
        | RoomEventKind::CompactionFailed { member, .. }
        | RoomEventKind::Restarted { member, .. }
        | RoomEventKind::RestartFailed { member }
        // M4 (`docs/design-m4.md`, section 6.3).
        | RoomEventKind::RouteChanged { member, .. } => Some(member),
        _ => None,
    }
}

impl Hub {
    /// M5 (`docs/design-m5.md`, sections 10.2 and 13.4): `SetModerator`.
    /// Adds the moderator of a room that has none (signal `member_added`),
    /// or replaces the settings of the moderator (signal `member_replaced`),
    /// in one transaction of `HubWriter::set_moderator`. The room is
    /// `running` or `paused`.
    ///
    /// The steps: the checks ([`check_set_moderator`]: the name, the
    /// provider, the prompt limits; no agent limit for an add). The step of
    /// section 13.8 first
    /// ([`HubWriter::convert_human_waiting`]): its failure fails the
    /// command. Then the one transaction: the row (a replace keeps the
    /// member ID, sets the preset Ask, no folder, the catch-up of the last
    /// messages, `replace_count + 1`), `roster_rev + 1` with `roster_at`,
    /// `joined_seq` and `seen`, the gate delivery of each undecided message
    /// of an agent, and the room event `ModeratorSet`. After the commit: the
    /// deadline of each waiting message starts again at the room event, the
    /// events (`member://changed`, `message://appended` of each waiting
    /// message, `room://event`, `room://changed`), then the signal. A last
    /// replace wins: each one commits, then signals.
    pub(super) async fn set_moderator(
        &mut self,
        room: &RoomId,
        moderator: NewModerator,
    ) -> Result<(MemberView, After), HubError> {
        let row = self.room_row(room).await?;
        if !matches!(row.state, RoomState::Running | RoomState::Paused) {
            return Err(HubError::InvalidRoomState { state: row.state });
        }
        let roster = self.store.members(room).await?;
        let current = check_set_moderator(&moderator, &roster)?.cloned();
        let replaced = current.is_some();
        let member = moderator_row(&row, current.as_ref(), moderator);

        let mut after = After::default();
        // Section 13.8 before any gate delivery of the room. Its events go
        // out also when the next write fails.
        let converted = self.writer.convert_human_waiting(room).await?;
        self.converted(room, &converted, &mut after).await;
        let event = RoomEventKind::ModeratorSet {
            member: member.id.clone(),
            replaced,
        };
        let (written, updated, waiting, event) = match self
            .writer
            .set_moderator(room, &member, replaced, &event)
            .await
        {
            Ok(rows) => rows,
            Err(error) => {
                self.apply(after);
                return Err(error.into());
            }
        };
        tracing::info!(
            room = %room,
            member = %written.id,
            replaced,
            waiting = waiting.len(),
            "the hub set the moderator of a room"
        );

        // After the commit: no step that can fail the command.
        self.moderator_set_effects(&updated, &written, &waiting, &event, &mut after)
            .await;
        let view = after
            .events
            .iter()
            .rev()
            .find_map(|event| match event {
                UiEvent::MemberChanged(view) if view.id == written.id => Some(view.clone()),
                _ => None,
            })
            .unwrap_or_else(|| MemberView::from_member(&written, 0));
        if replaced {
            // The events first, then the signal, then the answer (section
            // 10.2, step 3).
            self.apply(after);
            self.link.member_replaced(written.id.clone());
            return Ok((view, After::default()));
        }
        after.added.push(written.id.clone());
        Ok((view, after))
    }

    /// The effects of a committed `set_moderator` of the store, in `after`:
    /// the deadline of each waiting message from the room event (section
    /// 5.5), `member://changed` of the moderator, `message://appended` of
    /// each waiting message, `room://event` and `room://changed`. The reads
    /// come after the commit: a failed read is logged, and the next read of
    /// the UI shows the rows.
    async fn moderator_set_effects(
        &mut self,
        room: &Room,
        moderator: &Member,
        waiting: &[Seq],
        event: &RoomEvent,
        after: &mut After,
    ) {
        let at = event.created_at.saturating_add(
            UnixMillis::from(room.settings.routing_timeout_secs).saturating_mul(1000),
        );
        for seq in waiting {
            self.forget_deadline(&room.id, *seq);
            self.deadlines.insert((at, room.id.clone(), *seq));
        }
        let pending = match self.pending_of(moderator).await {
            Ok(count) => count,
            Err(error) => {
                tracing::warn!(member = %moderator.id, %error, "cannot read the pending count of the moderator");
                0
            }
        };
        after
            .events
            .push(UiEvent::MemberChanged(MemberView::from_member(
                moderator, pending,
            )));
        self.message_views(&room.id, waiting, after).await;
        after
            .events
            .push(UiEvent::RoomEvent(RoomEventView::from_event(event)));
        match self.summary_of(room).await {
            Ok(summary) => after.events.push(UiEvent::RoomChanged(summary)),
            Err(error) => {
                tracing::warn!(room = %room.id, %error, "cannot read the room after a set of the moderator; the next change sends it");
            }
        }
        self.refresh_quiet(&room.id, after).await;
    }

    /// `message://appended` of each of these messages as the store has it
    /// now. A failed read is logged.
    async fn message_views(&self, room: &RoomId, seqs: &[Seq], after: &mut After) {
        for seq in seqs {
            let read = async {
                let message = self.message_row(room, *seq).await?;
                let failed_for = self.failed_for(room, *seq).await?;
                Ok::<_, HubError>(MessageView::from_message(&message, failed_for))
            };
            match read.await {
                Ok(view) => after.events.push(UiEvent::MessageAppended(view)),
                Err(error) => {
                    tracing::warn!(room = %room, seq, %error, "cannot read a message after its change; the next read shows it");
                }
            }
        }
    }

    /// The effects of the step of section 13.8: no deadline for the changed
    /// messages, and their `message://appended`.
    async fn converted(&mut self, room: &RoomId, seqs: &[Seq], after: &mut After) {
        if seqs.is_empty() {
            return;
        }
        tracing::info!(room = %room, count = seqs.len(), "messages of the human of an earlier version became normal messages");
        for seq in seqs {
            self.forget_deadline(room, *seq);
        }
        self.message_views(room, seqs, after).await;
    }

    /// Issue 3.1 (`docs/design-m5.md`, section 13.8): the effects of the
    /// messages that the last claim, finish or `escalate` of the store
    /// converted in its transaction (`HubWriter::take_converted`): no
    /// deadline, `message://appended` of each one and `room://changed` of
    /// each room. A failed read is logged.
    pub(super) async fn after_converted(&mut self, after: &mut After) {
        let converted = self.writer.take_converted();
        let mut rooms: Vec<RoomId> = Vec::new();
        for (room, _) in &converted {
            if !rooms.contains(room) {
                rooms.push(room.clone());
            }
        }
        for room in rooms {
            let seqs: Vec<Seq> = converted
                .iter()
                .filter(|(of, _)| *of == room)
                .map(|(_, seq)| *seq)
                .collect();
            self.converted(&room, &seqs, after).await;
            match self.room_summary_now(&room).await {
                Ok(summary) => after.events.push(UiEvent::RoomChanged(summary)),
                Err(error) => {
                    tracing::warn!(room = %room, %error, "cannot read the room after a conversion; the next change sends it");
                }
            }
        }
    }

    /// Issue 3.1 (`docs/design-m5.md`, section 13.6): `UpgradeRoomOf`. The
    /// upgrade of the room of a moderator before its actor launches a
    /// session. For a member that is not an active moderator, or in a
    /// closed room (the Reopen upgrades it), it
    /// does nothing. A failure changes nothing: the actor shows it and waits
    /// for Retry, which sends the command again.
    ///
    /// # Errors
    ///
    /// The errors of [`Self::upgrade_room`].
    pub(super) async fn upgrade_room_of(
        &mut self,
        member: &MemberId,
    ) -> Result<((), After), HubError> {
        let mut after = After::default();
        let row = self.member_row(member).await?;
        if !is_active_agent(&row) || !row.is_moderator {
            return Ok(((), after));
        }
        let room = self.room_row(&row.room_id).await?;
        if room.state == RoomState::Closed {
            return Ok(((), after));
        }
        match self.upgrade_room(&room, &mut after).await {
            Ok(()) => Ok(((), after)),
            Err(error) => {
                // The events of a step that committed go out.
                self.apply(after);
                Err(error)
            }
        }
    }

    /// M5 (`docs/design-m5.md`, sections 13.6 and 13.8): the upgrade of a
    /// room that is not closed, at the start of the hub task and at a
    /// Reopen, before the deadlines. First each undecided message of the
    /// human becomes a normal message, then the replace of a moderator of an
    /// earlier version (no signal: no actor of it runs at these two points).
    /// It adds its events to `after`. The callers log an error.
    ///
    /// The mark of a moderator of an earlier version is stored: an active
    /// moderator row with a `cwd`. Its replace is the replace of section
    /// 13.4 with the settings of the row (the same name, role, provider,
    /// model, effort, prompt, context policy and threshold) and the room
    /// event `EarlierModeratorReplaced` with its worktree path and branch.
    /// After it the row has no `cwd`, so a second start finds nothing. The
    /// worktree folder and the "Always allow" rules of the member are not
    /// touched.
    ///
    /// A failed step 13.8 returns its error before step 13.6, so that the
    /// replace never runs with an undecided message of the human. The gate
    /// of the room still stays closed to such a message: the claim of the
    /// moderator does the same step in its own transaction first, and no
    /// decision takes a message of the human (`NotUndecided`).
    ///
    /// # Errors
    ///
    /// A [`HubError`] of the store.
    pub(super) async fn upgrade_room(
        &mut self,
        room: &Room,
        after: &mut After,
    ) -> Result<(), HubError> {
        // 1. Section 13.8.
        let converted = self.writer.convert_human_waiting(&room.id).await?;
        self.converted(&room.id, &converted, after).await;
        // 2. Section 13.6.
        let roster = self.store.members(&room.id).await?;
        let Some(earlier) = roster
            .iter()
            .find(|member| is_active_agent(member) && member.is_moderator && member.cwd.is_some())
            .cloned()
        else {
            if !converted.is_empty() {
                match self.summary_of(room).await {
                    Ok(summary) => after.events.push(UiEvent::RoomChanged(summary)),
                    Err(error) => {
                        tracing::warn!(room = %room.id, %error, "cannot read the room after its upgrade; the next change sends it");
                    }
                }
            }
            return Ok(());
        };
        let member = Member {
            catch_up: moderator_catch_up(),
            ..earlier.clone()
        };
        let event = RoomEventKind::EarlierModeratorReplaced {
            member: earlier.id.clone(),
            worktree_path: earlier.worktree_path.clone(),
            branch: earlier.branch.clone(),
        };
        let (written, updated, waiting, event) = self
            .writer
            .set_moderator(&room.id, &member, true, &event)
            .await?;
        tracing::info!(
            room = %room.id,
            member = %written.id,
            waiting = waiting.len(),
            "the hub replaced the moderator of an earlier version"
        );
        self.moderator_set_effects(&updated, &written, &waiting, &event, after)
            .await;
        Ok(())
    }

    /// The adopted session of a new member (section 9.2): the vendor ID
    /// that goes into `members.adopt_session`, with the working directory
    /// that the command checked against the CLI. `None` for a member that
    /// starts a new session.
    ///
    /// `validate_new_member` made the checks that need no read. This check
    /// reads `Store::session_owner`: a session row with the ID (also of an
    /// ended session, or of another room), or an active member that adopts
    /// it, gives [`HubError::SessionInUse`]. The hub task makes it, so no
    /// other add comes between the check and the write. The unique index
    /// `one_adopter` is the last guard (`add_member` maps its `Conflict`).
    ///
    /// # Errors
    ///
    /// [`HubError::SessionInUse`], or [`HubError::Store`].
    pub(super) async fn adoption_of(
        &self,
        member: &NewMember,
    ) -> Result<Option<(SessionId, String)>, HubError> {
        let Some(adopt) = &member.adopt else {
            return Ok(None);
        };
        if let Some(owner) = self.store.session_owner(&adopt.session_id).await? {
            tracing::debug!(owner = %owner, "the hub refused an adopt of a session that a member uses");
            return Err(HubError::SessionInUse);
        }
        Ok(Some((adopt.session_id.clone(), adopt.cwd.clone())))
    }

    /// `EditMember` (section 10.1): replaces the [`AgentSettings`] of an
    /// active agent in a `running` or `paused` room.
    ///
    /// The store adds `prompt_rev + 1` for a new role or prompt, and
    /// `roster_rev + 1` for a new role, prompt or (issue #428) description,
    /// in one transaction. After the
    /// commit: `MemberChanged`, `RoomChanged` when the role changed (the
    /// roster), the room event `MemberEdited`, then `member_edited`. Settings
    /// that are equal to the row are no change: nothing is written and no
    /// signal goes out.
    pub(super) async fn edit_member(
        &mut self,
        member: &MemberId,
        settings: &AgentSettings,
    ) -> Result<(MemberView, After), HubError> {
        let old = self.member_row(member).await?;
        if !is_active_agent(&old) {
            return Err(HubError::MemberNotFound(member.clone()));
        }
        // Issue #428: the hub stores the trimmed description, so a change of
        // white space only is no change.
        let settings = &AgentSettings {
            about: stored_about(&settings.about),
            ..settings.clone()
        };
        let room = self.room_row(&old.room_id).await?;
        if !matches!(room.state, RoomState::Running | RoomState::Paused) {
            return Err(HubError::InvalidRoomState { state: room.state });
        }
        validate_agent_settings(settings)?;
        // M4 (`docs/design-m4.md`, section 13.3): only a changed text.
        check_edited_texts(&old.agent_settings(), settings)?;
        // M5 (`docs/design-m5.md`, sections 9.1, 12.2 and 13.7): the role and
        // the preset of the moderator stay, and the prompt limit of the room.
        let roster = self.store.members(&room.id).await?;
        check_edit_gate(&old, settings, &roster)?;
        let pending = self.pending_of(&old).await?;
        if *settings == old.agent_settings() {
            return Ok((MemberView::from_member(&old, pending), After::default()));
        }

        let (edited, updated) = self.writer.edit_member(member, settings).await?;
        let role_changed = edited.role != old.role;
        tracing::info!(
            room = %room.id,
            member = %member,
            role = role_changed,
            prompt = edited.prompt != old.prompt,
            about = edited.about != old.about,
            "the hub changed the settings of an agent"
        );

        // After the commit: no step that can fail the command.
        let mut after = After::default();
        let view = MemberView::from_member(&edited, pending);
        after.events.push(UiEvent::MemberChanged(view.clone()));
        if role_changed {
            match self.summary_of(&updated).await {
                Ok(summary) => after.events.push(UiEvent::RoomChanged(summary)),
                Err(error) => {
                    tracing::warn!(room = %room.id, %error, "cannot read the room after an edit; the next change sends it");
                }
            }
        }
        let kind = RoomEventKind::MemberEdited {
            member: member.clone(),
        };
        self.logged_event(&room.id, kind, &mut after).await;
        // The events first, then the signal, then the answer.
        self.apply(after);
        self.link.member_edited(member.clone());
        Ok((view, After::default()))
    }

    /// `RequestCompact`: the bus tool `request_compact` of the moderator
    /// (section 11.3).
    ///
    /// The checks, in this order: the caller is the active moderator
    /// (`NotModerator`); the room is not `closed` (`InvalidRoomState`); the
    /// name is an active agent (`UnknownMember`); its policy is not `manual`
    /// (`ContextManual`). Then `context_request(member, ByPolicy, Moderator)`
    /// and the action of the policy. The hub writes nothing: the supervisor
    /// queues the request (one at most), so a second request queues
    /// nothing new.
    pub(super) async fn request_compact(
        &mut self,
        caller: &MemberId,
        target: &str,
    ) -> Result<(ContextAction, After), HubError> {
        let caller = self.member_row(caller).await?;
        if !is_active_agent(&caller) || !caller.is_moderator {
            return Err(HubError::NotModerator);
        }
        let room = self.room_row(&caller.room_id).await?;
        if room.state == RoomState::Closed {
            return Err(HubError::InvalidRoomState { state: room.state });
        }
        let roster = self.store.members(&room.id).await?;
        let agent = compact_target(target, &roster)?;
        let action = match agent.context_policy {
            ContextPolicy::Compact => ContextAction::Compact,
            ContextPolicy::Restart => ContextAction::Restart,
            ContextPolicy::Manual => return Err(HubError::ContextManual(agent.name.clone())),
        };
        tracing::info!(
            room = %room.id,
            member = %agent.id,
            action = action.as_str(),
            "the moderator asked for less context of an agent"
        );
        self.link.context_request(
            agent.id.clone(),
            ContextRequest::ByPolicy,
            ContextTrigger::Moderator,
        );
        Ok((action, After::default()))
    }

    /// `ResetSeen` (section 8.5): `seen` := the smaller value of `seen` and
    /// `card`, for each part. The next delivery turn of the agent then
    /// carries each part that its card does not hold. It starts no turn and
    /// sends no event.
    pub(super) async fn reset_seen(
        &mut self,
        member: &MemberId,
        card: &ContextRevs,
    ) -> Result<((), After), HubError> {
        self.member_row(member).await?;
        self.writer.reset_seen(member, card).await?;
        tracing::debug!(member = %member, "the hub reset the context revisions of an agent");
        Ok(((), After::default()))
    }

    /// `MemberEvent`: a room event of the supervisor (section 11.2). Only
    /// `Compacted`, `CompactionFailed`, `Restarted` and `RestartFailed`,
    /// and only about the member itself. The hub appends the event and
    /// emits `room://event`. A failed write answers the error: the
    /// supervisor decides about a repeat.
    pub(super) async fn member_event(
        &mut self,
        member: &MemberId,
        kind: RoomEventKind,
    ) -> Result<(RoomEvent, After), HubError> {
        match event_member(&kind) {
            Some(about) if about == member => {}
            Some(_) => {
                return Err(HubError::InvalidArguments(
                    "a member can report a room event only about itself".into(),
                ));
            }
            None => {
                return Err(HubError::InvalidArguments(format!(
                    "the supervisor cannot report the room event {}",
                    kind.type_str()
                )));
            }
        }
        let row = self.member_row(member).await?;
        let event = self
            .writer
            .append_room_event(&row.room_id, &kind, self.clock.now())
            .await?;
        let mut after = After::default();
        after
            .events
            .push(UiEvent::RoomEvent(RoomEventView::from_event(&event)));
        Ok((event, after))
    }

    /// `MeasureCompaction` (sections 8.3 and 11.2): writes `after_tokens`
    /// into the last `Compacted` event of the member that has none, and
    /// emits `room://event` again with the same `id`. With no such event it
    /// writes nothing and emits nothing.
    pub(super) async fn measure_compaction(
        &mut self,
        member: &MemberId,
        after: u64,
    ) -> Result<((), After), HubError> {
        self.member_row(member).await?;
        let mut effects = After::default();
        if let Some(event) = self.writer.measure_compaction(member, after).await? {
            effects
                .events
                .push(UiEvent::RoomEvent(RoomEventView::from_event(&event)));
        }
        Ok(((), effects))
    }

    /// M4: the urgent claim of a steer (`docs/design-m4.md`, section 7.4):
    /// `claim_urgent_deliveries` of the store. The batch has `items` only
    /// (`roster`, `brief` and `you` are `None`), and `finish_revs` writes
    /// nothing for it. The answer has the shape of `claim_batch` in
    /// `actor.rs`: for a batch, the `MemberChanged` event of the state
    /// before the claim, so that `actor.rs` can return the deliveries of a
    /// dropped reply.
    ///
    /// No guardrail gate: a steer starts no turn, so the turn budget, the
    /// turn rate and the turn slots do not apply (PRD 7.5). The store gives
    /// nothing in a room that is not `running`, and a removed member gets
    /// nothing. The other `pending` deliveries of the member stay `pending`
    /// for its next turn. The claim keeps no `input_revs` entry, so
    /// `finish_revs` writes nothing for the input: the revisions reach the
    /// agent in its next delivery turn (design-m2 7.1). No step that can
    /// fail comes between the commit of the claim and the answer.
    pub(super) async fn claim_urgent(
        &mut self,
        member: &MemberId,
        input: &InputId,
    ) -> Result<(Claim, Option<UiEvent>, After), HubError> {
        let recipient = self.member_row(member).await?;
        if recipient.removed_at.is_some() {
            return Ok((Claim::Nothing, None, After::default()));
        }
        let room = self.room_row(&recipient.room_id).await?;
        let pending = self.pending_of(&recipient).await?;
        let roster = self.store.members(&room.id).await?;
        let claimed = self.writer.claim_urgent_deliveries(member, input).await?;
        // Issue 3.1: the messages that the claim converted (section 13.8).
        let mut converted = After::default();
        self.after_converted(&mut converted).await;
        if claimed.is_empty() {
            return Ok((Claim::Nothing, None, converted));
        }
        tracing::debug!(member = %member, input = %input, deliveries = claimed.len(), "the hub claimed urgent deliveries");
        // `build` keeps the revisions that the batch would carry. The batch
        // of a steer carries none: drop them, and the parts.
        let mut batch = self.build(&recipient, &room, &roster, input, &claimed);
        self.input_revs.remove(input);
        batch.roster = None;
        batch.brief = None;
        batch.you = None;
        // An urgent delivery is never re-flagged: it names its recipient.
        let claimed_count = u32::try_from(
            claimed
                .iter()
                .filter(|(delivery, _)| !delivery.reflagged)
                .count(),
        )
        .unwrap_or(u32::MAX);
        let mut after = After {
            events: vec![UiEvent::MemberChanged(MemberView::from_member(
                &recipient,
                pending.saturating_sub(claimed_count),
            ))],
            ..After::default()
        };
        after.events.append(&mut converted.events);
        let undo = UiEvent::MemberChanged(MemberView::from_member(&recipient, pending));
        Ok((Claim::Batch(batch), Some(undo), after))
    }

    /// M4: deletes a closed room in one transaction (`docs/design-m4.md`,
    /// section 8.3), then emits `room://deleted`. `InvalidRoomState` for a
    /// room that is not closed. The hub calls no supervisor method: the
    /// command called `forget_room` first.
    ///
    /// The reads come before the one transaction of the store. After the
    /// commit, the hub forgets what it keeps in memory for the room and its
    /// members (`last_turn_depths`, `slot_waiters`, `deadlines`,
    /// `input_revs`), then emits `room://deleted`. A failed delete changes
    /// nothing, also not the memory of the hub.
    pub(super) async fn delete_room(
        &mut self,
        room: &RoomId,
    ) -> Result<(DeletedRoom, After), HubError> {
        let row = self.room_row(room).await?;
        if row.state != RoomState::Closed {
            return Err(HubError::InvalidRoomState { state: row.state });
        }
        // The open inputs of the members: an actor that stopped at the
        // limit of `forget_room` can leave them (`docs/design-m4.md`,
        // section 8.3).
        let mut inputs = Vec::new();
        for member in self.store.members(room).await? {
            for (delivery, _) in self.store.in_turn_deliveries(&member.id).await? {
                inputs.extend(delivery.input_id);
            }
        }

        let deleted = self.writer.delete_room(room).await?;
        tracing::info!(
            room = %room,
            members = deleted.members.len(),
            worktrees = deleted.worktrees.len(),
            "the hub deleted a closed room"
        );

        // After the commit: no step that can fail the command.
        for member in &deleted.members {
            self.last_turn_depths.remove(member);
        }
        self.slot_waiters.remove(room);
        self.deadlines
            .retain(|(_, deadline_room, _)| deadline_room != room);
        for input in &inputs {
            self.input_revs.remove(input);
        }
        let after = After {
            events: vec![UiEvent::RoomDeleted(RoomDeleted {
                room_id: room.clone(),
            })],
            ..After::default()
        };
        Ok((deleted, after))
    }

    /// Writes a room event after a commit. A failure is logged: the commit
    /// stays, with no event.
    async fn logged_event(&mut self, room: &RoomId, kind: RoomEventKind, after: &mut After) {
        if let Err(error) = self.room_event(room, kind, after).await {
            tracing::warn!(room = %room, %error, "cannot write a room event");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{CompactionCause, ProviderId};

    fn agent() -> NewAgent {
        NewAgent {
            about: String::new(),
            name: "a".into(),
            role: "r".into(),
            provider: ProviderId::from("p"),
            model: None,
            effort: None,
            prompt: String::new(),
            is_moderator: false,
            worktree: false,
            permission_preset: PermissionPreset::Ask,
            context_policy: None,
            compact_threshold: None,
        }
    }

    #[test]
    fn the_fields_take_the_preset_of_the_form_and_the_defaults_of_the_role() {
        let fields = agent_fields(&agent());
        assert_eq!(fields.permission_preset, PermissionPreset::Ask);
        assert_eq!(fields.context_policy, ContextPolicy::Compact);
        assert_eq!(fields.compact_threshold, DEFAULT_COMPACT_THRESHOLD);
        let moderator = NewAgent {
            is_moderator: true,
            compact_threshold: Some(99),
            permission_preset: PermissionPreset::FullAuto,
            ..agent()
        };
        let fields = agent_fields(&moderator);
        assert_eq!(fields.permission_preset, PermissionPreset::FullAuto);
        assert_eq!(fields.context_policy, ContextPolicy::Restart);
        assert_eq!(fields.compact_threshold, 95);
    }

    #[test]
    fn member_event_accepts_only_the_four_kinds_of_the_supervisor() {
        let m = MemberId::from("m");
        let kinds = [
            RoomEventKind::Compacted {
                member: m.clone(),
                cause: CompactionCause::Provider,
                trigger: None,
                before_tokens: None,
                after_tokens: None,
            },
            RoomEventKind::CompactionFailed {
                member: m.clone(),
                trigger: ContextTrigger::Human,
            },
            RoomEventKind::Restarted {
                member: m.clone(),
                reason: crate::model::RestartReason::Handoff,
                trigger: None,
            },
            RoomEventKind::RestartFailed { member: m.clone() },
        ];
        for kind in &kinds {
            assert_eq!(event_member(kind), Some(&m), "{kind:?}");
        }
        for kind in [
            RoomEventKind::MemberEdited { member: m.clone() },
            RoomEventKind::BriefChanged,
            RoomEventKind::FullAutoNotice {
                members: vec![m.clone()],
            },
        ] {
            assert_eq!(event_member(&kind), None, "{kind:?}");
        }
    }

    // ----- M4: the memory of the hub at a delete (section 8.3) -----

    struct NoLink;

    impl super::super::SupervisorLink for NoLink {
        fn member_added(&self, _member: MemberId) {}
        fn wake(&self, _member: MemberId) {}
        fn stop_member(&self, _member: MemberId, _end_session: bool) {}
    }

    async fn new_room(hub: &mut Hub, name: &str, repo: &str) -> RoomId {
        let (reply, answer) = tokio::sync::oneshot::channel();
        let spec = crate::model::NewRoom {
            name: name.into(),
            brief: String::new(),
            repo_path: repo.into(),
            base_branch: None,
            settings: Default::default(),
            agents: vec![agent()],
            moderator: Some(crate::hub::test_moderator("moderator")),
        };
        hub.handle(super::super::HubCommand::CreateRoom { spec, reply })
            .await;
        answer.await.unwrap().unwrap().room.id
    }

    /// After a delete, the hub keeps nothing in memory for the room and its
    /// members, and keeps each entry of another room.
    #[tokio::test]
    async fn delete_room_forgets_the_memory_of_the_room_only() {
        use std::sync::Arc;

        use super::super::PartialRevs;
        use crate::store::{DATABASE_FILE, Store};

        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join(DATABASE_FILE)).await.unwrap();
        let writer = store.take_hub_writer().unwrap();
        let sink = Arc::new(crate::events::RecordingSink::new());
        let mut hub = Hub::new(
            writer,
            store.clone(),
            Arc::new(NoLink),
            sink,
            Arc::new(crate::clock::SystemClock),
        );
        let repo = dir.path().to_str().unwrap().to_owned();
        let gone = new_room(&mut hub, "gone", &repo).await;
        let kept = new_room(&mut hub, "kept", &repo).await;
        let agent_of = |members: Vec<Member>| {
            members
                .into_iter()
                .find(|member| member.kind == MemberKind::Agent)
                .unwrap()
                .id
        };
        let a = agent_of(store.members(&gone).await.unwrap());
        let b = agent_of(store.members(&kept).await.unwrap());
        // An open input of each agent, with its revisions.
        let revs = PartialRevs {
            roster: Some(1),
            brief: None,
            prompt: None,
        };
        for (room, member, input) in [(&gone, &a, "in-a"), (&kept, &b, "in-b")] {
            // The human of the room sends one message to the agent.
            let human = store
                .members(room)
                .await
                .unwrap()
                .into_iter()
                .find(|row| row.kind == MemberKind::Human)
                .unwrap();
            let message = crate::store::NewMessage {
                room_id: room.clone(),
                from: human.id,
                to: vec![member.clone()],
                kind: crate::model::MessageKind::Message,
                body: "x".into(),
                reply_to: None,
                depth: 0,
                urgent: false,
                routing_state: crate::model::RoutingState::Addressed,
                sent_in_turn: None,
            };
            hub.writer
                .append_message(&message, std::slice::from_ref(member))
                .await
                .unwrap();
            let input = InputId::from(input);
            hub.writer.claim_deliveries(member, &input).await.unwrap();
            hub.input_revs.insert(input, revs);
            hub.last_turn_depths.insert(member.clone(), 2);
            hub.slot_waiters
                .entry(room.clone())
                .or_default()
                .push_back(member.clone());
            hub.deadlines.insert((5, room.clone(), 1));
        }
        hub.writer
            .set_room_state(&gone, RoomState::Closed, None)
            .await
            .unwrap();

        let (deleted, _after) = hub.delete_room(&gone).await.unwrap();
        assert!(deleted.members.contains(&a));
        assert!(!hub.input_revs.contains_key(&InputId::from("in-a")));
        assert!(hub.input_revs.contains_key(&InputId::from("in-b")));
        assert!(!hub.last_turn_depths.contains_key(&a));
        assert!(hub.last_turn_depths.contains_key(&b));
        assert!(!hub.slot_waiters.contains_key(&gone));
        assert!(hub.slot_waiters.contains_key(&kept));
        assert_eq!(
            hub.deadlines.iter().cloned().collect::<Vec<_>>(),
            [(5, kept.clone(), 1)]
        );
    }

    /// A hub with no task, on a new store, with a recording sink.
    async fn manual() -> (
        tempfile::TempDir,
        crate::store::Store,
        Hub,
        std::sync::Arc<crate::events::RecordingSink>,
    ) {
        use std::sync::Arc;

        let dir = tempfile::tempdir().unwrap();
        let store = crate::store::Store::open(&dir.path().join(crate::store::DATABASE_FILE))
            .await
            .unwrap();
        let writer = store.take_hub_writer().unwrap();
        let sink = Arc::new(crate::events::RecordingSink::new());
        let hub = Hub::new(
            writer,
            store.clone(),
            Arc::new(NoLink),
            Arc::clone(&sink) as Arc<dyn crate::events::EventSink>,
            Arc::new(crate::clock::SystemClock),
        );
        (dir, store, hub, sink)
    }

    async fn agent_of(store: &crate::store::Store, room: &RoomId) -> Member {
        store
            .members(room)
            .await
            .unwrap()
            .into_iter()
            .find(|member| member.kind == MemberKind::Agent)
            .unwrap()
    }

    /// Design-m4 7.4: a dropped reply of `ClaimUrgent` returns the batch to
    /// `pending` with no attempt, and the UI gets the pending count before
    /// the claim again.
    #[tokio::test]
    async fn a_dropped_reply_of_the_urgent_claim_returns_the_deliveries() {
        use super::super::{HubCommand, PostOrigin};
        use crate::model::{DeliveryState, MessageDraft};

        let (dir, store, mut hub, sink) = manual().await;
        let repo = dir.path().to_str().unwrap().to_owned();
        let room = new_room(&mut hub, "billing", &repo).await;
        let a = agent_of(&store, &room).await;
        let (reply, answer) = tokio::sync::oneshot::channel();
        let draft = MessageDraft {
            to: vec![a.name.clone()],
            body: "stop now".into(),
            kind: None,
            reply_to: None,
            urgent: true,
        };
        hub.handle(HubCommand::Post {
            origin: PostOrigin::Human { room: room.clone() },
            draft,
            reply,
        })
        .await;
        let seq = answer.await.unwrap().unwrap().seq;
        sink.take();

        let (reply, answer) = tokio::sync::oneshot::channel();
        drop(answer);
        hub.handle(HubCommand::ClaimUrgent {
            member: a.id.clone(),
            input: InputId::from("steer-1"),
            reply,
        })
        .await;
        let delivery = store.deliveries(&room, seq).await.unwrap().remove(0);
        assert_eq!(delivery.state, DeliveryState::Pending);
        assert_eq!(delivery.attempts, 0);
        assert_eq!(delivery.input_id, None);
        let counts: Vec<u32> = sink
            .take()
            .into_iter()
            .filter_map(|event| match event {
                UiEvent::MemberChanged(view) if view.id == a.id => Some(view.pending_deliveries),
                _ => None,
            })
            .collect();
        assert_eq!(counts, [0, 1], "the claim, then the undo");
    }

    /// Design-m4 13.3: a brief or a prompt from before M4 over its limit
    /// does not block a change of another setting; a new text over the
    /// limit is refused.
    #[tokio::test]
    async fn a_stored_text_over_a_limit_does_not_block_another_change() {
        use super::super::validate::{MAX_BRIEF_BYTES, MAX_PROMPT_BYTES};
        use crate::model::{RoomPatch, RoomSettings};

        let (dir, store, mut hub, _sink) = manual().await;
        let repo = dir.path().to_str().unwrap().to_owned();
        let room = new_room(&mut hub, "billing", &repo).await;
        let a = agent_of(&store, &room).await;

        // The brief.
        let big = "b".repeat(MAX_BRIEF_BYTES + 1);
        hub.writer
            .update_room(&room, Some(&big), None)
            .await
            .unwrap();
        let settings = RoomSettings {
            depth_cap: RoomSettings::default().depth_cap.map(|cap| cap + 1),
            ..RoomSettings::default()
        };
        let patch = RoomPatch {
            brief: Some(big.clone()),
            settings: Some(settings),
        };
        hub.update_room(&room, patch).await.unwrap();
        assert_eq!(store.room(&room).await.unwrap().unwrap().settings, settings);
        let patch = RoomPatch {
            brief: Some(format!("{big}x")),
            settings: None,
        };
        let Err(error) = hub.update_room(&room, patch).await else {
            panic!("a new brief over the limit passed");
        };
        assert!(matches!(error, HubError::InvalidSettings(_)), "{error:?}");

        // The prompt.
        let stored = AgentSettings {
            prompt: "p".repeat(MAX_PROMPT_BYTES + 1),
            ..a.agent_settings()
        };
        hub.writer.edit_member(&a.id, &stored).await.unwrap();
        let other_model = AgentSettings {
            model: Some("another-model".into()),
            ..stored.clone()
        };
        hub.edit_member(&a.id, &other_model).await.unwrap();
        let longer = AgentSettings {
            prompt: format!("{}p", stored.prompt),
            ..other_model
        };
        let Err(error) = hub.edit_member(&a.id, &longer).await else {
            panic!("a new prompt over the limit passed");
        };
        assert!(matches!(error, HubError::InvalidSettings(_)), "{error:?}");
    }
}

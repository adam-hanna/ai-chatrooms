//! The updater (`docs/design-updater.md`, section 7.1): the hold on new work.
//!
//! Before the app installs an update and starts again, the update service
//! turns the hold on with `SetUpdateHold { on: true }`. Then no new work
//! starts, and each turn that runs ends normally, so that the restart loses
//! nothing. The hold is one flag of the hub, in memory only
//! (`Hub::update_hold`). A new hub task starts with no hold: a restart of the
//! app, also a crash, never keeps it.
//!
//! What the flag does, and where:
//!
//! | Path | During the hold | File |
//! | --- | --- | --- |
//! | `ClaimDeliveries` with a `pending` delivery | `Held(AppUpdate)` with no time, for each member, also the moderator; no room event; no budget pause | `guardrails.rs` (`claim_gate`), `actor.rs` |
//! | `ClaimUrgent` | `Nothing`: the urgent delivery stays `pending` for a normal turn after "off" | `members.rs` |
//! | `CreateRoom`, `SetRoomState` `Resume` and `Reopen`, `AddMember` | `AppUpdating` | `actor.rs`, `lifecycle.rs` |
//! | `ModeratorControl` `compact` and `restart` | `AppUpdating` (a tool error with the same text) | `control.rs` |
//! | The time limit of a gate item in a room with a moderator | parked; a new limit from "off" | `moderation.rs`, here |
//! | Posts, gate decisions, Continue, approvals, Pause, Close, Remove, `stop_turn`, settings, `FinishInputs`, `SetMemberStatus` | as with no hold | |
//!
//! The hold writes no message, no delivery and no room. Only the supervisor
//! writes the status `held` with the reason `app_update` of a member that a
//! claim held, as for each other hold reason, and `HubWriter::recover` gives
//! each agent its start status at the next start.
//!
//! The answer of `SetUpdateHold` is the list of the agents that still work
//! ([`Hub::working_members`]). It reads only stored rows: the hub never waits
//! for the supervisor.
//!
//! "Off" ends the hold also when a step after it fails: the flag goes off
//! first, then each parked gate item gets its new deadline (no read), then
//! the hub wakes each active agent of each room that is not closed. When the
//! read for the wakes fails, the next "off" tries the wakes again
//! (`Hub::wake_after_hold`).

use super::HubError;
use super::actor::{After, Hub};
use crate::model::{MemberId, MemberKind, MemberState, RoomState, WorkingMember};

impl Hub {
    /// `AppUpdating` while the hold on new work is on, else `Ok`.
    /// `command` names the refused command in the log.
    pub(super) fn refuse_during_hold(&self, command: &'static str) -> Result<(), HubError> {
        if self.update_hold {
            tracing::info!(command, "the hold on new work refused a command");
            return Err(HubError::AppUpdating);
        }
        Ok(())
    }

    /// `SetUpdateHold`. "On" sets the flag. "Off" clears it, gives each
    /// parked gate item a new deadline that starts now, and wakes each
    /// active agent of each room that is not closed (also a paused room, so
    /// that a member whose stored hold is `app_update` claims again and shows
    /// its real reason). A second "on" or "off" changes nothing. Each call
    /// answers with the agents that still work.
    ///
    /// The flag changes also when a read fails: "on" is the safe side, and
    /// "off" must always end the hold.
    pub(super) async fn set_update_hold(
        &mut self,
        on: bool,
    ) -> Result<(Vec<WorkingMember>, After), HubError> {
        let mut after = After::default();
        if on {
            if !self.update_hold {
                self.update_hold = true;
                tracing::info!("the hold on new work is on");
            }
        } else if self.update_hold || self.wake_after_hold {
            if self.update_hold {
                self.update_hold = false;
                tracing::info!(parked = self.parked.len(), "the hold on new work is off");
                self.release_parked();
            }
            // Both reads first: a failure sends no wake, and the next "off"
            // tries again.
            self.wake_after_hold = true;
            let wakes = self.hold_wakes().await?;
            let working = self.working_members().await?;
            self.wake_after_hold = false;
            after.wakes = wakes;
            return Ok((working, after));
        }
        let working = self.working_members().await?;
        Ok((working, after))
    }

    /// Each gate item that the hold parked gets the deadline "now plus the
    /// timeout of its room" (section 7.1: a new limit that starts at "off").
    fn release_parked(&mut self) {
        let now = self.clock.now();
        for ((room, seq), timeout) in std::mem::take(&mut self.parked) {
            self.deadlines
                .retain(|(_, of, at_seq)| !(*of == room && *at_seq == seq));
            self.deadlines
                .insert((now.saturating_add(timeout), room, seq));
        }
    }

    /// The wakes of "off": each active agent of each room that is not
    /// closed. A closed room has no actor.
    async fn hold_wakes(&self) -> Result<Vec<MemberId>, HubError> {
        let mut wakes = Vec::new();
        for room in self.store.rooms().await? {
            if room.state == RoomState::Closed {
                continue;
            }
            wakes.extend(
                self.store
                    .members(&room.id)
                    .await?
                    .into_iter()
                    .filter(|member| {
                        member.kind == MemberKind::Agent && member.removed_at.is_none()
                    })
                    .map(|member| member.id),
            );
        }
        Ok(wakes)
    }

    /// The answer of `SetUpdateHold` (section 7.1): each active agent, also
    /// the moderator, of each room that has an `in_turn` delivery or the
    /// stored state `starting`, `running`, `needs_approval` or `compacting`
    /// (the states of `guardrails::is_quiet`). The `in_turn` rows find a turn
    /// that the hub gave out and whose `running` status the supervisor did
    /// not write yet: such a member shows `running`. In the order of the
    /// rooms, then of the roster.
    ///
    /// The update service asks for it about every 2 s in `Waiting`, so it
    /// skips each closed room (review of PR #545, P3-4): a closed room has no
    /// actor, Close stops each one, and the install waits for the end of the
    /// core in any case. Each other room costs two reads (the roster and the
    /// `in_turn` recipients), plus one read of the rooms.
    pub(super) async fn working_members(&self) -> Result<Vec<WorkingMember>, HubError> {
        let mut working = Vec::new();
        for room in self.store.rooms().await? {
            if room.state == RoomState::Closed {
                continue;
            }
            let members = self.store.members(&room.id).await?;
            let slots = self.store.turn_slots(&room.id).await?;
            for member in members
                .iter()
                .filter(|member| member.kind == MemberKind::Agent && member.removed_at.is_none())
            {
                let state = member.status.state;
                let works = matches!(
                    state,
                    MemberState::Starting
                        | MemberState::Running
                        | MemberState::NeedsApproval
                        | MemberState::Compacting
                );
                if works || slots.contains(&member.id) {
                    working.push(WorkingMember {
                        room: room.name.clone(),
                        member: member.name.clone(),
                        state: if works { state } else { MemberState::Running },
                    });
                }
            }
        }
        Ok(working)
    }
}

#[cfg(test)]
mod tests {
    //! The hold tests of `docs/design-updater.md`, section 12.1, with the
    //! real store and a hub with no task: each test calls `handle` and the
    //! timer step itself, with a manual clock.

    use std::sync::{Arc, Mutex, PoisonError};

    use tokio::sync::oneshot;

    use super::super::{
        Claim, ControlAction, HubCommand, PostOrigin, Reply, SupervisorLink, test_moderator,
    };
    use super::*;
    use crate::clock::{ManualClock, WallClock};
    use crate::events::RecordingSink;
    use crate::model::{
        AgentSettings, CatchUp, CatchUpKind, ContextRequest, ContextTrigger, DecisionDraft,
        DeliveryState, Hold, HoldReason, InputId, Member, MemberStatus, MessageDraft, NewAgent,
        NewMember, NewRoom, PermissionPreset, ProviderId, RoomAction, RoomId, RoutingState, Seq,
        StopBy, TurnId, UnixMillis,
    };
    use crate::store::{DATABASE_FILE, InputOutcome, Store};

    const START: UnixMillis = 1_800_000_000_000;
    const MODERATOR: &str = "lead";

    /// A call of the hub to the supervisor.
    #[derive(Debug, Clone, PartialEq, Eq)]
    enum Signal {
        Added(MemberId),
        Wake(MemberId),
        Stop(MemberId),
        Context(MemberId),
        StopTurn(MemberId),
        Urgent(MemberId),
    }

    #[derive(Default)]
    struct Link(Mutex<Vec<Signal>>);

    impl Link {
        fn push(&self, signal: Signal) {
            self.0
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(signal);
        }

        fn take(&self) -> Vec<Signal> {
            std::mem::take(&mut *self.0.lock().unwrap_or_else(PoisonError::into_inner))
        }
    }

    impl SupervisorLink for Link {
        fn member_added(&self, member: MemberId) {
            self.push(Signal::Added(member));
        }
        fn wake(&self, member: MemberId) {
            self.push(Signal::Wake(member));
        }
        fn stop_member(&self, member: MemberId, _end_session: bool) {
            self.push(Signal::Stop(member));
        }
        fn context_request(
            &self,
            member: MemberId,
            _request: ContextRequest,
            _trigger: ContextTrigger,
        ) {
            self.push(Signal::Context(member));
        }
        fn stop_turn(&self, member: MemberId, _by: StopBy) {
            self.push(Signal::StopTurn(member));
        }
        fn urgent(&self, member: MemberId) {
            self.push(Signal::Urgent(member));
        }
    }

    struct Rig {
        dir: tempfile::TempDir,
        store: Store,
        hub: Hub,
        link: Arc<Link>,
        clock: Arc<ManualClock>,
    }

    impl Rig {
        async fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let clock = Arc::new(ManualClock::new(START));
            // The store stamps `created_at` with the clock of the hub.
            let store = Store::open_with_clock(
                &dir.path().join(DATABASE_FILE),
                Arc::clone(&clock) as Arc<dyn WallClock>,
            )
            .await
            .unwrap();
            let writer = store.take_hub_writer().unwrap();
            let link = Arc::new(Link::default());
            let hub = Hub::new(
                writer,
                store.clone(),
                Arc::clone(&link) as Arc<dyn SupervisorLink>,
                Arc::new(RecordingSink::new()),
                Arc::clone(&clock) as Arc<dyn WallClock>,
            );
            Self {
                dir,
                store,
                hub,
                link,
                clock,
            }
        }

        async fn call<T>(
            &mut self,
            command: impl FnOnce(Reply<T>) -> HubCommand,
        ) -> Result<T, HubError> {
            let (reply, answer) = oneshot::channel();
            assert!(self.hub.handle(command(reply)).await.is_none());
            answer.await.unwrap()
        }

        fn spec(&self, name: &str) -> NewRoom {
            NewRoom {
                name: name.to_owned(),
                brief: String::new(),
                repo_path: self.dir.path().to_str().unwrap().to_owned(),
                agents: ["impl", "review"].iter().map(|name| agent(name)).collect(),
                base_branch: None,
                settings: Default::default(),
                moderator: Some(test_moderator(MODERATOR)),
                full_auto: false,
            }
        }

        /// A room with the agents `impl` and `review` and the moderator
        /// `lead`, each with the stored state `idle`.
        async fn room(&mut self, name: &str) -> RoomId {
            let spec = self.spec(name);
            let room = self
                .call(|reply| HubCommand::CreateRoom { spec, reply })
                .await
                .unwrap()
                .room
                .id;
            for member in self.store.members(&room).await.unwrap() {
                if member.kind == MemberKind::Agent {
                    self.status(&member.id, MemberStatus::new(MemberState::Idle))
                        .await;
                }
            }
            self.link.take();
            room
        }

        async fn status(&mut self, member: &MemberId, status: MemberStatus) {
            let member = member.clone();
            self.call(|reply| HubCommand::SetMemberStatus {
                member,
                status,
                reply,
            })
            .await
            .unwrap();
        }

        async fn member(&self, room: &RoomId, name: &str) -> Member {
            self.store
                .members(room)
                .await
                .unwrap()
                .into_iter()
                .find(|member| member.name == name)
                .unwrap()
        }

        async fn id(&self, room: &RoomId, name: &str) -> MemberId {
            self.member(room, name).await.id
        }

        async fn hold(&mut self, on: bool) -> Vec<WorkingMember> {
            self.call(|reply| HubCommand::SetUpdateHold { on, reply })
                .await
                .unwrap()
        }

        async fn post(&mut self, origin: PostOrigin, to: &str) -> Seq {
            let draft = MessageDraft {
                to: vec![to.to_owned()],
                body: format!("a message to {to} at {}", self.clock.now()),
                kind: None,
                reply_to: None,
                urgent: false,
            };
            self.call(|reply| HubCommand::Post {
                origin,
                draft,
                reply,
            })
            .await
            .unwrap()
            .seq
        }

        async fn human_post(&mut self, room: &RoomId, to: &str) -> Seq {
            self.post(PostOrigin::Human { room: room.clone() }, to)
                .await
        }

        /// A message of the agent `from` to the agent `to`: a gate item of
        /// the moderator.
        async fn gated_post(&mut self, room: &RoomId, from: &str, to: &str) -> Seq {
            let from = self.id(room, from).await;
            self.post(PostOrigin::Member(from), to).await
        }

        async fn claim(&mut self, room: &RoomId, name: &str, input: &str) -> Claim {
            let member = self.id(room, name).await;
            let input = InputId::from(input);
            self.call(|reply| HubCommand::ClaimDeliveries {
                member,
                input,
                reply,
            })
            .await
            .unwrap()
        }

        async fn finish(&mut self, room: &RoomId, name: &str, input: &str) {
            let member = self.id(room, name).await;
            let inputs = vec![InputId::from(input)];
            let turn = Some(TurnId::from(format!("turn-{input}")));
            self.call(|reply| HubCommand::FinishInputs {
                member,
                inputs,
                turn,
                outcome: InputOutcome::Done,
                reply,
            })
            .await
            .unwrap();
        }

        async fn delivery_state(&self, room: &RoomId, seq: Seq, name: &str) -> DeliveryState {
            let id = self.id(room, name).await;
            self.store
                .deliveries(room, seq)
                .await
                .unwrap()
                .into_iter()
                .find(|delivery| delivery.recipient == id)
                .unwrap()
                .state
        }

        async fn routing(&self, room: &RoomId, seq: Seq) -> RoutingState {
            self.store
                .messages(room, Some(seq - 1), 1, None)
                .await
                .unwrap()
                .remove(0)
                .routing_state
        }

        async fn wakes(&self, room: &RoomId) -> Vec<String> {
            let mut names = Vec::new();
            for signal in self.link.take() {
                if let Signal::Wake(id) = signal {
                    let member = self.store.member(&id).await.unwrap().unwrap();
                    if member.room_id == *room {
                        names.push(member.name);
                    }
                }
            }
            names.sort();
            names
        }
    }

    fn agent(name: &str) -> NewAgent {
        NewAgent {
            about: String::new(),
            name: name.to_owned(),
            role: "worker".to_owned(),
            provider: ProviderId::from("test-provider"),
            model: None,
            effort: None,
            prompt: String::new(),
            is_moderator: false,
            worktree: false,
            permission_preset: PermissionPreset::FullAuto,
            context_policy: None,
            compact_threshold: None,
        }
    }

    fn app_update() -> Claim {
        Claim::Held(Hold {
            reason: HoldReason::AppUpdate,
            until: None,
        })
    }

    fn names(working: &[WorkingMember]) -> Vec<(String, &'static str)> {
        working
            .iter()
            .map(|member| (member.member.clone(), member.state.as_str()))
            .collect()
    }

    /// No turn starts between "on" and "off"; a post in this time is stored
    /// and its delivery stays `pending`; "off" wakes each member; the next
    /// claim delivers the message one time.
    #[tokio::test]
    async fn no_turn_starts_during_the_hold_and_off_delivers_each_message_once() {
        let mut rig = Rig::new().await;
        let room = rig.room("billing").await;
        assert!(rig.hold(true).await.is_empty(), "no agent works");
        let seq = rig.human_post(&room, "impl").await;
        assert_eq!(rig.routing(&room, seq).await, RoutingState::Addressed);
        assert_eq!(
            rig.delivery_state(&room, seq, "impl").await,
            DeliveryState::Pending
        );
        // The post wakes `impl` as always, and its claim is held.
        assert_eq!(rig.wakes(&room).await, ["impl"]);
        assert_eq!(rig.claim(&room, "impl", "in-1").await, app_update());
        assert_eq!(
            rig.delivery_state(&room, seq, "impl").await,
            DeliveryState::Pending
        );
        // The hold paused nothing and used no turn of the budget.
        let row = rig.store.room(&room).await.unwrap().unwrap();
        assert_eq!(row.state, RoomState::Running);
        assert_eq!(row.turns_used, 0);
        // A second "on" changes nothing.
        assert!(rig.hold(true).await.is_empty());
        assert_eq!(rig.claim(&room, "impl", "in-2").await, app_update());
        assert!(rig.wakes(&room).await.is_empty());

        // "Off" wakes each active agent, also the moderator.
        assert!(rig.hold(false).await.is_empty());
        assert_eq!(rig.wakes(&room).await, ["impl", MODERATOR, "review"]);
        let Claim::Batch(batch) = rig.claim(&room, "impl", "in-3").await else {
            panic!("the claim after the hold takes the batch");
        };
        assert_eq!(
            batch.items.iter().map(|item| item.seq).collect::<Vec<_>>(),
            [seq]
        );
        rig.finish(&room, "impl", "in-3").await;
        assert_eq!(
            rig.delivery_state(&room, seq, "impl").await,
            DeliveryState::Done
        );
        assert_eq!(rig.claim(&room, "impl", "in-4").await, Claim::Nothing);
        // A second "off" changes nothing and wakes nobody.
        assert!(rig.hold(false).await.is_empty());
        assert!(rig.wakes(&room).await.is_empty());
    }

    /// A batch that the hub gave out just before "on" is in the answer,
    /// also before the supervisor wrote `running`; its turn ends normally,
    /// and then the answer is empty. Each working state is in the answer.
    #[tokio::test]
    async fn the_answer_holds_each_agent_that_still_works() {
        let mut rig = Rig::new().await;
        let room = rig.room("billing").await;
        rig.human_post(&room, "impl").await;
        let Claim::Batch(_) = rig.claim(&room, "impl", "in-1").await else {
            panic!("the claim before the hold takes the batch");
        };
        // The stored state of `impl` is still `idle`.
        assert_eq!(
            names(&rig.hold(true).await),
            [("impl".to_owned(), MemberState::Running.as_str())]
        );
        rig.finish(&room, "impl", "in-1").await;
        assert!(rig.hold(true).await.is_empty());

        let review = rig.id(&room, "review").await;
        let lead = rig.id(&room, MODERATOR).await;
        for state in [
            MemberState::Starting,
            MemberState::Running,
            MemberState::NeedsApproval,
            MemberState::Compacting,
        ] {
            rig.status(&review, MemberStatus::new(state)).await;
            rig.status(&lead, MemberStatus::new(state)).await;
            let working = rig.hold(true).await;
            let mut got = names(&working);
            got.sort();
            assert_eq!(
                got,
                [
                    (MODERATOR.to_owned(), state.as_str()),
                    ("review".to_owned(), state.as_str())
                ],
                "{state:?}"
            );
            assert!(working.iter().all(|member| member.room == "billing"));
        }
        for state in [
            MemberState::Idle,
            MemberState::Held,
            MemberState::Error,
            MemberState::Stopped,
        ] {
            rig.status(&review, MemberStatus::new(state)).await;
            rig.status(&lead, MemberStatus::new(state)).await;
            assert!(rig.hold(true).await.is_empty(), "{state:?}");
        }
        // A removed agent does not count.
        rig.status(&review, MemberStatus::new(MemberState::Running))
            .await;
        rig.call(|reply| HubCommand::RemoveMember {
            member: review,
            reply,
        })
        .await
        .unwrap();
        assert!(rig.hold(true).await.is_empty());
    }

    /// The paths of section 7.1 that start work with no claim are refused
    /// with the one text, and the paths that stop work, read or decide are
    /// permitted. After "off" the refused paths work again.
    #[tokio::test]
    async fn the_hub_refuses_the_paths_that_start_work_and_permits_the_others() {
        let mut rig = Rig::new().await;
        let room = rig.room("billing").await;
        let closed = rig.room("closed").await;
        rig.call(|reply| HubCommand::SetRoomState {
            room: closed.clone(),
            action: RoomAction::Close,
            reply,
        })
        .await
        .unwrap();
        let lead = rig.id(&room, MODERATOR).await;
        rig.hold(true).await;

        let refused = |result: Result<_, HubError>, what: &str| match result {
            Err(HubError::AppUpdating) => {}
            other => panic!("{what}: {other:?}"),
        };
        let spec = rig.spec("new");
        refused(
            rig.call(|reply| HubCommand::CreateRoom { spec, reply })
                .await
                .map(|_| ()),
            "create_room",
        );
        let new_member = NewMember {
            agent: agent("late"),
            catch_up: CatchUp {
                kind: CatchUpKind::None,
                count: 0,
            },
            adopt: None,
        };
        let at = room.clone();
        refused(
            rig.call(|reply| HubCommand::AddMember {
                room: at,
                member: new_member,
                reply,
            })
            .await
            .map(|_| ()),
            "add_member",
        );
        let at = closed.clone();
        refused(
            rig.call(|reply| HubCommand::SetRoomState {
                room: at,
                action: RoomAction::Reopen,
                reply,
            })
            .await
            .map(|_| ()),
            "reopen",
        );
        for action in [
            ControlAction::Compact { keep: None },
            ControlAction::Restart,
        ] {
            let caller = lead.clone();
            refused(
                rig.call(|reply| HubCommand::ModeratorControl {
                    caller,
                    target: "impl".into(),
                    action,
                    reply,
                })
                .await
                .map(|_| ()),
                "moderator_control",
            );
        }
        assert_eq!(
            HubError::AppUpdating.to_string(),
            "The app is about to update. Try again after the restart."
        );
        assert!(
            !rig.link
                .take()
                .iter()
                .any(|signal| matches!(signal, Signal::Added(_) | Signal::Context(_))),
            "a refused path sends no signal"
        );

        // Permitted: Pause, then Resume is refused; a stop of a turn; a
        // post; a gate decision; new settings.
        let at = room.clone();
        rig.call(|reply| HubCommand::SetRoomState {
            room: at,
            action: RoomAction::Pause,
            reply,
        })
        .await
        .unwrap();
        let at = room.clone();
        refused(
            rig.call(|reply| HubCommand::SetRoomState {
                room: at,
                action: RoomAction::Resume,
                reply,
            })
            .await
            .map(|_| ()),
            "resume",
        );
        let impl_id = rig.id(&room, "impl").await;
        rig.status(&impl_id, MemberStatus::new(MemberState::Running))
            .await;
        let caller = lead.clone();
        rig.call(|reply| HubCommand::ModeratorControl {
            caller,
            target: "impl".into(),
            action: ControlAction::StopTurn,
            reply,
        })
        .await
        .unwrap();
        assert!(rig.link.take().contains(&Signal::StopTurn(impl_id.clone())));
        let seq = rig.gated_post(&room, "impl", "review").await;
        let at = room.clone();
        rig.call(|reply| HubCommand::Decide {
            origin: PostOrigin::Human { room: at.clone() },
            room: at,
            seq,
            decision: DecisionDraft::Allow,
            reply,
        })
        .await
        .unwrap();
        assert_eq!(
            rig.delivery_state(&room, seq, "review").await,
            DeliveryState::Pending,
            "the allowed message waits for the end of the hold"
        );
        // After "off" each refused path works.
        rig.hold(false).await;
        let at = room.clone();
        rig.call(|reply| HubCommand::SetRoomState {
            room: at,
            action: RoomAction::Resume,
            reply,
        })
        .await
        .unwrap();
        let at = closed.clone();
        rig.call(|reply| HubCommand::SetRoomState {
            room: at,
            action: RoomAction::Reopen,
            reply,
        })
        .await
        .unwrap();
        let spec = rig.spec("new");
        rig.call(|reply| HubCommand::CreateRoom { spec, reply })
            .await
            .unwrap();
        rig.status(&impl_id, MemberStatus::new(MemberState::Idle))
            .await;
        let caller = lead.clone();
        rig.call(|reply| HubCommand::ModeratorControl {
            caller,
            target: "impl".into(),
            action: ControlAction::Restart,
            reply,
        })
        .await
        .unwrap();
    }

    /// An urgent claim during the hold takes nothing: the running turn gets
    /// no new work. The urgent delivery stays `pending`, and the claim after
    /// "off" delivers it one time.
    #[tokio::test]
    async fn an_urgent_claim_takes_nothing_during_the_hold() {
        let mut rig = Rig::new().await;
        let room = rig.room("billing").await;
        rig.human_post(&room, "impl").await;
        let Claim::Batch(_) = rig.claim(&room, "impl", "in-1").await else {
            panic!("the turn before the hold");
        };
        rig.hold(true).await;
        let draft = MessageDraft {
            to: vec!["impl".into()],
            body: "stop and look at this".into(),
            kind: None,
            reply_to: None,
            urgent: true,
        };
        let origin = PostOrigin::Human { room: room.clone() };
        let seq = rig
            .call(|reply| HubCommand::Post {
                origin,
                draft,
                reply,
            })
            .await
            .unwrap()
            .seq;
        let member = rig.id(&room, "impl").await;
        let urgent = rig
            .call(|reply| HubCommand::ClaimUrgent {
                member,
                input: InputId::from("steer-1"),
                reply,
            })
            .await
            .unwrap();
        assert_eq!(urgent, Claim::Nothing);
        assert_eq!(
            rig.delivery_state(&room, seq, "impl").await,
            DeliveryState::Pending
        );
        rig.finish(&room, "impl", "in-1").await;
        assert_eq!(rig.claim(&room, "impl", "in-2").await, app_update());
        rig.hold(false).await;
        let Claim::Batch(batch) = rig.claim(&room, "impl", "in-3").await else {
            panic!("the claim after the hold");
        };
        assert_eq!(
            batch.items.iter().map(|item| item.seq).collect::<Vec<_>>(),
            [seq]
        );
    }

    /// A moderator with a gate item is held too, and the gate escalates no
    /// item during the hold. At "off" an item whose limit passed gets a new
    /// limit that starts at "off"; the moderator can then decide it.
    #[tokio::test]
    async fn the_gate_waits_during_the_hold_and_a_passed_limit_starts_again_at_off() {
        let mut rig = Rig::new().await;
        let room = rig.room("billing").await;
        let timeout = UnixMillis::from(
            rig.store
                .room(&room)
                .await
                .unwrap()
                .unwrap()
                .settings
                .routing_timeout_secs,
        ) * 1000;
        let first = rig.gated_post(&room, "impl", "review").await;
        assert_eq!(rig.routing(&room, first).await, RoutingState::NeedsRouting);
        rig.hold(true).await;
        // A second gate item during the hold.
        rig.clock.advance(1_000);
        let second = rig.gated_post(&room, "review", "impl").await;
        assert_eq!(rig.claim(&room, MODERATOR, "in-1").await, app_update());

        // Both limits pass during the hold: nothing escalates.
        rig.clock.advance(timeout + 5_000);
        rig.hub.on_deadline().await;
        for seq in [first, second] {
            assert_eq!(rig.routing(&room, seq).await, RoutingState::NeedsRouting);
        }
        assert!(rig.hub.deadlines.is_empty());
        assert_eq!(rig.hub.parked.len(), 2);

        // "Off": a new limit from now for each one.
        let off = rig.clock.now();
        rig.hold(false).await;
        assert!(rig.hub.parked.is_empty());
        assert_eq!(
            rig.hub.deadlines.iter().cloned().collect::<Vec<_>>(),
            [
                (off + timeout, room.clone(), first),
                (off + timeout, room.clone(), second)
            ]
        );
        assert!(rig.wakes(&room).await.contains(&MODERATOR.to_owned()));
        // The moderator decides the first one in time.
        let Claim::Batch(batch) = rig.claim(&room, MODERATOR, "in-2").await else {
            panic!("the moderator claims its gate items after the hold");
        };
        assert_eq!(
            batch.items.iter().map(|item| item.seq).collect::<Vec<_>>(),
            [first, second]
        );
        let lead = rig.id(&room, MODERATOR).await;
        let at = room.clone();
        rig.call(|reply| HubCommand::Decide {
            origin: PostOrigin::Member(lead),
            room: at,
            seq: first,
            decision: DecisionDraft::Allow,
            reply,
        })
        .await
        .unwrap();
        rig.finish(&room, MODERATOR, "in-2").await;
        // The second one escalates only at its new limit.
        rig.clock.set(off + timeout - 1);
        rig.hub.on_deadline().await;
        assert_eq!(rig.routing(&room, second).await, RoutingState::NeedsRouting);
        rig.clock.set(off + timeout);
        rig.hub.on_deadline().await;
        assert_eq!(rig.routing(&room, second).await, RoutingState::NeedsHuman);
        assert_ne!(rig.routing(&room, first).await, RoutingState::NeedsHuman);
    }

    /// A decision during the hold drops the parked item; a Close drops each
    /// parked item of the room.
    #[tokio::test]
    async fn a_decision_or_a_close_drops_a_parked_item() {
        let mut rig = Rig::new().await;
        let room = rig.room("billing").await;
        let first = rig.gated_post(&room, "impl", "review").await;
        let second = rig.gated_post(&room, "review", "impl").await;
        rig.hold(true).await;
        rig.clock.advance(3_600_000);
        rig.hub.on_deadline().await;
        assert_eq!(rig.hub.parked.len(), 2);
        let at = room.clone();
        rig.call(|reply| HubCommand::Decide {
            origin: PostOrigin::Human { room: at.clone() },
            room: at,
            seq: first,
            decision: DecisionDraft::Allow,
            reply,
        })
        .await
        .unwrap();
        assert_eq!(
            rig.hub.parked.keys().cloned().collect::<Vec<_>>(),
            [(room.clone(), second)]
        );
        let at = room.clone();
        rig.call(|reply| HubCommand::SetRoomState {
            room: at,
            action: RoomAction::Close,
            reply,
        })
        .await
        .unwrap();
        assert!(rig.hub.parked.is_empty());
        // A closed room is not in the answer, whatever its rows say.
        let impl_id = rig.id(&room, "impl").await;
        rig.status(&impl_id, MemberStatus::new(MemberState::Running))
            .await;
        assert!(rig.hold(true).await.is_empty());
        rig.link.take();
        rig.hold(false).await;
        assert!(rig.hub.deadlines.is_empty());
        assert!(
            rig.wakes(&room).await.is_empty(),
            "a closed room gets no wake"
        );
    }

    /// A claim in a paused room during the hold is held for the update; the
    /// wake of "off" reaches the paused room too, so that the next claim
    /// shows the real reason.
    #[tokio::test]
    async fn off_wakes_the_agents_of_a_paused_room() {
        let mut rig = Rig::new().await;
        let room = rig.room("billing").await;
        rig.human_post(&room, "impl").await;
        let at = room.clone();
        rig.call(|reply| HubCommand::SetRoomState {
            room: at,
            action: RoomAction::Pause,
            reply,
        })
        .await
        .unwrap();
        rig.hold(true).await;
        assert_eq!(rig.claim(&room, "impl", "in-1").await, app_update());
        rig.link.take();
        rig.hold(false).await;
        assert_eq!(rig.wakes(&room).await, ["impl", MODERATOR, "review"]);
        assert_eq!(
            rig.claim(&room, "impl", "in-2").await,
            Claim::Held(Hold {
                reason: HoldReason::RoomPaused,
                until: None,
            })
        );
    }

    /// The supervisor writes the status `held` with the reason
    /// `app_update`; the next start (`recover`) gives the member its start
    /// status, and the new hub has no hold.
    #[tokio::test]
    async fn recover_clears_a_stored_app_update_hold_and_a_new_hub_has_no_hold() {
        let mut rig = Rig::new().await;
        let room = rig.room("billing").await;
        rig.human_post(&room, "impl").await;
        rig.hold(true).await;
        let member = rig.id(&room, "impl").await;
        let held = MemberStatus {
            hold: Some(Hold {
                reason: HoldReason::AppUpdate,
                until: None,
            }),
            ..MemberStatus::new(MemberState::Held)
        };
        rig.status(&member, held.clone()).await;
        assert_eq!(rig.member(&room, "impl").await.status, held);

        // The app stops during the hold, and starts again.
        let Rig {
            dir,
            store,
            mut hub,
            link,
            clock,
        } = rig;
        hub.writer.recover().await.unwrap();
        let mut hub = Hub::new(
            hub.writer,
            store.clone(),
            Arc::clone(&link) as Arc<dyn SupervisorLink>,
            Arc::new(RecordingSink::new()),
            Arc::clone(&clock) as Arc<dyn WallClock>,
        );
        assert!(!hub.update_hold);
        let status = store.member(&member).await.unwrap().unwrap().status;
        assert_eq!(status.state, MemberState::Starting);
        assert_eq!(status.hold, None);
        // The new hub delivers the message.
        let (reply, answer) = oneshot::channel();
        hub.handle(HubCommand::ClaimDeliveries {
            member,
            input: InputId::from("in-1"),
            reply,
        })
        .await;
        assert!(matches!(answer.await.unwrap().unwrap(), Claim::Batch(_)));
        drop(dir);
    }

    /// The routing timeout of the room in milliseconds.
    async fn timeout_of(rig: &Rig, room: &RoomId) -> UnixMillis {
        UnixMillis::from(
            rig.store
                .room(room)
                .await
                .unwrap()
                .unwrap()
                .settings
                .routing_timeout_secs,
        ) * 1000
    }

    /// Makes `room` a room with no active moderator, as a room of an
    /// earlier version: the hub reads `is_moderator` from the store.
    async fn drop_moderator(rig: &Rig, room: &RoomId) {
        use sqlx::ConnectOptions;
        let mut conn = sqlx::sqlite::SqliteConnectOptions::new()
            .filename(rig.dir.path().join(DATABASE_FILE))
            .connect()
            .await
            .unwrap();
        sqlx::query("UPDATE members SET is_moderator = 0 WHERE room_id = ? AND name = ?")
            .bind(room.as_str())
            .bind(MODERATOR)
            .execute(&mut conn)
            .await
            .unwrap();
    }

    /// A new hub on the same store, as at the next start of the app, with
    /// `after_update` of [`super::super::HubStart`]. It arms the deadlines
    /// as `run` does before its first command.
    async fn restart(rig: Rig, after_update: bool) -> Rig {
        let Rig {
            dir,
            store,
            hub,
            link,
            clock,
        } = rig;
        let mut hub = Hub::new(
            hub.writer,
            store.clone(),
            Arc::clone(&link) as Arc<dyn SupervisorLink>,
            Arc::new(RecordingSink::new()),
            Arc::clone(&clock) as Arc<dyn WallClock>,
        );
        hub.after_update = after_update;
        hub.arm_deadlines().await;
        Rig {
            dir,
            store,
            hub,
            link,
            clock,
        }
    }

    /// Review of PR #545, P2-1: at the first start after an update, a gate
    /// item of a room with a moderator whose limit passed gets a new limit
    /// from the start; an item whose limit did not pass keeps it; a room
    /// with no moderator escalates at once. At a normal start each passed
    /// limit escalates at once, as before.
    #[tokio::test]
    async fn after_an_update_a_passed_gate_limit_starts_again_at_the_start() {
        for after_update in [true, false] {
            let mut rig = Rig::new().await;
            let moderated = rig.room("moderated").await;
            let earlier = rig.room("earlier").await;
            let timeout = timeout_of(&rig, &moderated).await;
            let passed = rig.gated_post(&moderated, "impl", "review").await;
            let other = rig.gated_post(&earlier, "impl", "review").await;
            rig.hold(true).await;
            rig.clock.advance(timeout - 10_000);
            let late = rig.gated_post(&moderated, "review", "impl").await;
            rig.clock.advance(20_000);
            drop_moderator(&rig, &earlier).await;

            // The app installs the update and starts again.
            let start = rig.clock.now();
            let mut rig = restart(rig, after_update).await;
            assert!(!rig.hub.update_hold);
            let at = |room: &RoomId, seq: Seq| {
                rig.hub
                    .deadlines
                    .iter()
                    .find(|(_, of, at_seq)| of == room && *at_seq == seq)
                    .map(|(at, _, _)| *at)
            };
            let first = if after_update {
                start + timeout
            } else {
                START + timeout
            };
            assert_eq!(at(&moderated, passed), Some(first), "{after_update}");
            assert_eq!(
                at(&moderated, late),
                Some(start + timeout - 20_000),
                "{after_update}"
            );
            assert_eq!(at(&earlier, other), Some(start), "{after_update}");

            rig.hub.on_deadline().await;
            assert_eq!(rig.routing(&earlier, other).await, RoutingState::NeedsHuman);
            let expected = if after_update {
                RoutingState::NeedsRouting
            } else {
                RoutingState::NeedsHuman
            };
            assert_eq!(
                rig.routing(&moderated, passed).await,
                expected,
                "{after_update}"
            );
            assert_eq!(
                rig.routing(&moderated, late).await,
                RoutingState::NeedsRouting
            );
            if after_update {
                rig.clock.set(start + timeout);
                rig.hub.on_deadline().await;
                assert_eq!(
                    rig.routing(&moderated, passed).await,
                    RoutingState::NeedsHuman
                );
            }
        }
    }

    /// Review of PR #545, P3-3 (mutation M6): during the hold, a gate item of
    /// a room with no moderator is not set aside: it goes to the human at
    /// its time limit, as with no hold.
    #[tokio::test]
    async fn a_room_with_no_moderator_does_not_set_items_aside_during_the_hold() {
        let mut rig = Rig::new().await;
        let room = rig.room("earlier").await;
        let timeout = timeout_of(&rig, &room).await;
        let seq = rig.gated_post(&room, "impl", "review").await;
        drop_moderator(&rig, &room).await;
        rig.hold(true).await;
        rig.clock.advance(timeout);
        rig.hub.on_deadline().await;
        assert!(rig.hub.parked.is_empty());
        assert_eq!(rig.routing(&room, seq).await, RoutingState::NeedsHuman);
    }

    /// Edit (`EditMember`) is refused by its command, not by the hub
    /// (section 7.1): the hub keeps it, so that a command that read the flag
    /// just before "on" still works.
    #[tokio::test]
    async fn the_hub_keeps_the_paths_that_the_commands_refuse() {
        let mut rig = Rig::new().await;
        let room = rig.room("billing").await;
        rig.hold(true).await;
        let member = rig.member(&room, "impl").await;
        let settings = AgentSettings {
            prompt: "a new prompt".into(),
            ..member.agent_settings()
        };
        let id = member.id.clone();
        rig.call(|reply| HubCommand::EditMember {
            member: id,
            settings,
            reply,
        })
        .await
        .unwrap();
    }
}

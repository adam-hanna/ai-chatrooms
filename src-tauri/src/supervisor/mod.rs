//! The supervisor: one actor for each agent member (PRD 8; `docs/design.md`,
//! section 4.2).
//!
//! The manager owns a map from `MemberId` to the inbox of a member actor. A
//! member actor owns one `Box<dyn AgentDriver>`, the receiver of its events and
//! its state machine. It is the only code that calls that driver, and its
//! member runs one turn at a time. The supervisor is Rust code, not an LLM.
//!
//! This file is the contract (`docs/design.md`, section 4.2;
//! `docs/design-m2.md`, section 6; `docs/design-m3.md`, section 6).
//! `machine/` holds the state machine, `actor/` and `manager.rs` the tasks,
//! `turn_input.rs` and `card.rs` the texts, `models.rs` the model list and
//! `sessions.rs` the session list. The M3 hook files of `machine/` and
//! `actor/` hold the M3 rows (`docs/design-m3.md`, section 6.3), and
//! `steer.rs` in each the M4 rows of the steer (`docs/design-m4.md`, section
//! 7.6). M4 adds `forget_room` and `release_key_route` (sections 6.3 and 8.3):
//! the manager answers both from a waiter, never from a wait in its loop.
//! Provider names stay out of this module: a `ProviderId` is data, and
//! `release_key_route` only compares IDs.
//!
//! M5 (`docs/design-m5.md`, section 10.2): `member_replaced` of
//! [`SupervisorLink`]. The manager revokes the bus token of the member, stops
//! its actor with `end_session: false` and starts a new actor when the old
//! one ended. The new actor ends the old session row (the start fact of
//! `actor/`).

use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;

use tokio::sync::{mpsc, oneshot};

use crate::bus_mcp::BusEndpoints;
use crate::cli_env::ProviderService;
use crate::drivers::ModelList;
use crate::events::EventSink;
use crate::hub::{HubHandle, SupervisorLink};
use crate::model::{
    ApprovalAnswer, ApprovalId, ContextRequest, ContextTrigger, MemberId, ProviderId, RoomId,
    SessionId, SessionOption, StopBy,
};
use crate::process::ProcessSpawner;
use crate::state::CoreToken;
use crate::store::Store;
use crate::worktree::Git;

pub mod actor;
pub mod card;
pub mod machine;
pub mod manager;
pub mod models;
pub mod sessions;
pub mod turn_input;

pub use manager::spawn_supervisor;

/// The capacity of the inbox of one member actor.
pub const MEMBER_INBOX_CAPACITY: usize = 32;

/// The reply channel of a command.
pub type Reply<T> = oneshot::Sender<Result<T, SupervisorError>>;

/// A command to the supervisor manager.
#[derive(Debug)]
pub enum SupervisorCommand {
    MemberAdded(MemberId),
    Wake(MemberId),
    Retry {
        member: MemberId,
        reply: oneshot::Sender<Result<(), SupervisorError>>,
    },
    Shutdown {
        reply: oneshot::Sender<()>,
    },
    // M2 (`docs/design-m2.md`, section 6.1).
    /// Stop the actor of the member. `end_session`: the member is removed.
    StopMember {
        member: MemberId,
        end_session: bool,
    },
    /// The models of a provider for the agent form (`docs/design-m2.md`,
    /// section 6.6). `refresh: true` reads them again.
    ListModels {
        provider: ProviderId,
        refresh: bool,
        reply: oneshot::Sender<Result<ModelList, SupervisorError>>,
    },
    // M3 (`docs/design-m3.md`, section 6.1).
    /// The answer of the human to a request. The manager finds the member
    /// from the store row.
    AnswerApproval {
        approval: ApprovalId,
        answer: ApprovalAnswer,
        reply: Reply<()>,
    },
    /// A rule of the member was revoked: the actor reads the rules again.
    RulesChanged(MemberId),
    /// A compaction or a restart (section 8.2).
    Context {
        member: MemberId,
        request: ContextRequest,
        trigger: ContextTrigger,
        reply: Reply<()>,
    },
    /// Stop turn (section 10.2). #459 (`docs/design-agent-view.md`,
    /// section 6.4): `by` is the human or the moderator.
    StopTurn {
        member: MemberId,
        by: StopBy,
        reply: Reply<()>,
    },
    /// Start fresh (section 9.4).
    StartFresh {
        member: MemberId,
        reply: Reply<()>,
    },
    /// The settings of the member changed (section 10.1).
    MemberEdited(MemberId),
    /// #493 (`docs/design-agent-view.md`, section 4.2): the view "Agents"
    /// opened in the middle of a turn.
    SendOpenPart {
        member: MemberId,
        reply: Reply<()>,
    },
    /// The sessions of a provider in a folder (section 9.1).
    ListSessions {
        provider: ProviderId,
        cwd: PathBuf,
        reply: Reply<Vec<SessionOption>>,
    },
    /// One session by its vendor ID (section 9.2).
    DescribeSession {
        provider: ProviderId,
        id: SessionId,
        reply: Reply<SessionOption>,
    },
    // M4 (`docs/design-m4.md`, sections 6.3, 7.4 and 8.3).
    /// `SupervisorLink::urgent`: goes to the actor as `MemberCommand::Urgent`.
    Urgent(MemberId),
    /// Delete room, step 1: stop and forget each task of these members.
    ForgetRoom {
        room: RoomId,
        members: Vec<MemberId>,
        reply: Reply<()>,
    },
    /// The opt-in of the API-key route of a provider went off, or its login
    /// came back: each actor gets `MemberCommand::ReleaseKeyRoute`.
    ReleaseKeyRoute {
        provider: ProviderId,
        reply: Reply<()>,
    },
    // M5 (`docs/design-m5.md`, section 10.2).
    /// `SupervisorLink::member_replaced`: the four steps of the manager.
    MemberReplaced(MemberId),
}

/// The inbox of one member actor.
#[derive(Debug)]
pub enum MemberCommand {
    Wake,
    Retry,
    Shutdown {
        reply: oneshot::Sender<()>,
    },
    /// M2: stop this member while the app runs (`docs/design-m2.md`, section
    /// 6.2).
    Stop {
        end_session: bool,
    },
    // M3 (`docs/design-m3.md`, section 6.1).
    Answer {
        approval: ApprovalId,
        answer: ApprovalAnswer,
        reply: Reply<()>,
    },
    RulesChanged,
    Context {
        request: ContextRequest,
        trigger: ContextTrigger,
        reply: Reply<()>,
    },
    /// #459: `by` is the human or the moderator. Issue 4 of #459 makes the
    /// actor read it.
    StopTurn {
        by: StopBy,
        reply: Reply<()>,
    },
    StartFresh {
        reply: Reply<()>,
    },
    /// The actor reads the member row and gives `Input::Edited`.
    Edited,
    /// #493: the actor sends the open part of the text or of the thinking
    /// summary as one activity with `whole`, and answers after it.
    SendOpenPart {
        reply: Reply<()>,
    },
    // M4 (`docs/design-m4.md`, section 7.6).
    /// An urgent message for the member is committed.
    Urgent,
    /// Section 6.3: the API-key route of `provider` ends. An actor of
    /// another provider answers at once; else it answers after the step that
    /// set `release_owed`.
    ReleaseKeyRoute {
        provider: ProviderId,
        reply: oneshot::Sender<()>,
    },
    /// #431, issue #566 (`docs/design-agent-identity.md`, section 7.5): the
    /// bus refused a request of the member after the seal, with the class
    /// `InTree` or `Unknown`. The actor shows one member warning for each
    /// bus token. It is no input of the machine: it changes no state.
    PeerRefused(crate::bus_mcp::RefusedOwner),
}

/// The text of [`SupervisorError::NotRecorded`] for the human (#577). The
/// tray shows it after "The answer was not sent: ".
fn not_recorded_text(rule: bool) -> &'static str {
    if rule {
        "the app could not save the answer. The agent did not get it, and the app kept no rule. \
         The request is still open: answer it again."
    } else {
        "the app could not save the answer. The agent did not get it. \
         The request is still open: answer it again."
    }
}

/// An error of the supervisor.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SupervisorError {
    /// The supervisor manager stopped.
    #[error("the supervisor stopped")]
    Stopped,
    /// No actor runs for this member.
    #[error("no agent runs for member {0}")]
    UnknownMember(MemberId),
    /// The step is not written yet: the stubs of the M2 contracts (#213).
    /// The variant is permanent, as `StoreError::NotImplemented`.
    #[error("the supervisor step is not implemented")]
    NotImplemented,
    /// The model list of a provider failed. The text is for the user.
    #[error("{0}")]
    Provider(String),
    // M3 (`docs/design-m3.md`, section 6.1).
    /// Stop turn with no turn that runs.
    #[error("the agent runs no turn that can be stopped")]
    NotRunning,
    /// An answer to a request that is not open.
    #[error("this request ended before the answer")]
    NotAnswerable,
    /// #499: an "Always allow" answer with a choice that the core did not
    /// offer for this request. The request stays open.
    #[error("this choice of Always allow was not offered for this request")]
    NotOffered,
    /// #577: the store did not write the answer of the human. The agent got
    /// no answer, and with "Always allow" (`rule`) no rule exists. The
    /// machine opened the request again in the same step, before this
    /// reply.
    #[error("{}", not_recorded_text(*.rule))]
    NotRecorded {
        /// The answer was "Always allow".
        rule: bool,
    },
    /// The driver of the member does not have the capability.
    #[error("the agent does not support {0}")]
    Unsupported(&'static str),
    // M4 (`docs/design-m4.md`, section 6.3).
    /// `release_key_route`: the count of actors that did not answer in
    /// `Limits::start`. Each one still gets the command in its inbox.
    #[error("{0} agents did not confirm in time")]
    Timeout(usize),
}

/// The handle of the supervisor manager. Clones send to the same manager.
///
/// The channel is unbounded: each command is a small signal, and the hub must
/// never wait for it.
#[derive(Debug, Clone)]
pub struct SupervisorHandle {
    tx: mpsc::UnboundedSender<SupervisorCommand>,
}

impl SupervisorLink for SupervisorHandle {
    fn member_added(&self, member: MemberId) {
        if self
            .tx
            .send(SupervisorCommand::MemberAdded(member))
            .is_err()
        {
            tracing::debug!("the supervisor stopped; member_added is dropped");
        }
    }

    fn wake(&self, member: MemberId) {
        if self.tx.send(SupervisorCommand::Wake(member)).is_err() {
            tracing::debug!("the supervisor stopped; wake is dropped");
        }
    }

    fn stop_member(&self, member: MemberId, end_session: bool) {
        if self
            .tx
            .send(SupervisorCommand::StopMember {
                member,
                end_session,
            })
            .is_err()
        {
            tracing::debug!("the supervisor stopped; stop_member is dropped");
        }
    }

    fn member_edited(&self, member: MemberId) {
        if self
            .tx
            .send(SupervisorCommand::MemberEdited(member))
            .is_err()
        {
            tracing::debug!("the supervisor stopped; member_edited is dropped");
        }
    }

    /// The hub does not wait: the reply of the actor is dropped.
    fn context_request(&self, member: MemberId, request: ContextRequest, trigger: ContextTrigger) {
        let (reply, _answer) = oneshot::channel();
        if self
            .tx
            .send(SupervisorCommand::Context {
                member,
                request,
                trigger,
                reply,
            })
            .is_err()
        {
            tracing::debug!("the supervisor stopped; context_request is dropped");
        }
    }

    /// M4 (`docs/design-m4.md`, section 7.4). Never waits.
    fn urgent(&self, member: MemberId) {
        if self.tx.send(SupervisorCommand::Urgent(member)).is_err() {
            tracing::debug!("the supervisor stopped; urgent is dropped");
        }
    }

    /// M5 (`docs/design-m5.md`, section 10.2). Never waits: the manager does
    /// the steps of a replace in its loop.
    fn member_replaced(&self, member: MemberId) {
        if self
            .tx
            .send(SupervisorCommand::MemberReplaced(member))
            .is_err()
        {
            tracing::debug!("the supervisor stopped; member_replaced is dropped");
        }
    }

    /// #459 (`docs/design-agent-view.md`, section 6.3). Never waits: nobody
    /// reads the reply, as for `context_request`. A stop that comes after
    /// the turn ended does nothing.
    fn stop_turn(&self, member: MemberId, by: StopBy) {
        let (reply, _answer) = oneshot::channel();
        if self
            .tx
            .send(SupervisorCommand::StopTurn { member, by, reply })
            .is_err()
        {
            tracing::debug!("the supervisor stopped; stop_turn is dropped");
        }
    }
}

impl SupervisorHandle {
    /// Starts a member in the state `error` again.
    ///
    /// # Errors
    ///
    /// Returns a [`SupervisorError`].
    pub async fn retry(&self, member: MemberId) -> Result<(), SupervisorError> {
        let (reply, answer) = oneshot::channel();
        self.tx
            .send(SupervisorCommand::Retry { member, reply })
            .map_err(|_| SupervisorError::Stopped)?;
        answer.await.map_err(|_| SupervisorError::Stopped)?
    }

    /// The models of a provider (`docs/design-m2.md`, section 6.6). M4:
    /// with the mark of the fallback list (`docs/design-m4.md`, section
    /// 5.4).
    ///
    /// # Errors
    ///
    /// Returns a [`SupervisorError`].
    pub async fn list_models(
        &self,
        provider: ProviderId,
        refresh: bool,
    ) -> Result<ModelList, SupervisorError> {
        let (reply, answer) = oneshot::channel();
        self.tx
            .send(SupervisorCommand::ListModels {
                provider,
                refresh,
                reply,
            })
            .map_err(|_| SupervisorError::Stopped)?;
        answer.await.map_err(|_| SupervisorError::Stopped)?
    }

    /// Sends one command with a reply and waits for the answer.
    async fn request<T>(
        &self,
        command: impl FnOnce(Reply<T>) -> SupervisorCommand,
    ) -> Result<T, SupervisorError> {
        let (reply, answer) = oneshot::channel();
        self.tx
            .send(command(reply))
            .map_err(|_| SupervisorError::Stopped)?;
        answer.await.map_err(|_| SupervisorError::Stopped)?
    }

    /// The answer of the human to a request (`docs/design-m3.md`, section
    /// 7.3). `Ok` tells that the store wrote the answer, and for "Always
    /// allow" also its rule, in the same row (#577).
    ///
    /// # Errors
    ///
    /// Returns a [`SupervisorError`].
    pub async fn answer_approval(
        &self,
        approval: ApprovalId,
        answer: ApprovalAnswer,
    ) -> Result<(), SupervisorError> {
        self.request(|reply| SupervisorCommand::AnswerApproval {
            approval,
            answer,
            reply,
        })
        .await
    }

    /// A rule of the member was revoked (section 7.2). Returns at once.
    pub fn rules_changed(&self, member: MemberId) {
        if self
            .tx
            .send(SupervisorCommand::RulesChanged(member))
            .is_err()
        {
            tracing::debug!("the supervisor stopped; rules_changed is dropped");
        }
    }

    /// A compaction or a restart of the human (section 8.2).
    ///
    /// # Errors
    ///
    /// Returns a [`SupervisorError`].
    pub async fn context(
        &self,
        member: MemberId,
        request: ContextRequest,
        trigger: ContextTrigger,
    ) -> Result<(), SupervisorError> {
        self.request(|reply| SupervisorCommand::Context {
            member,
            request,
            trigger,
            reply,
        })
        .await
    }

    /// Stop turn of the human (section 10.2): `StopBy::Human`.
    ///
    /// # Errors
    ///
    /// Returns a [`SupervisorError`].
    pub async fn stop_turn(&self, member: MemberId) -> Result<(), SupervisorError> {
        self.request(|reply| SupervisorCommand::StopTurn {
            member,
            by: StopBy::Human,
            reply,
        })
        .await
    }

    /// #493 (`docs/design-agent-view.md`, section 4.2): the actor sends the
    /// open part of the text or of the thinking summary from its start, as one
    /// activity with `whole`. It goes through the lane of the other activities,
    /// so it has its place in their order. With no open part, it sends nothing.
    ///
    /// # Errors
    ///
    /// Returns a [`SupervisorError`]. `UnknownMember` and `NotRunning`: no
    /// turn of the member runs.
    pub async fn send_open_part(&self, member: MemberId) -> Result<(), SupervisorError> {
        self.request(|reply| SupervisorCommand::SendOpenPart { member, reply })
            .await
    }

    /// Start fresh (section 9.4).
    ///
    /// # Errors
    ///
    /// Returns a [`SupervisorError`].
    pub async fn start_fresh(&self, member: MemberId) -> Result<(), SupervisorError> {
        self.request(|reply| SupervisorCommand::StartFresh { member, reply })
            .await
    }

    /// The sessions of a provider in a folder (section 9.1).
    ///
    /// # Errors
    ///
    /// Returns a [`SupervisorError`].
    pub async fn list_sessions(
        &self,
        provider: ProviderId,
        cwd: PathBuf,
    ) -> Result<Vec<SessionOption>, SupervisorError> {
        self.request(|reply| SupervisorCommand::ListSessions {
            provider,
            cwd,
            reply,
        })
        .await
    }

    /// One session by its vendor ID (section 9.2).
    ///
    /// # Errors
    ///
    /// Returns a [`SupervisorError`].
    pub async fn describe_session(
        &self,
        provider: ProviderId,
        id: SessionId,
    ) -> Result<SessionOption, SupervisorError> {
        self.request(|reply| SupervisorCommand::DescribeSession {
            provider,
            id,
            reply,
        })
        .await
    }

    /// M4, Delete room step 1 (`docs/design-m4.md`, section 8.3). The
    /// manager drops each pending start and early Retry of these members,
    /// starts no new actor for them, sends `Shutdown` to each of their actors,
    /// and answers when no task of these members is left. At
    /// `Limits::shutdown` after the call it aborts the tasks that are left,
    /// and answers when they ended. `members`: each member of the room, also
    /// the removed ones (the manager does not know the room of an actor).
    ///
    /// # Errors
    ///
    /// Returns [`SupervisorError::Stopped`] when the manager stopped.
    pub async fn forget_room(
        &self,
        room: RoomId,
        members: Vec<MemberId>,
    ) -> Result<(), SupervisorError> {
        self.request(|reply| SupervisorCommand::ForgetRoom {
            room,
            members,
            reply,
        })
        .await
    }

    /// M4 (`docs/design-m4.md`, section 6.3): sends
    /// `MemberCommand::ReleaseKeyRoute` to each actor and returns when each
    /// one answered (an actor that ended counts as an answer).
    ///
    /// # Errors
    ///
    /// Returns [`SupervisorError::Timeout`] with the count of actors that did
    /// not answer in `Limits::start`, and [`SupervisorError::Stopped`] when
    /// the manager stopped.
    pub async fn release_key_route(&self, provider: ProviderId) -> Result<(), SupervisorError> {
        self.request(|reply| SupervisorCommand::ReleaseKeyRoute { provider, reply })
            .await
    }

    /// Stops each member actor and the manager. Returns when they stopped, or
    /// at once when the manager already stopped.
    pub async fn shutdown(&self) {
        let (reply, done) = oneshot::channel();
        if self.tx.send(SupervisorCommand::Shutdown { reply }).is_ok() {
            // A dropped reply also means that the manager stopped.
            let _ = done.await;
        }
    }
}

/// Makes the channel first, so that the hub can get the link before the
/// manager runs.
pub fn supervisor_channel() -> (SupervisorHandle, mpsc::UnboundedReceiver<SupervisorCommand>) {
    let (tx, rx) = mpsc::unbounded_channel();
    (SupervisorHandle { tx }, rx)
}

/// What the supervisor needs from the rest of the core.
#[derive(Clone)]
pub struct SupervisorDeps {
    pub store: Store,
    pub hub: HubHandle,
    /// `docs/design.md`, section 6.
    pub providers: Arc<ProviderService>,
    /// `docs/design.md`, section 5.1.
    pub bus: Arc<dyn BusEndpoints>,
    pub spawner: Arc<dyn ProcessSpawner>,
    pub events: Arc<dyn EventSink>,
    /// The parent of the scratch directory of each member. The core creates
    /// it with mode 0700. The supervisor creates `<scratch_root>/<member id>`
    /// in it.
    pub scratch_root: PathBuf,
    /// A token of the core (`docs/design.md`, section 4.4). Each member actor
    /// holds a clone for its whole life, so that `Core::abort` waits for it.
    pub core_token: CoreToken,
    /// The git runner of the worktree step of the start
    /// (`docs/design-m2.md`, section 6.4).
    pub git: Arc<Git>,
}

impl fmt::Debug for SupervisorDeps {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SupervisorDeps")
            .field("providers", &self.providers)
            .field("scratch_root", &self.scratch_root)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn the_link_sends_member_added_and_wake_without_a_wait() {
        let (handle, mut rx) = supervisor_channel();
        let link: Arc<dyn SupervisorLink> = Arc::new(handle);
        link.member_added(MemberId::from("a"));
        link.wake(MemberId::from("b"));
        link.stop_member(MemberId::from("d"), true);
        assert!(
            matches!(rx.recv().await, Some(SupervisorCommand::MemberAdded(m)) if m.as_str() == "a")
        );
        assert!(matches!(rx.recv().await, Some(SupervisorCommand::Wake(m)) if m.as_str() == "b"));
        assert!(matches!(
            rx.recv().await,
            Some(SupervisorCommand::StopMember { member, end_session: true }) if member.as_str() == "d"
        ));
        // A stopped manager does not make the link fail or wait.
        drop(rx);
        link.wake(MemberId::from("c"));
    }

    /// M4 (`docs/design-m4.md`, section 7.4): the hub never waits for
    /// `urgent`, also when the manager stopped.
    #[tokio::test]
    async fn the_link_sends_urgent_without_a_wait() {
        let (handle, mut rx) = supervisor_channel();
        let link: Arc<dyn SupervisorLink> = Arc::new(handle);
        link.urgent(MemberId::from("e"));
        assert!(matches!(rx.recv().await, Some(SupervisorCommand::Urgent(m)) if m.as_str() == "e"));
        drop(rx);
        link.urgent(MemberId::from("e"));
    }

    /// #459 (`docs/design-agent-view.md`, section 6.3): the link sends
    /// `StopTurn` with `by` and returns at once, also when the manager
    /// stopped. The handle method of the human gives `StopBy::Human`.
    #[tokio::test]
    async fn the_link_sends_stop_turn_with_by_without_a_wait() {
        let (handle, mut rx) = supervisor_channel();
        let link: Arc<dyn SupervisorLink> = Arc::new(handle.clone());
        link.stop_turn(MemberId::from("f"), StopBy::Moderator);
        let Some(SupervisorCommand::StopTurn { member, by, reply }) = rx.recv().await else {
            panic!("the link sent no StopTurn");
        };
        assert_eq!(member.as_str(), "f");
        assert_eq!(by, StopBy::Moderator);
        // Nobody reads the reply of the link.
        assert!(reply.send(Ok(())).is_err());
        // The handle method of the human.
        let answerer = tokio::spawn(async move {
            let Some(SupervisorCommand::StopTurn { by, reply, .. }) = rx.recv().await else {
                panic!("the handle sent no StopTurn");
            };
            assert_eq!(by, StopBy::Human);
            reply.send(Ok(())).unwrap();
            rx
        });
        assert_eq!(handle.stop_turn(MemberId::from("g")).await, Ok(()));
        let rx = answerer.await.unwrap();
        drop(rx);
        link.stop_turn(MemberId::from("f"), StopBy::Moderator);
    }

    #[tokio::test]
    async fn retry_gets_the_answer_of_the_manager() {
        let (handle, mut rx) = supervisor_channel();
        tokio::spawn(async move {
            if let Some(SupervisorCommand::Retry { member, reply }) = rx.recv().await {
                reply
                    .send(Err(SupervisorError::UnknownMember(member)))
                    .unwrap();
            }
        });
        assert_eq!(
            handle.retry(MemberId::from("m")).await,
            Err(SupervisorError::UnknownMember(MemberId::from("m")))
        );
    }

    #[tokio::test]
    async fn list_models_gets_the_answer_of_the_manager() {
        let (handle, mut rx) = supervisor_channel();
        tokio::spawn(async move {
            if let Some(SupervisorCommand::ListModels {
                provider,
                refresh: true,
                reply,
            }) = rx.recv().await
            {
                assert_eq!(provider.as_str(), "p");
                reply.send(Err(SupervisorError::NotImplemented)).unwrap();
            }
        });
        assert_eq!(
            handle.list_models(ProviderId::from("p"), true).await,
            Err(SupervisorError::NotImplemented)
        );
    }

    #[tokio::test]
    async fn a_stopped_manager_gives_stopped() {
        let (handle, rx) = supervisor_channel();
        drop(rx);
        assert_eq!(
            handle.retry(MemberId::from("m")).await,
            Err(SupervisorError::Stopped)
        );
        handle.shutdown().await;
    }
}

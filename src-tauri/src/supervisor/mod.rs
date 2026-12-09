//! The supervisor: one actor for each agent member (PRD 8; `docs/design.md`,
//! section 4.2).
//!
//! The manager owns a map from `MemberId` to the inbox of a member actor. A
//! member actor owns one `Box<dyn AgentDriver>`, the receiver of its events and
//! its state machine. It is the only code that calls that driver, and its
//! member runs one turn at a time. The supervisor is Rust code, not an LLM.
//!
//! This file is the contract (`docs/design.md`, section 4.2;
//! `docs/design-m2.md`, section 6). `machine.rs` holds the state machine,
//! `actor.rs` and `manager.rs` the tasks, `turn_input.rs` and `card.rs` the
//! texts, and `models.rs` the model list. Provider names stay out of this
//! module.

use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;

use tokio::sync::{mpsc, oneshot};

use crate::bus_mcp::BusEndpoints;
use crate::cli_env::ProviderService;
use crate::drivers::ModelInfo;
use crate::events::EventSink;
use crate::hub::{HubHandle, SupervisorLink};
use crate::model::{MemberId, ProviderId};
use crate::process::ProcessSpawner;
use crate::state::CoreToken;
use crate::store::Store;
use crate::worktree::Git;

pub mod actor;
pub mod card;
pub mod machine;
pub mod manager;
pub mod models;
pub mod turn_input;

pub use manager::spawn_supervisor;

/// The capacity of the inbox of one member actor.
pub const MEMBER_INBOX_CAPACITY: usize = 32;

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
        reply: oneshot::Sender<Result<Vec<ModelInfo>, SupervisorError>>,
    },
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

    /// The models of a provider (`docs/design-m2.md`, section 6.6).
    ///
    /// # Errors
    ///
    /// Returns a [`SupervisorError`].
    pub async fn list_models(
        &self,
        provider: ProviderId,
        refresh: bool,
    ) -> Result<Vec<ModelInfo>, SupervisorError> {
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

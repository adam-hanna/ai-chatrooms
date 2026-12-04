//! The hub: rooms, members, the message log, routing, deliveries and guardrails
//! (PRD 7; `docs/design.md`, section 4.1).
//!
//! One task owns all hub mutations. Other code sends [`HubCommand`] values to
//! it through one channel, with [`HubHandle`]. No other code writes messages,
//! deliveries or routing rows. The hub waits only for the store. It signals
//! the supervisor through [`SupervisorLink`], which never blocks.
//!
//! This file is the contract. Issue #59 writes `validate.rs` and `routing.rs`.
//! Issue #64 writes `actor.rs`. Provider names stay out of this module.

use tokio::sync::{mpsc, oneshot};

use crate::model::{
    InputId, MemberId, MemberKind, MemberStatus, MessageDraft, MessageKind, NewRoom, PostReceipt,
    RoomId, RoomSnapshot, Seq, TurnId,
};
use crate::store::{InputOutcome, StoreError};

pub mod actor;
pub mod routing;
pub mod validate;

pub use actor::spawn_hub;

/// The capacity of the command channel of the hub.
pub const HUB_CHANNEL_CAPACITY: usize = 256;

/// The reply channel of one command.
pub type Reply<T> = oneshot::Sender<Result<T, HubError>>;

/// A command to the hub task.
#[derive(Debug)]
pub enum HubCommand {
    CreateRoom {
        spec: NewRoom,
        reply: Reply<RoomSnapshot>,
    },
    Post {
        origin: PostOrigin,
        draft: MessageDraft,
        reply: Reply<PostReceipt>,
    },
    ClaimDeliveries {
        member: MemberId,
        input: InputId,
        reply: Reply<Option<TurnBatch>>,
    },
    FinishInputs {
        member: MemberId,
        inputs: Vec<InputId>,
        turn: Option<TurnId>,
        outcome: InputOutcome,
        reply: Reply<()>,
    },
    SetMemberStatus {
        member: MemberId,
        status: MemberStatus,
        reply: Reply<()>,
    },
    Shutdown {
        reply: oneshot::Sender<()>,
    },
}

/// Who sends. The bus derives `Member` from the token. The UI command gives
/// `Human`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PostOrigin {
    Human { room: RoomId },
    Member(MemberId),
}

/// What the supervisor needs to write one turn input (PRD 7.4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnBatch {
    pub room_name: String,
    pub recipient_name: String,
    /// In `seq` order.
    pub items: Vec<TurnItem>,
    /// `Some` only when the roster changed since the last turn of the
    /// recipient. M1: always `None`.
    pub roster: Option<Vec<RosterEntry>>,
}

/// One message of a [`TurnBatch`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnItem {
    pub seq: Seq,
    pub from_name: String,
    pub from_kind: MemberKind,
    pub kind: MessageKind,
    pub reply_to: Option<Seq>,
    pub body: String,
}

/// One member of the roster line of a turn input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RosterEntry {
    pub name: String,
    pub role: String,
    pub kind: MemberKind,
}

/// The link from the hub to the supervisor. Each method returns at once.
pub trait SupervisorLink: Send + Sync {
    /// A new agent member exists in a running room.
    fn member_added(&self, member: MemberId);
    /// The member can have pending deliveries.
    fn wake(&self, member: MemberId);
}

/// An error of a hub command. The `Display` text is the text that an agent
/// gets as a tool error (`docs/design.md`, section 5.3): short, and it tells
/// the agent what to do.
#[derive(Debug, thiserror::Error)]
pub enum HubError {
    /// Routing rule 1 (PRD 7.2).
    #[error("the room is closed; do not send more messages")]
    RoomClosed,
    /// A name in `to` is not a member of the room. `members` lists the names
    /// of the members.
    #[error("unknown member \"{name}\"; members are: {}", members.join(", "))]
    UnknownMember { name: String, members: Vec<String> },
    #[error("the body is empty")]
    EmptyBody,
    #[error(
        "the body has {bytes} bytes; the limit is {limit}. Put the content in a file and send the path"
    )]
    BodyTooLarge { bytes: usize, limit: usize },
    #[error("only the human can send to all; name the members")]
    AllNotAllowed,
    #[error("reply_to {0} is not a message of this room")]
    UnknownReplyTo(Seq),
    /// The arguments do not match the schema of the tool.
    #[error("invalid arguments: {0}")]
    InvalidArguments(String),
    /// The human sent a message with an empty `to` (`docs/design.md`,
    /// section 4.1, step 2).
    #[error("name at least one recipient")]
    NoRecipient,
    /// An agent or the human sent the kind `system`. Only the app makes it
    /// (PRD 9).
    #[error("only the app can send the kind {0}")]
    KindNotAllowed(MessageKind),
    /// A `NewRoom` that is not valid. The text tells what to correct.
    #[error("{0}")]
    InvalidRoom(String),
    /// No room has this ID.
    #[error("unknown room {0}")]
    RoomNotFound(RoomId),
    /// No member has this ID.
    #[error("unknown member id {0}")]
    MemberNotFound(MemberId),
    /// The store failed. The message is not committed, and `seq` does not
    /// move.
    #[error("the room cannot store the message now; try one more time")]
    Store(#[from] StoreError),
    /// The hub task stopped.
    #[error("the room cannot store the message now; try one more time")]
    Stopped,
}

/// The handle of the hub task. Clones send to the same task.
#[derive(Debug, Clone)]
pub struct HubHandle {
    tx: mpsc::Sender<HubCommand>,
}

impl HubHandle {
    /// A handle and the receiver of its commands. `spawn_hub` uses it. A test
    /// can answer the commands by hand.
    pub fn channel(capacity: usize) -> (Self, mpsc::Receiver<HubCommand>) {
        let (tx, rx) = mpsc::channel(capacity);
        (Self { tx }, rx)
    }

    /// Sends a command and waits for its reply. A closed channel is
    /// [`HubError::Stopped`].
    async fn request<T>(
        &self,
        command: impl FnOnce(Reply<T>) -> HubCommand,
    ) -> Result<T, HubError> {
        let (reply, answer) = oneshot::channel();
        self.tx
            .send(command(reply))
            .await
            .map_err(|_| HubError::Stopped)?;
        answer.await.map_err(|_| HubError::Stopped)?
    }

    /// Creates a room in the state `running`, with the human and the agents.
    ///
    /// # Errors
    ///
    /// Returns a [`HubError`].
    pub async fn create_room(&self, spec: NewRoom) -> Result<RoomSnapshot, HubError> {
        self.request(|reply| HubCommand::CreateRoom { spec, reply })
            .await
    }

    /// Checks, routes and commits a message, then wakes its recipients.
    ///
    /// # Errors
    ///
    /// Returns a [`HubError`]. Then no message is committed.
    pub async fn post(
        &self,
        origin: PostOrigin,
        draft: MessageDraft,
    ) -> Result<PostReceipt, HubError> {
        self.request(|reply| HubCommand::Post {
            origin,
            draft,
            reply,
        })
        .await
    }

    /// Sets each `pending` delivery of the member to `in_turn` with this
    /// input. `None` when nothing is pending or the room is not `running`.
    ///
    /// # Errors
    ///
    /// Returns a [`HubError`].
    pub async fn claim_deliveries(
        &self,
        member: MemberId,
        input: InputId,
    ) -> Result<Option<TurnBatch>, HubError> {
        self.request(|reply| HubCommand::ClaimDeliveries {
            member,
            input,
            reply,
        })
        .await
    }

    /// Maps the end of a turn to the states of its deliveries.
    ///
    /// # Errors
    ///
    /// Returns a [`HubError`].
    pub async fn finish_inputs(
        &self,
        member: MemberId,
        inputs: Vec<InputId>,
        turn: Option<TurnId>,
        outcome: InputOutcome,
    ) -> Result<(), HubError> {
        self.request(|reply| HubCommand::FinishInputs {
            member,
            inputs,
            turn,
            outcome,
            reply,
        })
        .await
    }

    /// Writes the status of a member and sends it to the UI.
    ///
    /// # Errors
    ///
    /// Returns a [`HubError`].
    pub async fn set_member_status(
        &self,
        member: MemberId,
        status: MemberStatus,
    ) -> Result<(), HubError> {
        self.request(|reply| HubCommand::SetMemberStatus {
            member,
            status,
            reply,
        })
        .await
    }

    /// Asks the hub to handle its queue and stop. Returns when it stopped, or
    /// at once when it already stopped.
    pub async fn shutdown(&self) {
        let (reply, done) = oneshot::channel();
        if self.tx.send(HubCommand::Shutdown { reply }).await.is_ok() {
            // A dropped reply also means that the hub stopped.
            let _ = done.await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{MemberState, RoomState, RoomSummary};

    fn draft() -> MessageDraft {
        MessageDraft {
            to: vec!["impl".into()],
            body: "hello".into(),
            kind: None,
            reply_to: None,
        }
    }

    #[tokio::test]
    async fn a_task_that_answers_by_hand_gets_post_and_the_caller_gets_the_reply() {
        let (hub, mut rx) = HubHandle::channel(4);
        let answerer = tokio::spawn(async move {
            let Some(HubCommand::Post {
                origin,
                draft,
                reply,
            }) = rx.recv().await
            else {
                panic!("the first command is not Post");
            };
            assert_eq!(origin, PostOrigin::Member(MemberId::from("m1")));
            assert_eq!(draft.body, "hello");
            reply
                .send(Ok(PostReceipt {
                    seq: 7,
                    delivered_to: vec!["impl".into()],
                    to_human: false,
                }))
                .unwrap();
        });
        let receipt = hub
            .post(PostOrigin::Member(MemberId::from("m1")), draft())
            .await
            .unwrap();
        assert_eq!(receipt.seq, 7);
        assert_eq!(receipt.delivered_to, ["impl"]);
        answerer.await.unwrap();
    }

    #[tokio::test]
    async fn an_error_reply_reaches_the_caller() {
        let (hub, mut rx) = HubHandle::channel(4);
        tokio::spawn(async move {
            if let Some(HubCommand::SetMemberStatus { reply, .. }) = rx.recv().await {
                reply.send(Err(HubError::RoomClosed)).unwrap();
            }
        });
        let error = hub
            .set_member_status(MemberId::from("m"), MemberStatus::new(MemberState::Idle))
            .await
            .unwrap_err();
        assert!(matches!(error, HubError::RoomClosed));
    }

    #[tokio::test]
    async fn a_dropped_receiver_gives_stopped() {
        let (hub, rx) = HubHandle::channel(4);
        drop(rx);
        let error = hub
            .post(
                PostOrigin::Human {
                    room: RoomId::from("r"),
                },
                draft(),
            )
            .await
            .unwrap_err();
        assert!(matches!(error, HubError::Stopped));
        // Shutdown of a stopped hub returns at once.
        hub.shutdown().await;
    }

    #[tokio::test]
    async fn a_dropped_reply_gives_stopped() {
        let (hub, mut rx) = HubHandle::channel(4);
        tokio::spawn(async move {
            // The task takes the command and drops its reply sender.
            let _command = rx.recv().await;
        });
        let error = hub
            .claim_deliveries(MemberId::from("m"), InputId::from("i"))
            .await
            .unwrap_err();
        assert!(matches!(error, HubError::Stopped));
    }

    #[tokio::test]
    async fn each_method_sends_its_command() {
        let (hub, mut rx) = HubHandle::channel(8);
        let snapshot = RoomSnapshot {
            room: RoomSummary {
                id: RoomId::from("r"),
                name: "n".into(),
                brief: String::new(),
                repo_path: None,
                state: RoomState::Running,
                last_seq: 0,
                created_at: 0,
            },
            members: Vec::new(),
        };
        let expected = snapshot.clone();
        let answerer = tokio::spawn(async move {
            let mut seen = Vec::new();
            while let Some(command) = rx.recv().await {
                match command {
                    HubCommand::CreateRoom { reply, .. } => {
                        seen.push("create_room");
                        reply.send(Ok(snapshot.clone())).unwrap();
                    }
                    HubCommand::ClaimDeliveries { reply, .. } => {
                        seen.push("claim_deliveries");
                        reply.send(Ok(None)).unwrap();
                    }
                    HubCommand::FinishInputs { outcome, reply, .. } => {
                        assert_eq!(
                            outcome,
                            InputOutcome::Retry {
                                count_attempt: true
                            }
                        );
                        seen.push("finish_inputs");
                        reply.send(Ok(())).unwrap();
                    }
                    HubCommand::Shutdown { reply } => {
                        seen.push("shutdown");
                        reply.send(()).unwrap();
                        break;
                    }
                    HubCommand::Post { .. } | HubCommand::SetMemberStatus { .. } => {
                        panic!("not sent by this test")
                    }
                }
            }
            seen
        });
        let spec = NewRoom {
            name: "n".into(),
            brief: String::new(),
            repo_path: "/repo".into(),
            agents: Vec::new(),
        };
        assert_eq!(hub.create_room(spec).await.unwrap(), expected);
        assert_eq!(
            hub.claim_deliveries(MemberId::from("m"), InputId::from("i"))
                .await
                .unwrap(),
            None
        );
        hub.finish_inputs(
            MemberId::from("m"),
            vec![InputId::from("i")],
            None,
            InputOutcome::Retry {
                count_attempt: true,
            },
        )
        .await
        .unwrap();
        hub.shutdown().await;
        assert_eq!(
            answerer.await.unwrap(),
            [
                "create_room",
                "claim_deliveries",
                "finish_inputs",
                "shutdown"
            ]
        );
    }

    #[test]
    fn the_error_texts_are_the_texts_of_design_5_3() {
        let cases: [(HubError, &str); 9] = [
            (
                HubError::RoomClosed,
                "the room is closed; do not send more messages",
            ),
            (
                HubError::UnknownMember {
                    name: "reviwer".into(),
                    members: vec!["impl".into(), "reviewer".into(), "human".into()],
                },
                "unknown member \"reviwer\"; members are: impl, reviewer, human",
            ),
            (HubError::EmptyBody, "the body is empty"),
            (
                HubError::BodyTooLarge {
                    bytes: 40112,
                    limit: 32768,
                },
                "the body has 40112 bytes; the limit is 32768. Put the content in a file and send the path",
            ),
            (
                HubError::AllNotAllowed,
                "only the human can send to all; name the members",
            ),
            (
                HubError::UnknownReplyTo(99),
                "reply_to 99 is not a message of this room",
            ),
            (
                HubError::InvalidArguments("to is missing".into()),
                "invalid arguments: to is missing",
            ),
            (
                HubError::Store(StoreError::HubWriterTaken),
                "the room cannot store the message now; try one more time",
            ),
            (
                HubError::Stopped,
                "the room cannot store the message now; try one more time",
            ),
        ];
        for (error, text) in cases {
            assert_eq!(error.to_string(), text);
        }
    }
}

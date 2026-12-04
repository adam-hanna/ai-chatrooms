//! The reads of the store (`docs/design.md`, section 3.3). Any task can call
//! them. Each one runs on the read pool.
//!
//! Stub of wave 0 (#56). Issue #57 writes the bodies.

use super::{Store, StoreError, StoreResult};
use crate::model::{Delivery, Member, MemberId, Message, Room, RoomId, Seq};

impl Store {
    /// Each room, in the order of creation.
    ///
    /// # Errors
    ///
    /// Returns a [`StoreError`].
    pub async fn rooms(&self) -> StoreResult<Vec<Room>> {
        Err(StoreError::NotImplemented)
    }

    /// One room.
    ///
    /// # Errors
    ///
    /// Returns a [`StoreError`].
    pub async fn room(&self, _id: &RoomId) -> StoreResult<Option<Room>> {
        Err(StoreError::NotImplemented)
    }

    /// The members of a room.
    ///
    /// # Errors
    ///
    /// Returns a [`StoreError`].
    pub async fn members(&self, _room: &RoomId) -> StoreResult<Vec<Member>> {
        Err(StoreError::NotImplemented)
    }

    /// One member.
    ///
    /// # Errors
    ///
    /// Returns a [`StoreError`].
    pub async fn member(&self, _id: &MemberId) -> StoreResult<Option<Member>> {
        Err(StoreError::NotImplemented)
    }

    /// Messages with `seq > after`, in order. `after: None` gives the last
    /// `limit` messages. `from` keeps only the messages of that member.
    ///
    /// # Errors
    ///
    /// Returns a [`StoreError`].
    pub async fn messages(
        &self,
        _room: &RoomId,
        _after: Option<Seq>,
        _limit: u32,
        _from: Option<&MemberId>,
    ) -> StoreResult<Vec<Message>> {
        Err(StoreError::NotImplemented)
    }

    /// The deliveries of one message.
    ///
    /// # Errors
    ///
    /// Returns a [`StoreError`].
    pub async fn deliveries(&self, _room: &RoomId, _seq: Seq) -> StoreResult<Vec<Delivery>> {
        Err(StoreError::NotImplemented)
    }

    /// The count of `pending` deliveries of each member of the room that has
    /// one or more.
    ///
    /// # Errors
    ///
    /// Returns a [`StoreError`].
    pub async fn pending_counts(&self, _room: &RoomId) -> StoreResult<Vec<(MemberId, u32)>> {
        Err(StoreError::NotImplemented)
    }

    /// The deliveries of the member in `in_turn`, with their messages, in
    /// `seq` order. The hub reads the depths of the open inputs of a member
    /// from them after a restart (`docs/design.md`, section 4.1, step 3).
    ///
    /// # Errors
    ///
    /// Returns a [`StoreError`].
    pub async fn in_turn_deliveries(
        &self,
        _member: &MemberId,
    ) -> StoreResult<Vec<(Delivery, Message)>> {
        Err(StoreError::NotImplemented)
    }

    /// The recipient of each `failed` delivery of the messages with
    /// `first <= seq <= last`, in `seq` order. `read_messages` fills
    /// `MessageView.failed_for` with one read.
    ///
    /// # Errors
    ///
    /// Returns a [`StoreError`].
    pub async fn failed_deliveries(
        &self,
        _room: &RoomId,
        _first: Seq,
        _last: Seq,
    ) -> StoreResult<Vec<(Seq, MemberId)>> {
        Err(StoreError::NotImplemented)
    }

    /// A value of `app_meta`, for example `cli.path.<provider id>`.
    ///
    /// # Errors
    ///
    /// Returns a [`StoreError`].
    pub async fn setting(&self, _key: &str) -> StoreResult<Option<String>> {
        Err(StoreError::NotImplemented)
    }
}

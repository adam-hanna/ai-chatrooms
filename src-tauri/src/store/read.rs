//! The reads of the store (`docs/design.md`, section 3.3). Any task can call
//! them. Each one is one read on the read pool.

use super::rows::{
    self, delivery_columns, delivery_message_columns, member_columns, message_columns, room_columns,
};
use sqlx::SqliteConnection;

use super::{Store, StoreResult};
use crate::model::{Delivery, DeliveryState, Member, MemberId, Message, Room, RoomId, Seq};

/// A room with its members and the pending count of each member, as one
/// read transaction saw them (`Store::room_snapshot`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoomRows {
    pub room: Room,
    /// Also the removed members, in the order in which they joined.
    pub members: Vec<Member>,
    /// The members with one or more `pending` deliveries, as
    /// `Store::pending_counts` gives them.
    pub pending: Vec<(MemberId, u32)>,
}

impl Store {
    /// Each room, in the order of creation.
    ///
    /// # Errors
    ///
    /// Returns a [`super::StoreError`].
    pub async fn rooms(&self) -> StoreResult<Vec<Room>> {
        let rows = sqlx::query(concat!(
            "SELECT ",
            room_columns!(),
            " FROM rooms ORDER BY created_at, rowid"
        ))
        .fetch_all(&self.reader)
        .await?;
        rows.iter().map(rows::room_from_row).collect()
    }

    /// One room.
    ///
    /// # Errors
    ///
    /// Returns a [`super::StoreError`].
    pub async fn room(&self, id: &RoomId) -> StoreResult<Option<Room>> {
        room_on(&mut *self.reader.acquire().await?, id).await
    }

    /// The members of a room, also the removed members, in the order in
    /// which they joined.
    ///
    /// # Errors
    ///
    /// Returns a [`super::StoreError`].
    pub async fn members(&self, room: &RoomId) -> StoreResult<Vec<Member>> {
        members_on(&mut *self.reader.acquire().await?, room).await
    }

    /// One member.
    ///
    /// # Errors
    ///
    /// Returns a [`super::StoreError`].
    pub async fn member(&self, id: &MemberId) -> StoreResult<Option<Member>> {
        let row = sqlx::query(concat!(
            "SELECT ",
            member_columns!(),
            " FROM members WHERE id = ?"
        ))
        .bind(id.as_str())
        .fetch_optional(&self.reader)
        .await?;
        row.as_ref().map(rows::member_from_row).transpose()
    }

    /// Messages with `seq > after`, in order. `after: None` gives the last
    /// `limit` messages. `from` keeps only the messages of that member. Each
    /// case gives at most `limit` messages.
    ///
    /// # Errors
    ///
    /// Returns a [`super::StoreError`].
    pub async fn messages(
        &self,
        room: &RoomId,
        after: Option<Seq>,
        limit: u32,
        from: Option<&MemberId>,
    ) -> StoreResult<Vec<Message>> {
        let from = from.map(MemberId::as_str);
        let query = match after {
            Some(after) => sqlx::query(concat!(
                "SELECT ",
                message_columns!(),
                " FROM messages m WHERE m.room_id = ?1 AND m.seq > ?2 \
                 AND (?3 IS NULL OR m.from_member = ?3) ORDER BY m.seq LIMIT ?4"
            ))
            .bind(room.as_str())
            .bind(after)
            .bind(from)
            .bind(i64::from(limit)),
            None => sqlx::query(concat!(
                "SELECT * FROM (SELECT ",
                message_columns!(),
                " FROM messages m WHERE m.room_id = ?1 \
                 AND (?2 IS NULL OR m.from_member = ?2) ORDER BY m.seq DESC LIMIT ?3) \
                 ORDER BY seq"
            ))
            .bind(room.as_str())
            .bind(from)
            .bind(i64::from(limit)),
        };
        let rows = query.fetch_all(&self.reader).await?;
        rows.iter().map(rows::message_from_row).collect()
    }

    /// The deliveries of one message, in the order of the recipients.
    ///
    /// # Errors
    ///
    /// Returns a [`super::StoreError`].
    pub async fn deliveries(&self, room: &RoomId, seq: Seq) -> StoreResult<Vec<Delivery>> {
        let rows = sqlx::query(concat!(
            "SELECT ",
            delivery_columns!(),
            " FROM deliveries d WHERE d.room_id = ? AND d.seq = ? ORDER BY d.rowid"
        ))
        .bind(room.as_str())
        .bind(seq)
        .fetch_all(&self.reader)
        .await?;
        rows.iter().map(rows::delivery_from_row).collect()
    }

    /// The count of `pending` deliveries of each member of the room that has
    /// one or more, in the order of the member IDs.
    ///
    /// # Errors
    ///
    /// Returns a [`super::StoreError`].
    pub async fn pending_counts(&self, room: &RoomId) -> StoreResult<Vec<(MemberId, u32)>> {
        pending_counts_on(&mut *self.reader.acquire().await?, room).await
    }

    /// A room with its members and their pending counts, from one read
    /// transaction: the three parts are one point in time. `None` for an
    /// unknown room. `get_room` reads its snapshot with it.
    ///
    /// # Errors
    ///
    /// Returns a [`super::StoreError`].
    pub async fn room_snapshot(&self, id: &RoomId) -> StoreResult<Option<RoomRows>> {
        let mut tx = self.reader.begin().await?;
        let Some(room) = room_on(&mut tx, id).await? else {
            return Ok(None);
        };
        let members = members_on(&mut tx, id).await?;
        let pending = pending_counts_on(&mut tx, id).await?;
        tx.commit().await?;
        Ok(Some(RoomRows {
            room,
            members,
            pending,
        }))
    }

    /// The deliveries of the member in `in_turn`, with their messages, in
    /// `seq` order. The hub reads the depths of the open inputs of a member
    /// from them after a restart (`docs/design.md`, section 4.1, step 3).
    ///
    /// # Errors
    ///
    /// Returns a [`super::StoreError`].
    pub async fn in_turn_deliveries(
        &self,
        member: &MemberId,
    ) -> StoreResult<Vec<(Delivery, Message)>> {
        let rows = sqlx::query(concat!(
            "SELECT ",
            delivery_message_columns!(),
            " FROM deliveries d JOIN messages m ON m.room_id = d.room_id AND m.seq = d.seq \
             WHERE d.recipient = ? AND d.state = ? ORDER BY d.room_id, d.seq"
        ))
        .bind(member.as_str())
        .bind(DeliveryState::InTurn.as_str())
        .fetch_all(&self.reader)
        .await?;
        rows.iter()
            .map(rows::delivery_and_message_from_row)
            .collect()
    }

    /// The recipient of each `failed` delivery of the messages with
    /// `first <= seq <= last`, in `seq` order. `read_messages` fills
    /// `MessageView.failed_for` with one read.
    ///
    /// # Errors
    ///
    /// Returns a [`super::StoreError`].
    pub async fn failed_deliveries(
        &self,
        room: &RoomId,
        first: Seq,
        last: Seq,
    ) -> StoreResult<Vec<(Seq, MemberId)>> {
        let rows = sqlx::query(
            "SELECT seq, recipient FROM deliveries \
             WHERE room_id = ? AND seq BETWEEN ? AND ? AND state = ? ORDER BY seq, rowid",
        )
        .bind(room.as_str())
        .bind(first)
        .bind(last)
        .bind(DeliveryState::Failed.as_str())
        .fetch_all(&self.reader)
        .await?;
        rows.iter().map(rows::seq_and_member_from_row).collect()
    }

    /// A value of `app_meta`, for example `cli.path.<provider id>`.
    ///
    /// # Errors
    ///
    /// Returns a [`super::StoreError`].
    pub async fn setting(&self, key: &str) -> StoreResult<Option<String>> {
        let value = sqlx::query_scalar("SELECT value FROM app_meta WHERE key = ?")
            .bind(key)
            .fetch_optional(&self.reader)
            .await?;
        Ok(value)
    }
}

async fn room_on(connection: &mut SqliteConnection, id: &RoomId) -> StoreResult<Option<Room>> {
    let row = sqlx::query(concat!(
        "SELECT ",
        room_columns!(),
        " FROM rooms WHERE id = ?"
    ))
    .bind(id.as_str())
    .fetch_optional(connection)
    .await?;
    row.as_ref().map(rows::room_from_row).transpose()
}

async fn members_on(connection: &mut SqliteConnection, room: &RoomId) -> StoreResult<Vec<Member>> {
    let rows = sqlx::query(concat!(
        "SELECT ",
        member_columns!(),
        " FROM members WHERE room_id = ? ORDER BY joined_seq, rowid"
    ))
    .bind(room.as_str())
    .fetch_all(connection)
    .await?;
    rows.iter().map(rows::member_from_row).collect()
}

async fn pending_counts_on(
    connection: &mut SqliteConnection,
    room: &RoomId,
) -> StoreResult<Vec<(MemberId, u32)>> {
    let rows = sqlx::query(
        "SELECT recipient, COUNT(*) AS pending FROM deliveries \
         WHERE room_id = ? AND state = ? GROUP BY recipient ORDER BY recipient",
    )
    .bind(room.as_str())
    .bind(DeliveryState::Pending.as_str())
    .fetch_all(connection)
    .await?;
    rows.iter()
        .map(|row| {
            Ok((
                MemberId(rows::get_text(row, "recipient")?),
                rows::get_u32(row, "pending")?,
            ))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::super::hub::testing::{agent, draft, human, open, room, send};
    use super::super::{DATABASE_FILE, InputOutcome, StoreError};
    use super::*;
    use crate::model::{InputId, MemberState, MemberStatus, MessageKind, RoomState, Route, TurnId};

    fn seqs(messages: &[Message]) -> Vec<Seq> {
        messages.iter().map(|message| message.seq).collect()
    }

    #[tokio::test]
    async fn room_snapshot_gives_the_room_the_members_and_the_counts_of_one_read() {
        let (_dir, store, mut writer) = open().await;
        let room = room("alpha");
        let (h, a) = (human(&room), agent(&room, "impl"));
        writer
            .create_room(&room, &[h.clone(), a.clone()])
            .await
            .unwrap();
        send(&mut writer, &room, &h, &[&a]).await;
        send(&mut writer, &room, &h, &[&a]).await;

        let snapshot = store.room_snapshot(&room.id).await.unwrap().unwrap();
        assert_eq!(Some(snapshot.room), store.room(&room.id).await.unwrap());
        assert_eq!(snapshot.members, store.members(&room.id).await.unwrap());
        assert_eq!(snapshot.pending, vec![(a.id.clone(), 2)]);
        assert_eq!(
            store.room_snapshot(&RoomId::from("nothing")).await.unwrap(),
            None
        );
    }

    #[tokio::test]
    async fn messages_reads_after_a_seq_the_last_messages_and_by_sender() {
        let (_dir, store, mut writer) = open().await;
        let room = room("alpha");
        let (h, a, b) = (human(&room), agent(&room, "impl"), agent(&room, "review"));
        writer
            .create_room(&room, &[h.clone(), a.clone(), b.clone()])
            .await
            .unwrap();
        // 1 h, 2 a, 3 b, 4 h, 5 a, 6 b, ...
        for n in 0..12 {
            let from = [&h, &a, &b][n % 3];
            let to = if n % 3 == 0 { &a } else { &h };
            send(&mut writer, &room, from, &[to]).await;
        }
        // A message of another room is never read.
        let other = super::super::hub::testing::room("beta");
        let other_human = human(&other);
        writer
            .create_room(&other, std::slice::from_ref(&other_human))
            .await
            .unwrap();
        writer
            .append_message(&draft(&other, &other_human, &[]), &[])
            .await
            .unwrap();

        let all = store.messages(&room.id, Some(0), 100, None).await.unwrap();
        assert_eq!(seqs(&all), (1..=12).collect::<Vec<_>>());
        assert!(all.iter().all(|message| message.room_id == room.id));

        // `after: Some(n)` gives only `seq > n`, in order, at most `limit`.
        let after = store.messages(&room.id, Some(5), 100, None).await.unwrap();
        assert_eq!(seqs(&after), vec![6, 7, 8, 9, 10, 11, 12]);
        let after = store.messages(&room.id, Some(5), 3, None).await.unwrap();
        assert_eq!(seqs(&after), vec![6, 7, 8]);
        assert_eq!(
            store.messages(&room.id, Some(12), 100, None).await.unwrap(),
            vec![]
        );

        // `after: None` gives the last `limit` messages, in order.
        let last = store.messages(&room.id, None, 4, None).await.unwrap();
        assert_eq!(seqs(&last), vec![9, 10, 11, 12]);
        let last = store.messages(&room.id, None, 100, None).await.unwrap();
        assert_eq!(last, all);
        assert_eq!(
            store.messages(&room.id, None, 0, None).await.unwrap(),
            vec![]
        );

        // The `from` filter, with each form of `after`.
        let by_a = store
            .messages(&room.id, Some(0), 100, Some(&a.id))
            .await
            .unwrap();
        assert_eq!(seqs(&by_a), vec![2, 5, 8, 11]);
        assert!(by_a.iter().all(|message| message.from == a.id));
        let by_a = store
            .messages(&room.id, Some(5), 100, Some(&a.id))
            .await
            .unwrap();
        assert_eq!(seqs(&by_a), vec![8, 11]);
        let by_b = store
            .messages(&room.id, None, 2, Some(&b.id))
            .await
            .unwrap();
        assert_eq!(seqs(&by_b), vec![9, 12]);
    }

    #[tokio::test]
    async fn pending_counts_and_failed_deliveries_read_the_delivery_states() {
        let (_dir, store, mut writer) = open().await;
        let room = room("alpha");
        let (h, a, b) = (human(&room), agent(&room, "impl"), agent(&room, "review"));
        writer
            .create_room(&room, &[h.clone(), a.clone(), b.clone()])
            .await
            .unwrap();
        for _ in 0..3 {
            send(&mut writer, &room, &h, &[&a, &b]).await;
        }
        let mut expected = vec![(a.id.clone(), 3), (b.id.clone(), 3)];
        expected.sort();
        assert_eq!(store.pending_counts(&room.id).await.unwrap(), expected);

        // Fail the deliveries of `a`: three counted retries.
        for attempt in 0..3 {
            let input = InputId::from(format!("in-{attempt}"));
            writer.claim_deliveries(&a.id, &input).await.unwrap();
            writer
                .finish_inputs(
                    &a.id,
                    &[input],
                    None,
                    InputOutcome::Retry {
                        count_attempt: true,
                    },
                )
                .await
                .unwrap();
        }
        assert_eq!(
            store.pending_counts(&room.id).await.unwrap(),
            vec![(b.id.clone(), 3)]
        );
        assert_eq!(
            store.failed_deliveries(&room.id, 1, 3).await.unwrap(),
            vec![(1, a.id.clone()), (2, a.id.clone()), (3, a.id.clone())]
        );
        assert_eq!(
            store.failed_deliveries(&room.id, 2, 2).await.unwrap(),
            vec![(2, a.id.clone())]
        );
        assert_eq!(
            store.failed_deliveries(&room.id, 4, 9).await.unwrap(),
            vec![]
        );
        assert_eq!(
            store
                .failed_deliveries(&RoomId::from("other"), 1, 3)
                .await
                .unwrap(),
            vec![]
        );
    }

    #[tokio::test]
    async fn setting_reads_a_value_of_app_meta() {
        let (_dir, store, _writer) = open().await;
        assert_eq!(store.setting("cli.path.fake").await.unwrap(), None);
        sqlx::query("INSERT INTO app_meta (key, value) VALUES ('cli.path.fake', '/opt/fake')")
            .execute(&store.writer)
            .await
            .unwrap();
        assert_eq!(
            store.setting("cli.path.fake").await.unwrap().as_deref(),
            Some("/opt/fake")
        );
    }

    #[tokio::test]
    async fn the_rows_are_the_same_after_a_drop_of_the_store_and_a_new_open() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(DATABASE_FILE);
        let store = Store::open(&path).await.unwrap();
        let mut writer = store.take_hub_writer().unwrap();
        let room = room("alpha");
        let (h, a) = (human(&room), agent(&room, "impl"));
        writer
            .create_room(&room, &[h.clone(), a.clone()])
            .await
            .unwrap();
        send(&mut writer, &room, &h, &[&a]).await;
        send(&mut writer, &room, &a, &[&h]).await;
        writer
            .claim_deliveries(&a.id, &InputId::from("in-1"))
            .await
            .unwrap();
        let status = MemberStatus {
            state: MemberState::Running,
            error: None,
            route: Some(Route::Subscription),
        };
        writer.set_member_status(&a.id, &status).await.unwrap();
        let supervisor = store.supervisor();
        let session = supervisor
            .open_session(
                &a.id,
                &crate::model::SessionId::from("v"),
                crate::model::SessionOrigin::Started,
                Route::Subscription,
            )
            .await
            .unwrap();
        let log = store.process_log();
        let child = log.record_spawning(a.id.as_str(), "marker").await.unwrap();
        log.heartbeat(1_234).await.unwrap();

        let rooms = store.rooms().await.unwrap();
        let members = store.members(&room.id).await.unwrap();
        let messages = store.messages(&room.id, None, 10, None).await.unwrap();
        let in_turn = store.in_turn_deliveries(&a.id).await.unwrap();
        let pending = store.pending_counts(&room.id).await.unwrap();
        let open_session = supervisor.open_session_of(&a.id).await.unwrap();
        let children = log.open_children().await.unwrap();
        assert_eq!(seqs(&messages), vec![1, 2]);
        assert_eq!(in_turn.len(), 1);
        assert_eq!(open_session.as_ref().map(|row| &row.id), Some(&session));

        // A drop with no `close`, as in a crash of the core.
        drop((store, writer, supervisor, log));

        let store = Store::open(&path).await.unwrap();
        let log = store.process_log();
        assert_eq!(store.rooms().await.unwrap(), rooms);
        assert_eq!(store.members(&room.id).await.unwrap(), members);
        assert_eq!(
            store.messages(&room.id, None, 10, None).await.unwrap(),
            messages
        );
        assert_eq!(store.in_turn_deliveries(&a.id).await.unwrap(), in_turn);
        assert_eq!(store.pending_counts(&room.id).await.unwrap(), pending);
        assert_eq!(
            store.supervisor().open_session_of(&a.id).await.unwrap(),
            open_session
        );
        assert_eq!(log.open_children().await.unwrap(), children);
        assert_eq!(children[0].id, child);
        assert_eq!(log.last_heartbeat().await.unwrap(), Some(1_234));
        // The new store has its own hub writer, and `seq` continues.
        let mut writer = store.take_hub_writer().unwrap();
        assert_eq!(send(&mut writer, &room, &h, &[&a]).await, 3);
        store.close().await;
    }

    /// `true` when the result is `StoreError::NotImplemented`.
    fn not_implemented<T>(result: &Result<T, StoreError>) -> bool {
        matches!(result, Err(StoreError::NotImplemented))
    }

    // The variant `NotImplemented` is permanent (`docs/design.md`, section
    // 3.3). This test calls each method of the store API one time and proves
    // that none returns it.
    #[tokio::test]
    async fn no_store_method_returns_not_implemented() {
        use crate::model::{
            EndReason, SessionId, SessionOrigin, StopReason, TurnEventKind, TurnTrigger,
        };
        use crate::store::{NewTurn, TurnUsage};

        let (_dir, store, mut writer) = open().await;
        let room = room("alpha");
        let (h, a) = (human(&room), agent(&room, "impl"));
        let input = InputId::from("in");
        let mut results = vec![
            (
                "create_room",
                not_implemented(&writer.create_room(&room, &[h.clone(), a.clone()]).await),
            ),
            (
                "append_message",
                not_implemented(
                    &writer
                        .append_message(&draft(&room, &h, &[&a]), std::slice::from_ref(&a.id))
                        .await,
                ),
            ),
            (
                "claim_deliveries",
                not_implemented(&writer.claim_deliveries(&a.id, &input).await),
            ),
            (
                "finish_inputs",
                not_implemented(
                    &writer
                        .finish_inputs(&a.id, &[input], None, InputOutcome::Done)
                        .await,
                ),
            ),
            (
                "set_room_state",
                not_implemented(&writer.set_room_state(&room.id, RoomState::Running).await),
            ),
            (
                "set_member_status",
                not_implemented(&writer.set_member_status(&a.id, &a.status).await),
            ),
            ("recover", not_implemented(&writer.recover().await)),
            ("rooms", not_implemented(&store.rooms().await)),
            ("room", not_implemented(&store.room(&room.id).await)),
            ("members", not_implemented(&store.members(&room.id).await)),
            ("member", not_implemented(&store.member(&a.id).await)),
            (
                "messages",
                not_implemented(&store.messages(&room.id, None, 10, None).await),
            ),
            (
                "deliveries",
                not_implemented(&store.deliveries(&room.id, 1).await),
            ),
            (
                "pending_counts",
                not_implemented(&store.pending_counts(&room.id).await),
            ),
            (
                "in_turn_deliveries",
                not_implemented(&store.in_turn_deliveries(&a.id).await),
            ),
            (
                "failed_deliveries",
                not_implemented(&store.failed_deliveries(&room.id, 1, 1).await),
            ),
            ("setting", not_implemented(&store.setting("key").await)),
        ];

        let supervisor = store.supervisor();
        let session = supervisor
            .open_session(
                &a.id,
                &SessionId::from("v"),
                SessionOrigin::Started,
                Route::Subscription,
            )
            .await;
        results.push(("open_session", not_implemented(&session)));
        let session = session.unwrap();
        let turn = NewTurn {
            id: TurnId::from("turn"),
            member: a.id.clone(),
            session: session.clone(),
            trigger: TurnTrigger::Delivery,
            input: String::new(),
        };
        results.extend([
            (
                "open_session_of",
                not_implemented(&supervisor.open_session_of(&a.id).await),
            ),
            (
                "begin_turn",
                not_implemented(&supervisor.begin_turn(&turn).await),
            ),
            (
                "append_turn_event",
                not_implemented(
                    &supervisor
                        .append_turn_event(&turn.id, 0, TurnEventKind::Text, &serde_json::json!({}))
                        .await,
                ),
            ),
            (
                "end_turn",
                not_implemented(
                    &supervisor
                        .end_turn(&turn.id, StopReason::Completed, Some(&TurnUsage::default()))
                        .await,
                ),
            ),
            (
                "turns_of",
                not_implemented(&supervisor.turns_of(&a.id).await),
            ),
            (
                "turn_events",
                not_implemented(&supervisor.turn_events(&turn.id).await),
            ),
            (
                "close_open_turns",
                not_implemented(&supervisor.close_open_turns().await),
            ),
            (
                "end_session",
                not_implemented(&supervisor.end_session(&session).await),
            ),
        ]);

        let log = store.process_log();
        let child = log.record_spawning("owner", "marker").await;
        results.push(("record_spawning", not_implemented(&child)));
        let child = child.unwrap();
        results.extend([
            (
                "record_started",
                not_implemented(&log.record_started(&child, 1, 1, 1, "x").await),
            ),
            (
                "record_descendants",
                not_implemented(&log.record_descendants(&child, &[]).await),
            ),
            ("open_children", not_implemented(&log.open_children().await)),
            (
                "record_ended",
                not_implemented(&log.record_ended(&child, EndReason::Exited).await),
            ),
            ("heartbeat", not_implemented(&log.heartbeat(1).await)),
            (
                "last_heartbeat",
                not_implemented(&log.last_heartbeat().await),
            ),
        ]);

        let stubs: Vec<&str> = results
            .iter()
            .filter(|(_, stub)| *stub)
            .map(|(name, _)| *name)
            .collect();
        assert_eq!(stubs, Vec::<&str>::new());
        // 7 methods of `HubWriter`, 10 reads of `Store`, 9 methods of
        // `SupervisorStore` and 7 of `ProcessLog` (design 3.3), each one time.
        let names: std::collections::BTreeSet<&str> =
            results.iter().map(|(name, _)| *name).collect();
        assert_eq!(names.len(), results.len(), "no method is called two times");
        assert_eq!(
            results.len(),
            7 + 10 + 9 + 7,
            "each method of the store API is called"
        );
    }

    #[tokio::test]
    async fn a_message_kind_and_flags_round_trip() {
        let (_dir, store, mut writer) = open().await;
        let room = room("alpha");
        let (h, a) = (human(&room), agent(&room, "impl"));
        writer
            .create_room(&room, &[h.clone(), a.clone()])
            .await
            .unwrap();
        for kind in MessageKind::ALL {
            let mut message = draft(&room, &a, &[]);
            message.kind = *kind;
            message.urgent = true;
            message.depth = 7;
            writer.append_message(&message, &[]).await.unwrap();
        }
        let kinds: Vec<MessageKind> = store
            .messages(&room.id, Some(0), 100, None)
            .await
            .unwrap()
            .into_iter()
            .map(|message| {
                assert!(message.urgent);
                assert_eq!(message.depth, 7);
                message.kind
            })
            .collect();
        assert_eq!(kinds, MessageKind::ALL.to_vec());
    }
}

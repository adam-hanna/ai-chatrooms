//! The lanes of each connected phone (`docs/design-phone.md`, sections 6.2,
//! 6.3, 9.7 and 17).
//!
//! Each connection of a phone has one [`Outbox`]: a target of
//! [`FanoutSink`](crate::events::FanoutSink) with the two lanes of the window
//! (state: [`STATE_LANE`] entries, activity: [`ACTIVITY_LANE`] entries) and
//! their rules, and these rules of a phone:
//!
//! - **Bytes.** The lanes of one phone hold at most [`LANE_BYTES`] together.
//!   When a push passes the limit, the lanes are emptied and the phone gets
//!   one `core://resync`. The marks of dropped activities stay, so a mark is
//!   never dropped (section 6.3).
//! - **Credit.** At most [`CREDIT_BYTES`] of frames are on the way. The phone
//!   sends `Ack { seq }` when it gave an event to its UI. A frame larger than
//!   the credit goes out alone. An `Ack` of a `seq` that this connection did
//!   not send (an `Ack` of an old connection, or a `seq` that never went) is
//!   ignored: each `seq` of one boot is unique ([`Phones`] gives them).
//! - **Interest.** A phone gets `member://activity` only for the room that
//!   it shows, while it is in front (`Interest`). The rule applies at the
//!   push and again at the send.
//! - **Join.** Two live texts of the same member, turn and kind that are next
//!   to each other in the order become one before the send, up to
//!   [`JOIN_MAX`] bytes of text. A mark (`lost`), an open part (`whole`) and
//!   a text with `skipped` are never joined.
//! - **Notices** (section 17) go in the state lane with the events.
//!
//! The push runs under the lock of the fan-out point: it never waits and
//! never panics. The send loop of the connection takes the frames; it is the
//! only code that waits for the network. So a phone that is slow, or that
//! never sends an `Ack`, holds at most [`LANE_BYTES`] and the credit, and
//! never delays the window, the hub or another phone.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use aichatrooms_remote::wire::{EVENT_PAYLOAD_MAX, LENGTH_BYTES, PUSH_FRAME_MAX, Push};
use iroh::endpoint::Connection;
use tokio::sync::Notify;

use crate::events::{
    ACTIVITY_LANE, CORE_RESYNC, CoreResync, MEMBER_ACTIVITY, PhoneEvent, PhoneTarget, STATE_LANE,
};
use crate::model::{ActivityEvent, ActivityKind};

const KIB: usize = 1024;
const MIB: usize = 1024 * KIB;

/// The most bytes that the lanes of one phone hold together (section 6.3).
pub const LANE_BYTES: usize = 8 * MIB;

/// The most bytes of frames on the way to one phone with no `Ack`
/// (section 6.3).
pub const CREDIT_BYTES: usize = 256 * KIB;

/// The most bytes of text of two live texts that join into one.
pub const JOIN_MAX: usize = 64 * KIB;

/// The bytes that the lanes count for each entry, beside its payload.
pub const ENTRY_BYTES: usize = 128;

/// The kind of the notice "a new phone connected" (section 9.7). Its
/// `roomName` is the name of the computer and its `memberName` the name of
/// the new phone.
pub const NEW_PHONE_NOTICE: &str = "new_phone";

/// The kind of the notice "the change is in effect, but it is not saved"
/// (a removal or an unpair of this phone: the phone is out of the list in
/// memory, but the key store did not take the new counter, section 9.2).
/// Its `roomName` is the name of the computer.
pub const NOT_SAVED_NOTICE: &str = "not_saved";

/// The kind of the notice "the removal was not done" (a removal or an
/// unpair of this phone failed before any change, for example because
/// `remote.json` was not written). The list is as before. Its `roomName` is
/// the name of the computer.
pub const NOT_REMOVED_NOTICE: &str = "not_removed";

/// The kind of the notice "the phone was removed", the answer to a removal
/// of another phone from this phone. Its `memberName` is the name of the
/// removed phone.
pub const REMOVED_NOTICE: &str = "removed";

/// The kind of the notice "the removal did not end yet" (a removal or an
/// unpair of this phone passed the limit of 5 s, for example while the
/// computer shows a panel). The result comes later as `removed`,
/// `not_saved` or `not_removed`, or as the close `NotPaired` of an unpair.
pub const REMOVAL_PENDING_NOTICE: &str = "removal_pending";

/// The limits of the lanes of one phone. A test gives smaller ones.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LaneLimits {
    pub state: usize,
    pub activity: usize,
    pub bytes: usize,
    pub credit: usize,
}

impl Default for LaneLimits {
    fn default() -> Self {
        Self {
            state: STATE_LANE,
            activity: ACTIVITY_LANE,
            bytes: LANE_BYTES,
            credit: CREDIT_BYTES,
        }
    }
}

/// A notice for one phone (section 17): never a message body, a tool input
/// or a path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PhoneNoticeFrame {
    pub kind: String,
    /// The ID of the room, or `None` for a notice of the computer (issue
    /// #599).
    pub room_id: Option<String>,
    pub room_name: String,
    pub member_name: Option<String>,
    pub count: u32,
}

impl PhoneNoticeFrame {
    fn bytes(&self) -> usize {
        ENTRY_BYTES
            + self.kind.len()
            + self.room_id.as_ref().map_or(0, String::len)
            + self.room_name.len()
            + self.member_name.as_ref().map_or(0, String::len)
    }
}

enum Item {
    Event(Arc<PhoneEvent>),
    Notice(PhoneNoticeFrame),
}

impl Item {
    fn bytes(&self) -> usize {
        match self {
            Self::Event(event) => event_bytes(event),
            Self::Notice(notice) => notice.bytes(),
        }
    }
}

/// The bytes that the lanes count for an event.
fn event_bytes(event: &PhoneEvent) -> usize {
    match event {
        PhoneEvent::State { payload, .. } => ENTRY_BYTES + payload.len(),
        PhoneEvent::Activity(activity) => activity_bytes(activity),
        PhoneEvent::Unwritable { .. } => ENTRY_BYTES,
    }
}

fn activity_bytes(activity: &ActivityEvent) -> usize {
    ENTRY_BYTES
        + activity.text.as_ref().map_or(0, String::len)
        + activity.tool.as_ref().map_or(0, String::len)
        + activity.room_id.as_str().len()
        + activity.member_id.as_str().len()
        + activity
            .turn_id
            .as_ref()
            .map_or(0, |turn| turn.as_str().len())
}

/// The room that the phone shows, and if it is in front.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Interest {
    room: Option<String>,
    front: bool,
}

/// A frame that the lanes chose, before its `seq`.
enum Prepared {
    State(Arc<PhoneEvent>),
    Json { name: &'static str, payload: String },
    Resync(u32),
    Notice(PhoneNoticeFrame),
}

/// A frame with its `seq`. [`Frame::into_bytes`] writes it outside the lock.
pub struct Frame {
    seq: u64,
    body: FrameBody,
}

enum FrameBody {
    State(Arc<PhoneEvent>),
    Bytes(Vec<u8>),
}

impl Frame {
    /// The `seq` of the frame.
    pub fn seq(&self) -> u64 {
        self.seq
    }

    /// The bytes of the frame: the length and the JSON of a [`Push`].
    pub fn into_bytes(self) -> Vec<u8> {
        match self.body {
            FrameBody::Bytes(bytes) => bytes,
            FrameBody::State(event) => match &*event {
                PhoneEvent::State { name, payload } => event_frame(self.seq, name, payload),
                // `prepare` gives only `State` events here.
                _ => Vec::new(),
            },
        }
    }
}

/// The JSON of `Push::Event` with a payload that is JSON already, with the
/// length in front. The test `an_event_frame_reads_as_a_push` checks that
/// it reads as the frame of `wire.rs`.
pub fn event_frame(seq: u64, name: &str, payload: &str) -> Vec<u8> {
    let name = serde_json::to_string(name).unwrap_or_else(|_| "\"\"".to_owned());
    let seq = seq.to_string();
    let len = event_json_len(&seq, &name, payload);
    let mut out = Vec::with_capacity(LENGTH_BYTES + len);
    out.extend_from_slice(&u32::try_from(len).unwrap_or(u32::MAX).to_be_bytes());
    out.extend_from_slice(b"{\"type\":\"event\",\"seq\":");
    out.extend_from_slice(seq.as_bytes());
    out.extend_from_slice(b",\"name\":");
    out.extend_from_slice(name.as_bytes());
    out.extend_from_slice(b",\"payload\":");
    out.extend_from_slice(payload.as_bytes());
    out.push(b'}');
    out
}

fn event_json_len(seq: &str, name: &str, payload: &str) -> usize {
    "{\"type\":\"event\",\"seq\":".len()
        + seq.len()
        + ",\"name\":".len()
        + name.len()
        + ",\"payload\":".len()
        + payload.len()
        + 1
}

/// The lanes of one connection of a phone.
pub struct Lanes {
    limits: LaneLimits,
    next_order: u64,
    state: VecDeque<(u64, Item)>,
    activity: VecDeque<(u64, Arc<PhoneEvent>)>,
    /// The marks of dropped activities, at most one for each member, oldest
    /// first (#515).
    marks: VecDeque<(u64, ActivityEvent)>,
    /// The resync that is due: its place in the order and the count of lost
    /// state entries.
    resync: Option<(u64, u64)>,
    /// The bytes of the entries in the lanes, the marks and `held`.
    queued: usize,
    /// A frame that the lanes chose, which waits for credit.
    held: Option<(Prepared, usize)>,
    /// The frames on the way: `seq` and bytes.
    in_flight: VecDeque<(u64, usize)>,
    in_flight_bytes: usize,
    interest: Option<Interest>,
    /// The count of times that the byte limit emptied the lanes.
    emptied: u64,
}

impl Lanes {
    pub fn new(limits: LaneLimits) -> Self {
        Self {
            limits,
            next_order: 0,
            state: VecDeque::new(),
            activity: VecDeque::new(),
            marks: VecDeque::new(),
            resync: None,
            queued: 0,
            held: None,
            in_flight: VecDeque::new(),
            in_flight_bytes: 0,
            interest: None,
            emptied: 0,
        }
    }

    fn order(&mut self) -> u64 {
        let order = self.next_order;
        self.next_order += 1;
        order
    }

    /// `true` when the phone wants this live activity now.
    fn wants(&self, activity: &ActivityEvent) -> bool {
        self.interest.as_ref().is_some_and(|interest| {
            interest.front && interest.room.as_deref() == Some(activity.room_id.as_str())
        })
    }

    /// Puts an event in its lane. It never waits.
    pub fn push(&mut self, event: &Arc<PhoneEvent>) {
        match &**event {
            PhoneEvent::Activity(activity) => {
                if !self.wants(activity) {
                    return;
                }
                let order = self.order();
                if activity_bytes(activity) > EVENT_PAYLOAD_MAX || self.limits.activity == 0 {
                    self.mark_lost(order, activity.clone());
                } else {
                    if self.activity.len() >= self.limits.activity
                        && let Some((at, oldest)) = self.activity.pop_front()
                    {
                        self.queued = self.queued.saturating_sub(event_bytes(&oldest));
                        if let PhoneEvent::Activity(oldest) = &*oldest {
                            self.mark_lost(at, oldest.clone());
                        }
                    }
                    self.queued += event_bytes(event);
                    self.activity.push_back((order, Arc::clone(event)));
                }
            }
            PhoneEvent::State { payload, .. } => {
                let order = self.order();
                if payload.len() > EVENT_PAYLOAD_MAX || self.state.len() >= self.limits.state {
                    self.lose(order, 1);
                } else {
                    self.queued += event_bytes(event);
                    self.state
                        .push_back((order, Item::Event(Arc::clone(event))));
                }
            }
            PhoneEvent::Unwritable { .. } => {
                let order = self.order();
                self.lose(order, 1);
            }
        }
        self.check_bytes();
    }

    /// Puts a notice in the state lane.
    pub fn push_notice(&mut self, notice: PhoneNoticeFrame) {
        let order = self.order();
        if self.state.len() >= self.limits.state {
            self.lose(order, 1);
        } else {
            self.queued += notice.bytes();
            self.state.push_back((order, Item::Notice(notice)));
        }
        self.check_bytes();
    }

    /// The mark of a dropped activity takes its place (#515).
    fn mark_lost(&mut self, order: u64, mut event: ActivityEvent) {
        let earlier = self
            .marks
            .iter()
            .position(|(_, mark)| mark.member_id == event.member_id)
            .and_then(|index| self.marks.remove(index))
            .map_or(0, |(_, mark)| {
                self.queued = self.queued.saturating_sub(activity_bytes(&mark));
                mark.lost.unwrap_or(0)
            });
        event.text = None;
        event.whole = false;
        event.skipped = None;
        event.lost = Some(earlier.saturating_add(1));
        self.queued += activity_bytes(&event);
        self.marks.push_back((order, event));
    }

    /// A state entry at `order` is lost: the resync moves to its place.
    fn lose(&mut self, order: u64, count: u64) {
        let lost = self.resync.map_or(0, |(_, lost)| lost);
        self.resync = Some((order, lost.saturating_add(count)));
    }

    /// The byte limit: when the lanes pass it, they are emptied, and one
    /// resync comes after each mark (section 6.3).
    fn check_bytes(&mut self) {
        if self.queued <= self.limits.bytes {
            return;
        }
        let mut lost = u64::try_from(self.state.len()).unwrap_or(u64::MAX);
        self.state.clear();
        match self.held.take() {
            Some((Prepared::Resync(count), _)) => lost = lost.saturating_add(u64::from(count)),
            Some((Prepared::State(_) | Prepared::Notice(_), _)) => lost = lost.saturating_add(1),
            // A live text that waits for credit is only live text: no mark.
            Some((Prepared::Json { .. }, _)) | None => {}
        }
        let dropped: Vec<(u64, Arc<PhoneEvent>)> = self.activity.drain(..).collect();
        self.queued = self
            .marks
            .iter()
            .map(|(_, mark)| activity_bytes(mark))
            .sum();
        for (at, event) in dropped {
            if let PhoneEvent::Activity(activity) = &*event {
                self.mark_lost(at, activity.clone());
            }
        }
        let order = self.order();
        self.lose(order, lost.max(1));
        self.emptied += 1;
    }

    /// The bytes in the lanes now.
    pub fn queued_bytes(&self) -> usize {
        self.queued
    }

    /// The bytes on the way now.
    pub fn in_flight_bytes(&self) -> usize {
        self.in_flight_bytes
    }

    /// The count of times that the byte limit emptied the lanes.
    pub fn emptied(&self) -> u64 {
        self.emptied
    }

    /// Sets the room that the phone shows. An activity of another room that
    /// waits does not go out.
    pub fn set_interest(&mut self, room: Option<String>, front: bool) {
        self.interest = Some(Interest { room, front });
    }

    /// An `Ack` of the phone. `false` when this connection did not send
    /// `seq` or the phone acknowledged it already: the `Ack` is ignored.
    pub fn ack(&mut self, seq: u64) -> bool {
        let Some(index) = self.in_flight.iter().position(|(sent, _)| *sent == seq) else {
            return false;
        };
        for _ in 0..=index {
            if let Some((_, bytes)) = self.in_flight.pop_front() {
                self.in_flight_bytes = self.in_flight_bytes.saturating_sub(bytes);
            }
        }
        true
    }

    /// The first place in the order of each lane.
    fn first(&self) -> Option<u64> {
        [
            self.state.front().map(|(order, _)| *order),
            self.activity.front().map(|(order, _)| *order),
            self.marks.front().map(|(order, _)| *order),
            self.resync.map(|(order, _)| order),
        ]
        .into_iter()
        .flatten()
        .min()
    }

    /// Chooses the next frame, in the order of the push.
    fn prepare(&mut self) -> Option<(Prepared, usize)> {
        loop {
            let first = self.first()?;
            if self.resync.map(|(order, _)| order) == Some(first) {
                let (_, lost) = self.resync.take()?;
                let lost = u32::try_from(lost).unwrap_or(u32::MAX);
                return Some((Prepared::Resync(lost), ENTRY_BYTES));
            }
            if self.state.front().map(|(order, _)| *order) == Some(first) {
                let (_, item) = self.state.pop_front()?;
                self.queued = self.queued.saturating_sub(item.bytes());
                return Some(match item {
                    Item::Event(event) => {
                        let bytes = event_bytes(&event);
                        (Prepared::State(event), bytes)
                    }
                    Item::Notice(notice) => {
                        let bytes = notice.bytes();
                        (Prepared::Notice(notice), bytes)
                    }
                });
            }
            if self.marks.front().map(|(order, _)| *order) == Some(first) {
                let (_, mark) = self.marks.pop_front()?;
                self.queued = self.queued.saturating_sub(activity_bytes(&mark));
                return Some(activity_json(mark));
            }
            let (_, event) = self.activity.pop_front()?;
            self.queued = self.queued.saturating_sub(event_bytes(&event));
            let PhoneEvent::Activity(activity) = &*event else {
                continue;
            };
            if !self.wants(activity) {
                continue;
            }
            let mut joined = activity.clone();
            self.join_next(&mut joined);
            return Some(activity_json(joined));
        }
    }

    /// Joins each next live text into `into` while it is next in the order
    /// and joins with it. An activity that the phone does not want is
    /// dropped on the way: it is not between the two for the phone.
    fn join_next(&mut self, into: &mut ActivityEvent) {
        while self.activity.front().map(|(order, _)| *order) == self.first() {
            let Some((_, next)) = self.activity.front() else {
                return;
            };
            let PhoneEvent::Activity(next) = &**next else {
                return;
            };
            if !self.wants(next) {
                if let Some((_, gone)) = self.activity.pop_front() {
                    self.queued = self.queued.saturating_sub(event_bytes(&gone));
                }
                continue;
            }
            if !joins(into, next) {
                return;
            }
            let more = next.text.clone().unwrap_or_default();
            if let Some(text) = into.text.as_mut() {
                text.push_str(&more);
            }
            if let Some((_, gone)) = self.activity.pop_front() {
                self.queued = self.queued.saturating_sub(event_bytes(&gone));
            }
        }
    }

    /// Takes the next frame when the credit permits it, with its `seq` from
    /// `seq`. `None` when nothing waits or the credit is used.
    pub fn take(&mut self, seq: &AtomicU64) -> Option<Frame> {
        if self.held.is_none() {
            self.held = self.prepare();
            if let Some((_, bytes)) = &self.held {
                self.queued += bytes;
            }
        }
        let estimate = match &self.held {
            Some((prepared, _)) => prepared_len(prepared),
            None => return None,
        };
        if self.in_flight_bytes > 0
            && self.in_flight_bytes.saturating_add(estimate) > self.limits.credit
        {
            return None;
        }
        let (prepared, held_bytes) = self.held.take()?;
        self.queued = self.queued.saturating_sub(held_bytes);
        let seq = seq.fetch_add(1, Ordering::SeqCst);
        let (body, len) = match prepared {
            Prepared::State(event) => {
                let len = match &*event {
                    PhoneEvent::State { name, payload } => {
                        let name = serde_json::to_string(name).unwrap_or_default();
                        LENGTH_BYTES + event_json_len(&seq.to_string(), &name, payload)
                    }
                    _ => 0,
                };
                (FrameBody::State(event), len)
            }
            Prepared::Json { name, payload } => {
                let bytes = event_frame(seq, name, &payload);
                let len = bytes.len();
                (FrameBody::Bytes(bytes), len)
            }
            Prepared::Resync(lost) => {
                let payload = serde_json::to_string(&CoreResync { lost }).unwrap_or_default();
                let bytes = event_frame(seq, CORE_RESYNC, &payload);
                let len = bytes.len();
                (FrameBody::Bytes(bytes), len)
            }
            Prepared::Notice(notice) => {
                let push = Push::Notice {
                    seq,
                    kind: notice.kind,
                    room_id: notice.room_id,
                    room_name: notice.room_name,
                    member_name: notice.member_name,
                    count: notice.count,
                };
                let bytes =
                    aichatrooms_remote::wire::encode(&push, PUSH_FRAME_MAX).unwrap_or_default();
                let len = bytes.len();
                (FrameBody::Bytes(bytes), len)
            }
        };
        self.in_flight.push_back((seq, len));
        self.in_flight_bytes += len;
        Some(Frame { seq, body })
    }
}

fn json(name: &'static str, payload: String) -> (Prepared, usize) {
    let bytes = ENTRY_BYTES + payload.len();
    (Prepared::Json { name, payload }, bytes)
}

/// The JSON of an activity. One that does not fit becomes its mark.
fn activity_json(activity: ActivityEvent) -> (Prepared, usize) {
    match serde_json::to_string(&activity) {
        Ok(payload) if payload.len() <= EVENT_PAYLOAD_MAX => json(MEMBER_ACTIVITY, payload),
        _ => {
            let mut mark = activity;
            mark.text = None;
            mark.whole = false;
            mark.skipped = None;
            mark.lost = Some(mark.lost.unwrap_or(0).saturating_add(1));
            json(
                MEMBER_ACTIVITY,
                serde_json::to_string(&mark).unwrap_or_default(),
            )
        }
    }
}

/// The length of the frame of `prepared`, with the longest `seq`.
fn prepared_len(prepared: &Prepared) -> usize {
    const SEQ: usize = 20;
    match prepared {
        Prepared::State(event) => match &**event {
            PhoneEvent::State { name, payload } => {
                LENGTH_BYTES + ENTRY_BYTES + SEQ + name.len() + payload.len()
            }
            _ => ENTRY_BYTES,
        },
        Prepared::Json { name, payload } => {
            LENGTH_BYTES + ENTRY_BYTES + SEQ + name.len() + payload.len()
        }
        Prepared::Resync(_) => LENGTH_BYTES + ENTRY_BYTES + SEQ,
        Prepared::Notice(notice) => LENGTH_BYTES + SEQ + notice.bytes(),
    }
}

/// `true` when `next` joins into `into` (section 6.3).
fn joins(into: &ActivityEvent, next: &ActivityEvent) -> bool {
    let live = |event: &ActivityEvent| {
        matches!(event.kind, ActivityKind::Text | ActivityKind::Thinking)
            && event.text.is_some()
            && !event.whole
            && event.skipped.is_none()
            && event.lost.is_none()
    };
    live(into)
        && live(next)
        && into.member_id == next.member_id
        && into.room_id == next.room_id
        && into.turn_id == next.turn_id
        && into.kind == next.kind
        && into.text.as_ref().map_or(0, String::len) + next.text.as_ref().map_or(0, String::len)
            <= JOIN_MAX
}

// ---------------------------------------------------------------------------
// The outbox of one connection

/// The lanes of one connection, as a target of the fan-out point, with the
/// wake of its send loop.
pub struct Outbox {
    lanes: Mutex<Lanes>,
    wake: Notify,
    seq: Arc<AtomicU64>,
}

impl PhoneTarget for Outbox {
    fn push(&self, event: &Arc<PhoneEvent>) {
        self.lock().push(event);
        self.wake.notify_one();
    }
}

impl Outbox {
    /// New lanes. `seq` gives the `seq` of each frame: one counter for each
    /// boot, so that each `seq` is unique.
    pub fn new(limits: LaneLimits, seq: Arc<AtomicU64>) -> Self {
        Self {
            lanes: Mutex::new(Lanes::new(limits)),
            wake: Notify::new(),
            seq,
        }
    }

    fn lock(&self) -> MutexGuard<'_, Lanes> {
        self.lanes.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Puts a notice in the lanes.
    pub fn notice(&self, notice: PhoneNoticeFrame) {
        self.lock().push_notice(notice);
        self.wake.notify_one();
    }

    /// The `Interest` of the phone.
    pub fn set_interest(&self, room: Option<String>, front: bool) {
        self.lock().set_interest(room, front);
        self.wake.notify_one();
    }

    /// The `Ack` of the phone. `false` when it is ignored.
    pub fn ack(&self, seq: u64) -> bool {
        let taken = self.lock().ack(seq);
        if taken {
            self.wake.notify_one();
        }
        taken
    }

    /// The next frame when the credit permits it.
    pub fn take(&self) -> Option<Frame> {
        self.lock().take(&self.seq)
    }

    /// Waits until a push, a notice, an `Interest` or an `Ack` comes.
    pub async fn changed(&self) {
        self.wake.notified().await;
    }

    /// The bytes in the lanes now.
    pub fn queued_bytes(&self) -> usize {
        self.lock().queued_bytes()
    }

    /// The bytes on the way now.
    pub fn in_flight_bytes(&self) -> usize {
        self.lock().in_flight_bytes()
    }

    /// The count of times that the byte limit emptied the lanes.
    pub fn emptied(&self) -> u64 {
        self.lock().emptied()
    }
}

/// The send loop of one connection: it opens the event stream after the
/// Welcome and writes each frame that the credit permits. It ends with the
/// connection.
pub async fn send_loop(connection: Connection, outbox: Arc<Outbox>) {
    let opened = tokio::select! {
        opened = connection.open_uni() => opened,
        _ = connection.closed() => return,
    };
    let Ok(mut stream) = opened else {
        return;
    };
    // The events go before the calls (section 7.1).
    let _ = stream.set_priority(1);
    loop {
        match outbox.take() {
            Some(frame) => {
                let bytes = frame.into_bytes();
                let written = tokio::select! {
                    written = stream.write_all(&bytes) => written.is_ok(),
                    _ = connection.closed() => false,
                };
                if !written {
                    return;
                }
            }
            None => {
                tokio::select! {
                    () = outbox.changed() => {}
                    _ = connection.closed() => return,
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// The connected phones

/// The state of the lanes of one connection, for the tests and the log.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LaneStats {
    /// The bytes that wait in the lanes.
    pub queued: usize,
    /// The bytes on the way that the phone did not acknowledge.
    pub in_flight: usize,
    /// The count of times that the byte limit emptied the lanes.
    pub emptied: u64,
}

/// The outbox of each open connection by its ID, with the key of its phone.
type OpenLanes = HashMap<u64, ([u8; 32], Arc<Outbox>)>;

/// The outboxes of the connected phones, and the `seq` counter of the boot.
pub struct Phones {
    seq: Arc<AtomicU64>,
    limits: LaneLimits,
    open: Mutex<OpenLanes>,
}

impl Phones {
    pub fn new(limits: LaneLimits) -> Self {
        Self {
            seq: Arc::new(AtomicU64::new(1)),
            limits,
            open: Mutex::new(HashMap::new()),
        }
    }

    fn lock(&self) -> MutexGuard<'_, OpenLanes> {
        self.open.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The new lanes of the connection `id` of the phone `key`.
    pub fn open(&self, id: u64, key: [u8; 32]) -> Arc<Outbox> {
        let outbox = Arc::new(Outbox::new(self.limits, Arc::clone(&self.seq)));
        self.lock().insert(id, (key, Arc::clone(&outbox)));
        outbox
    }

    /// The lanes of the connection `id` go.
    pub fn close(&self, id: u64) {
        self.lock().remove(&id);
    }

    /// The count of open lanes.
    pub fn len(&self) -> usize {
        self.lock().len()
    }

    /// `true` with no open lanes.
    pub fn is_empty(&self) -> bool {
        self.lock().is_empty()
    }

    /// The state of the lanes of each connection of the phone `key`.
    pub fn stats(&self, key: &[u8; 32]) -> Vec<LaneStats> {
        self.lock()
            .values()
            .filter(|(phone, _)| phone == key)
            .map(|(_, outbox)| LaneStats {
                queued: outbox.queued_bytes(),
                in_flight: outbox.in_flight_bytes(),
                emptied: outbox.emptied(),
            })
            .collect()
    }

    /// Gives `notice` to each connected phone but `except`. It never waits.
    pub fn notice(&self, notice: &PhoneNoticeFrame, except: Option<&[u8; 32]>) {
        let targets: Vec<Arc<Outbox>> = self
            .lock()
            .values()
            .filter(|(key, _)| Some(key) != except)
            .map(|(_, outbox)| Arc::clone(outbox))
            .collect();
        for outbox in targets {
            outbox.notice(notice.clone());
        }
    }

    /// Gives `notice` to each connection of the phone `key`.
    pub fn notice_to(&self, notice: &PhoneNoticeFrame, key: &[u8; 32]) {
        let targets: Vec<Arc<Outbox>> = self
            .lock()
            .values()
            .filter(|(phone, _)| phone == key)
            .map(|(_, outbox)| Arc::clone(outbox))
            .collect();
        for outbox in targets {
            outbox.notice(notice.clone());
        }
    }
}

#[cfg(test)]
mod tests {
    use aichatrooms_remote::wire::{EVENT_PAYLOAD_MAX, PUSH_FRAME_MAX, Push, decode};

    use super::*;
    use crate::model::{MemberId, RoomId, TurnId};

    fn state(n: usize) -> Arc<PhoneEvent> {
        Arc::new(PhoneEvent::State {
            name: crate::events::ROOM_CHANGED,
            payload: format!("{{\"n\":{n}}}").into_boxed_str(),
        })
    }

    fn big_state(bytes: usize) -> Arc<PhoneEvent> {
        Arc::new(PhoneEvent::State {
            name: crate::events::MESSAGE_APPENDED,
            payload: format!("\"{}\"", "x".repeat(bytes.saturating_sub(2))).into_boxed_str(),
        })
    }

    fn text(room: &str, member: &str, turn: &str, body: &str) -> ActivityEvent {
        ActivityEvent {
            room_id: RoomId::from(room),
            member_id: MemberId::from(member),
            turn_id: Some(TurnId::from(turn)),
            kind: ActivityKind::Text,
            text: Some(body.to_owned()),
            tool: None,
            ok: None,
            stop: None,
            whole: false,
            skipped: None,
            lost: None,
        }
    }

    fn activity(event: ActivityEvent) -> Arc<PhoneEvent> {
        Arc::new(PhoneEvent::Activity(event))
    }

    fn lanes() -> Lanes {
        let mut lanes = Lanes::new(LaneLimits::default());
        lanes.set_interest(Some("r".into()), true);
        lanes
    }

    /// Takes each frame, with an `Ack` after each one, and reads it.
    fn drain(lanes: &mut Lanes, seq: &AtomicU64) -> Vec<Push> {
        let mut out = Vec::new();
        while let Some(frame) = lanes.take(seq) {
            let id = frame.seq();
            let bytes = frame.into_bytes();
            out.push(decode::<Push>(&bytes, PUSH_FRAME_MAX).unwrap());
            assert!(lanes.ack(id));
        }
        out
    }

    fn names(pushes: &[Push]) -> Vec<String> {
        pushes
            .iter()
            .map(|push| match push {
                Push::Event { name, payload, .. } if name == MEMBER_ACTIVITY => format!(
                    "a:{}{}",
                    payload["text"].as_str().unwrap_or("-"),
                    payload
                        .get("lost")
                        .map_or(String::new(), |lost| format!("/lost{lost}"))
                ),
                Push::Event { name, payload, .. } if name == CORE_RESYNC => {
                    format!("resync{}", payload["lost"])
                }
                Push::Event { payload, .. } => format!("s{}", payload["n"]),
                Push::Notice { kind, .. } => format!("n:{kind}"),
            })
            .collect()
    }

    #[test]
    fn the_limits_of_the_lanes_are_named() {
        assert_eq!(LANE_BYTES, 8 * 1024 * 1024);
        assert_eq!(CREDIT_BYTES, 256 * 1024);
        assert_eq!(LaneLimits::default().state, 1024);
        assert_eq!(LaneLimits::default().activity, 256);
    }

    #[test]
    fn an_event_frame_reads_as_a_push() {
        let bytes = event_frame(7, "room://changed", "{\"id\":\"r\",\"t\":\"\\\"q\"}");
        let len = u32::from_be_bytes(bytes[..4].try_into().unwrap()) as usize;
        assert_eq!(len, bytes.len() - LENGTH_BYTES);
        let push: Push = decode(&bytes, PUSH_FRAME_MAX).unwrap();
        assert_eq!(
            push,
            Push::Event {
                seq: 7,
                name: "room://changed".into(),
                payload: serde_json::json!({ "id": "r", "t": "\"q" }),
            }
        );
        // The same bytes as `wire::encode` of the frame.
        assert_eq!(
            bytes,
            aichatrooms_remote::wire::encode(&push, PUSH_FRAME_MAX).unwrap()
        );
    }

    #[test]
    fn the_lanes_keep_the_order_of_push_and_join_two_live_texts() {
        let seq = AtomicU64::new(1);
        let mut lanes = lanes();
        lanes.push(&state(1));
        lanes.push(&activity(text("r", "m", "t", "a")));
        lanes.push(&activity(text("r", "m", "t", "b")));
        lanes.push(&state(2));
        lanes.push(&activity(text("r", "m", "t", "c")));
        lanes.push(&activity(text("r", "other", "t", "d")));
        assert_eq!(
            names(&drain(&mut lanes, &seq)),
            ["s1", "a:ab", "s2", "a:c", "a:d"]
        );
        assert_eq!(lanes.queued_bytes(), 0);
    }

    #[test]
    fn a_mark_an_open_part_and_another_kind_never_join() {
        let seq = AtomicU64::new(1);
        let mut lanes = lanes();
        let mut whole = text("r", "m", "t", "w");
        whole.whole = true;
        let mut thinking = text("r", "m", "t", "k");
        thinking.kind = ActivityKind::Thinking;
        let mut other_turn = text("r", "m", "t2", "o");
        other_turn.turn_id = Some(TurnId::from("t2"));
        for event in [
            text("r", "m", "t", "a"),
            whole,
            text("r", "m", "t", "b"),
            thinking,
            other_turn,
        ] {
            lanes.push(&activity(event));
        }
        assert_eq!(
            names(&drain(&mut lanes, &seq)),
            ["a:a", "a:w", "a:b", "a:k", "a:o"]
        );
    }

    /// Round 1 review of PR #600 (mutation R20): two live texts join up to
    /// [`JOIN_MAX`] bytes together, and not one byte over.
    #[test]
    fn two_live_texts_join_at_the_join_limit_and_not_one_byte_over() {
        let seq = AtomicU64::new(1);
        let half = "x".repeat(JOIN_MAX / 2);
        let mut at = lanes();
        at.push(&activity(text("r", "m", "t", &half)));
        at.push(&activity(text("r", "m", "t", &half)));
        let pushes = drain(&mut at, &seq);
        assert_eq!(pushes.len(), 1, "at the limit the texts join");
        let mut over = lanes();
        over.push(&activity(text("r", "m", "t", &half)));
        over.push(&activity(text("r", "m", "t", &format!("{half}y"))));
        let pushes = drain(&mut over, &seq);
        assert_eq!(pushes.len(), 2, "one byte over the limit: no join");
    }

    #[test]
    fn activity_goes_only_to_the_room_in_front() {
        let seq = AtomicU64::new(1);
        let mut lanes = Lanes::new(LaneLimits::default());
        // No interest yet: no activity.
        lanes.push(&activity(text("r", "m", "t", "a")));
        lanes.set_interest(Some("r".into()), false);
        lanes.push(&activity(text("r", "m", "t", "b")));
        lanes.set_interest(Some("r".into()), true);
        lanes.push(&activity(text("other", "m", "t", "c")));
        lanes.push(&activity(text("r", "m", "t", "d")));
        // The phone goes to the background before the send.
        lanes.push(&state(1));
        assert_eq!(names(&drain(&mut lanes, &seq)), ["a:d", "s1"]);
        lanes.push(&activity(text("r", "m", "t", "e")));
        lanes.set_interest(Some("r".into()), false);
        assert_eq!(names(&drain(&mut lanes, &seq)), Vec::<String>::new());
    }

    #[test]
    fn a_full_state_lane_gives_one_resync_and_a_full_activity_lane_marks_its_drops() {
        let seq = AtomicU64::new(1);
        let mut lanes = Lanes::new(LaneLimits {
            state: 2,
            activity: 1,
            ..LaneLimits::default()
        });
        lanes.set_interest(Some("r".into()), true);
        for n in 1..=4 {
            lanes.push(&state(n));
        }
        lanes.push(&activity(text("r", "m", "t", "a")));
        lanes.push(&activity(text("r", "m", "t", "b")));
        assert_eq!(
            names(&drain(&mut lanes, &seq)),
            ["s1", "s2", "resync2", "a:-/lost1", "a:b"]
        );
    }

    #[test]
    fn the_byte_limit_empties_the_lanes_at_one_over_and_not_at_the_limit() {
        let seq = AtomicU64::new(1);
        let event = big_state(1000);
        let one = event_bytes(&event);
        let limits = LaneLimits {
            bytes: one * 3,
            ..LaneLimits::default()
        };
        let mut lanes = Lanes::new(limits);
        for _ in 0..3 {
            lanes.push(&event);
        }
        // At the limit: nothing is lost.
        assert_eq!(lanes.queued_bytes(), limits.bytes);
        assert_eq!(lanes.emptied(), 0);
        // One more byte than the limit: the lanes are emptied, one resync.
        lanes.push(&state(9));
        assert_eq!(lanes.emptied(), 1);
        assert!(lanes.queued_bytes() <= limits.bytes);
        assert_eq!(names(&drain(&mut lanes, &seq)), ["resync4"]);
    }

    #[test]
    fn an_empty_at_the_byte_limit_keeps_each_mark_before_its_resync() {
        let seq = AtomicU64::new(1);
        let mut lanes = Lanes::new(LaneLimits {
            bytes: 4096,
            activity: 1,
            ..LaneLimits::default()
        });
        lanes.set_interest(Some("r".into()), true);
        lanes.push(&activity(text("r", "m", "t", "a")));
        lanes.push(&activity(text("r", "m", "t", "b")));
        lanes.push(&big_state(5000));
        let pushes = names(&drain(&mut lanes, &seq));
        assert_eq!(pushes, ["a:-/lost2", "resync1"]);
    }

    #[test]
    fn a_phone_that_never_acks_holds_at_most_the_credit_and_the_byte_limit() {
        let seq = AtomicU64::new(1);
        let mut lanes = Lanes::new(LaneLimits::default());
        let event = big_state(60 * 1024);
        let mut sent = 0usize;
        for _ in 0..1000 {
            lanes.push(&event);
            while let Some(frame) = lanes.take(&seq) {
                sent += frame.into_bytes().len();
            }
            assert!(lanes.queued_bytes() <= LANE_BYTES);
            assert!(lanes.in_flight_bytes() <= CREDIT_BYTES);
        }
        assert!(sent <= CREDIT_BYTES, "{sent}");
        assert!(lanes.emptied() > 0);
    }

    #[test]
    fn the_credit_permits_frames_up_to_its_bytes_and_one_large_frame_alone() {
        let seq = AtomicU64::new(1);
        let event = big_state(1000);
        let limits = LaneLimits {
            credit: 3000,
            ..LaneLimits::default()
        };
        let mut lanes = Lanes::new(limits);
        for _ in 0..5 {
            lanes.push(&event);
        }
        let mut first = Vec::new();
        while let Some(frame) = lanes.take(&seq) {
            first.push(frame.seq());
            let _ = frame.into_bytes();
        }
        assert_eq!(
            first.len(),
            2,
            "two frames of about 1 KiB fit in 3000 bytes"
        );
        assert!(lanes.in_flight_bytes() <= limits.credit);
        // An `Ack` of a seq that this connection never sent is ignored.
        assert!(!lanes.ack(9_999));
        assert!(!lanes.ack(0));
        assert!(lanes.take(&seq).is_none());
        // The cumulative `Ack` of the last frame frees both.
        assert!(lanes.ack(first[1]));
        assert_eq!(lanes.in_flight_bytes(), 0);
        assert!(!lanes.ack(first[0]), "an Ack that came already");
        // A frame larger than the credit goes out alone.
        let mut lanes = Lanes::new(limits);
        lanes.push(&big_state(5000));
        lanes.push(&event);
        let large = lanes.take(&seq).unwrap();
        assert!(lanes.take(&seq).is_none());
        assert!(lanes.ack(large.seq()));
        assert!(lanes.take(&seq).is_some());
    }

    #[test]
    fn an_event_over_its_size_limit_becomes_a_resync() {
        let seq = AtomicU64::new(1);
        let mut lanes = Lanes::new(LaneLimits::default());
        lanes.push(&big_state(EVENT_PAYLOAD_MAX));
        lanes.push(&big_state(EVENT_PAYLOAD_MAX + 1));
        let pushes = drain(&mut lanes, &seq);
        assert_eq!(pushes.len(), 2);
        assert!(matches!(&pushes[1], Push::Event { name, .. } if name == CORE_RESYNC));
    }

    #[test]
    fn each_seq_of_a_boot_is_unique_across_connections() {
        let phones = Phones::new(LaneLimits::default());
        let first = phones.open(1, [1; 32]);
        let second = phones.open(2, [1; 32]);
        first.push(&state(1));
        second.push(&state(2));
        let a = first.take().unwrap().seq();
        let b = second.take().unwrap().seq();
        assert_ne!(a, b);
        // The `Ack` of the old connection does not free the new one.
        assert!(!second.ack(a));
        assert!(second.ack(b));
        phones.close(1);
        assert_eq!(phones.len(), 1);
    }

    #[test]
    fn a_notice_goes_to_each_phone_but_the_new_one() {
        let phones = Phones::new(LaneLimits::default());
        let old = phones.open(1, [1; 32]);
        let new = phones.open(2, [2; 32]);
        phones.notice(
            &PhoneNoticeFrame {
                kind: NEW_PHONE_NOTICE.into(),
                room_id: None,
                room_name: "Desk".into(),
                member_name: Some("Pixel".into()),
                count: 1,
            },
            Some(&[2; 32]),
        );
        assert!(new.take().is_none());
        let bytes = old.take().unwrap().into_bytes();
        let push: Push = decode(&bytes, PUSH_FRAME_MAX).unwrap();
        assert!(
            matches!(push, Push::Notice { kind, member_name: Some(name), .. }
            if kind == NEW_PHONE_NOTICE && name == "Pixel")
        );
    }
}

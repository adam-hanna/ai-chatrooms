//! The order of the events of a phone (phone issue 2.1;
//! `docs/design-phone.md`, sections 6.3, 7.1 and 21.1): each phone gets the
//! events in the order of the window, with a `seq` that only grows, and
//! the join of live texts changes no order. A property test on the fan-out
//! point and the lanes, and one run end to end on 127.0.0.1.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "A test fails with a panic."
)]

mod remote_rig;

use std::sync::Arc;
use std::sync::atomic::AtomicU64;

use ai_chatrooms::commands::post_message_with;
use ai_chatrooms::events::{
    DataChanged, DataPart, EventSink, FanoutSink, MEMBER_ACTIVITY, MESSAGE_APPENDED, PhoneTarget,
    RecordingSink, UiEvent, payload_json,
};
use ai_chatrooms::model::{
    ActivityEvent, ActivityKind, MemberId, MessageDraft, PermissionPreset, RoomId, TurnId,
};
use ai_chatrooms::remote::phones::{LaneLimits, Outbox};
use aichatrooms_remote::surface;
use aichatrooms_remote::wire::{self, PUSH_FRAME_MAX, Push};
use proptest::prelude::*;
use remote_rig::{Options, Rig, guard};
use serde_json::Value;

/// One step of a run.
#[derive(Clone, Debug)]
enum Op {
    /// A state event.
    Data(u8),
    /// An activity of the room in front (`true`) or of another room.
    Text {
        front: bool,
        member: u8,
        turn: u8,
        whole: bool,
        text: String,
    },
    /// A tool call: never joins.
    Tool { member: u8 },
    /// Phone `n` takes and acknowledges up to `count` frames.
    Take { phone: u8, count: u8 },
}

fn op() -> impl Strategy<Value = Op> {
    prop_oneof![
        (0u8..8).prop_map(Op::Data),
        (any::<bool>(), 0u8..2, 0u8..2, any::<bool>(), "[a-z]{0,5}").prop_map(
            |(front, member, turn, whole, text)| Op::Text {
                front,
                member,
                turn,
                whole,
                text
            }
        ),
        (0u8..2).prop_map(|member| Op::Tool { member }),
        (0u8..2, 0u8..4).prop_map(|(phone, count)| Op::Take { phone, count }),
    ]
}

const FRONT: &str = "room-front";

fn data(n: u8) -> UiEvent {
    let parts = [
        DataPart::AgentDefaults,
        DataPart::RoomDefaults,
        DataPart::Notifications,
        DataPart::Providers,
        DataPart::RepoTrust,
        DataPart::ApprovalRules,
        DataPart::Templates,
        DataPart::Worktrees,
    ];
    UiEvent::DataChanged(DataChanged {
        part: parts[usize::from(n) % parts.len()],
    })
}

fn activity(
    room: &str,
    member: u8,
    turn: u8,
    kind: ActivityKind,
    whole: bool,
    text: Option<String>,
) -> UiEvent {
    UiEvent::Activity(ActivityEvent {
        room_id: RoomId::from(room),
        member_id: MemberId::from(format!("m{member}").as_str()),
        turn_id: Some(TurnId::from(format!("t{turn}").as_str())),
        kind,
        text,
        tool: (kind == ActivityKind::ToolCall).then(|| "Read".to_owned()),
        ok: None,
        stop: None,
        whole,
        skipped: None,
        lost: None,
    })
}

/// A frame as the test reads it: name and payload.
type Seen = (String, Value);

/// Joins each run of live texts that the lanes may join: the same member,
/// turn and kind, not whole. Both sides get the same form.
fn normal(events: &[Seen]) -> Vec<Seen> {
    let live = |(name, payload): &Seen| {
        name == MEMBER_ACTIVITY
            && matches!(payload["kind"].as_str(), Some("text" | "thinking"))
            && payload["text"].is_string()
            && payload["whole"] != Value::Bool(true)
            && payload.get("skipped").is_none_or(Value::is_null)
            && payload.get("lost").is_none_or(Value::is_null)
    };
    let mut out: Vec<Seen> = Vec::new();
    for seen in events {
        if let Some(last) = out.last_mut()
            && live(last)
            && live(seen)
            && ["memberId", "roomId", "turnId", "kind"]
                .iter()
                .all(|key| last.1[key] == seen.1[key])
        {
            let more = seen.1["text"].as_str().unwrap().to_owned();
            let text = format!("{}{more}", last.1["text"].as_str().unwrap());
            last.1["text"] = Value::String(text);
            continue;
        }
        out.push(seen.clone());
    }
    out
}

/// The window events that the phone wants, in the order of the window.
fn wanted(window: &[UiEvent]) -> Vec<Seen> {
    window
        .iter()
        .filter(|event| surface::phone_may_get(event.name()))
        .filter(|event| match event {
            UiEvent::Activity(activity) => activity.room_id.as_str() == FRONT,
            _ => true,
        })
        .map(|event| {
            let payload: Value = serde_json::from_str(&payload_json(event).unwrap()).unwrap();
            (event.name().to_owned(), payload)
        })
        .collect()
}

/// Takes up to `count` frames of `outbox`, each with its `Ack`.
fn take(outbox: &Outbox, count: usize, seen: &mut Vec<Seen>, last: &mut u64) {
    for _ in 0..count {
        let Some(frame) = outbox.take() else {
            return;
        };
        let seq = frame.seq();
        assert!(seq > *last, "the seq only grows: {seq} after {last}");
        *last = seq;
        let push: Push = wire::decode(&frame.into_bytes(), PUSH_FRAME_MAX).unwrap();
        match push {
            Push::Event {
                seq: inner,
                name,
                payload,
            } => {
                assert_eq!(inner, seq);
                seen.push((name, payload));
            }
            Push::Notice { .. } => panic!("no notice in this run"),
        }
        assert!(outbox.ack(seq));
        // A second `Ack` of the same seq is ignored.
        assert!(!outbox.ack(seq));
    }
}

fn run(ops: &[Op]) {
    let window = Arc::new(RecordingSink::new());
    let fanout = FanoutSink::new(Arc::clone(&window) as Arc<dyn EventSink>);
    let seq = Arc::new(AtomicU64::new(1));
    let phones: Vec<Arc<Outbox>> = (0..2)
        .map(|_| {
            let outbox = Arc::new(Outbox::new(LaneLimits::default(), Arc::clone(&seq)));
            outbox.set_interest(Some(FRONT.to_owned()), true);
            let _ = fanout.add_phone(Arc::clone(&outbox) as Arc<dyn PhoneTarget>);
            outbox
        })
        .collect();
    let mut seen = [Vec::new(), Vec::new()];
    let mut last = [0u64, 0u64];
    for op in ops {
        match op {
            Op::Data(n) => fanout.emit(data(*n)),
            Op::Text {
                front,
                member,
                turn,
                whole,
                text,
            } => fanout.emit(activity(
                if *front { FRONT } else { "room-other" },
                *member,
                *turn,
                ActivityKind::Text,
                *whole,
                Some(text.clone()),
            )),
            Op::Tool { member } => fanout.emit(activity(
                FRONT,
                *member,
                0,
                ActivityKind::ToolCall,
                false,
                None,
            )),
            Op::Take { phone, count } => {
                let n = usize::from(*phone);
                take(&phones[n], usize::from(*count), &mut seen[n], &mut last[n]);
            }
        }
    }
    let expected = normal(&wanted(&window.events()));
    for n in 0..2 {
        take(&phones[n], usize::MAX, &mut seen[n], &mut last[n]);
        assert_eq!(normal(&seen[n]), expected, "phone {n}");
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]
    #[test]
    fn each_phone_gets_the_events_in_the_order_of_the_window(ops in prop::collection::vec(op(), 0..80)) {
        run(&ops);
    }
}

#[test]
fn the_window_never_sends_remote_changed_to_a_phone() {
    assert!(!surface::phone_may_get(
        ai_chatrooms::events::REMOTE_CHANGED
    ));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_real_client_gets_the_messages_in_the_order_of_the_window() {
    let rig = Rig::start(Options::default()).await;
    let (room, _) = rig
        .room("order", &[("a", PermissionPreset::Ask, "p")])
        .await;
    let phone = rig.add_phone("Pixel").await;
    let mut client = rig.link(&phone).await;
    client.welcome().await;
    const COUNT: usize = 20;
    for n in 0..COUNT {
        post_message_with(
            &rig.core,
            room.clone(),
            MessageDraft {
                to: vec!["a".into()],
                body: format!("message {n}"),
                kind: None,
                reply_to: None,
                urgent: false,
            },
        )
        .await
        .unwrap_or_else(|error| panic!("{error:?}"));
    }
    let mut bodies = Vec::new();
    let mut last = 0;
    guard("each message", async {
        while bodies.len() < COUNT {
            if let Push::Event { seq, name, payload } = client.push().await {
                assert!(seq > last);
                last = seq;
                if name == MESSAGE_APPENDED
                    && let Some(body) = payload["body"].as_str()
                    && body.starts_with("message ")
                {
                    bodies.push(body.to_owned());
                }
            }
        }
    })
    .await;
    let window: Vec<String> = rig
        .window
        .events()
        .into_iter()
        .filter_map(|event| match event {
            UiEvent::MessageAppended(message) if message.body.starts_with("message ") => {
                Some(message.body)
            }
            _ => None,
        })
        .collect();
    assert_eq!(bodies, window);
    client.stop().await;
    rig.stop().await;
}

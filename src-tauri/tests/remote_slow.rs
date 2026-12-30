//! A slow phone (phone issue 2.1; `docs/design-phone.md`, sections 6.3,
//! 6.5, 7.1 and 21.1): the real core with a `FakeProvider` and the real
//! remote service on 127.0.0.1. The lanes stay bounded, a large answer that
//! the phone reads slowly does not hold up an event, and the window does
//! not wait. It prints the bytes of the open of a room with 50 messages and
//! 5 turns. Each wait has a bound.
//!
//! The slow link is a phone that reads slowly: QUIC flow control then
//! holds the computer back. A UDP proxy with a delay does not work on
//! 127.0.0.1: the hole punching of `iroh` finds the direct address of the
//! phone and leaves the proxy.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "A test fails with a panic."
)]

mod remote_rig;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use ai_chatrooms::commands::{post_message_with, set_room_state_with};
use ai_chatrooms::drivers::fake::{FakeScript, FakeStep, FakeTurn};
use ai_chatrooms::events::{DataChanged, DataPart, UiEvent};
use ai_chatrooms::model::{
    ActivityEvent, ActivityKind, MemberState, MessageDraft, PermissionPreset, RoomAction, RoomId,
};
use ai_chatrooms::remote::phones::{CREDIT_BYTES, LANE_BYTES};
use aichatrooms_remote::client::LinkEvent;
use aichatrooms_remote::wire::{
    self, CALL_FRAME_MAX, EVENT_PAYLOAD_MAX, FromPhone, LENGTH_BYTES, PUSH_FRAME_MAX, Push,
    REPLY_FRAME_MAX, Reply,
};
use remote_rig::{Options, Rig, call_of, guard, until};
use serde_json::{Value, json};

fn draft(to: &str, body: String) -> MessageDraft {
    MessageDraft {
        to: vec![to.to_owned()],
        body,
        kind: None,
        reply_to: None,
        urgent: false,
    }
}

/// One call and the bytes of its `Reply` frame on the wire.
async fn reply_bytes(raw: &remote_rig::Raw, command: &str, args: Value) -> usize {
    let (mut send, mut recv) = raw.connection().open_bi().await.unwrap();
    wire::write_frame(&mut send, &call_of(command, args), CALL_FRAME_MAX)
        .await
        .unwrap();
    send.finish().unwrap();
    let bytes = guard(command, recv.read_to_end(REPLY_FRAME_MAX + LENGTH_BYTES))
        .await
        .unwrap();
    let reply: Reply = wire::decode(&bytes, REPLY_FRAME_MAX).unwrap();
    assert!(matches!(reply, Reply::Done { .. }), "{command}: {reply:?}");
    bytes.len()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_open_of_a_room_with_50_messages_and_5_turns() {
    let rig = Rig::start(Options::default()).await;
    let prompt = "agent-prompt-of-a.";
    let answer =
        "The change is done. I read the files, ran the tests, and wrote the summary. ".repeat(4);
    rig.fake.script_for_text(
        prompt,
        FakeScript {
            turns: (0..5)
                .map(|_| FakeTurn::new(vec![FakeStep::Text(answer.clone())]))
                .collect(),
            ..FakeScript::default()
        },
    );
    let (room, members) = rig
        .room("slow", &[("a", PermissionPreset::Ask, prompt)])
        .await;
    rig.wait_state(&room, &members[0], MemberState::Idle).await;
    let body = |n: usize| {
        format!(
            "Message {n}: please look at the parser and the tests of the module, then tell me what fails."
        )
    };
    // 5 messages, each with its turn.
    for n in 0..5 {
        post_message_with(&rig.core, room.clone(), draft("a", body(n)))
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        rig.wait_state(&room, &members[0], MemberState::Idle).await;
    }
    // 45 more messages with no turn.
    set_room_state_with(&rig.core, room.clone(), RoomAction::Pause)
        .await
        .unwrap();
    for n in 5..50 {
        post_message_with(&rig.core, room.clone(), draft("a", body(n)))
            .await
            .unwrap();
    }
    let phone = rig.add_phone("Pixel").await;
    let raw = rig.raw(&phone).await;
    let member = members[0].as_str();
    let parts = [
        ("get_room", json!({ "roomId": room.as_str() })),
        ("read_messages", json!({ "roomId": room.as_str() })),
        ("read_room_events", json!({ "roomId": room.as_str() })),
        ("list_approvals", json!({})),
        (
            "read_transcript",
            json!({ "memberId": member, "limit": 5, "resultPreviewBytes": 2048 }),
        ),
    ];
    let mut total = 0;
    let mut text = Vec::new();
    for (command, args) in parts {
        let bytes = reply_bytes(&raw, command, args).await;
        total += bytes;
        text.push(format!("{command} {bytes}"));
    }
    let messages = reply_bytes(&raw, "read_messages", json!({ "roomId": room.as_str() })).await;
    assert!(messages > 50 * 80, "the 50 messages are in the answer");
    println!(
        "remote_slow: the open of a room with 50 messages and 5 turns: {total} bytes of answers ({})",
        text.join(", "),
    );
    raw.close().await;
    rig.stop().await;
}

fn big_activity(room: &RoomId, n: usize) -> UiEvent {
    UiEvent::Activity(ActivityEvent {
        room_id: room.clone(),
        member_id: ai_chatrooms::model::MemberId::from("m"),
        turn_id: None,
        kind: ActivityKind::Text,
        text: Some(format!("{n}:{}", "x".repeat(EVENT_PAYLOAD_MAX / 2))),
        tool: None,
        ok: None,
        stop: None,
        whole: false,
        skipped: None,
        lost: None,
    })
}

/// A phone that never sends an `Ack` and never reads its events: its lanes
/// stay inside their byte limit, the window gets each event at once, and
/// another phone gets its events.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_phone_that_never_acks_does_not_grow_memory_or_delay_the_window() {
    let rig = Rig::start(Options::default()).await;
    let room = RoomId::from("room-slow");
    let silent = rig.add_phone("Silent").await;
    let mut raw = rig.raw(&silent).await;
    raw.control(&FromPhone::Interest {
        room: Some(room.as_str().to_owned()),
        front: true,
    })
    .await;
    let other = rig.add_phone("Other").await;
    let mut client = rig.link(&other).await;
    client.welcome().await;
    // The Interest arrived: the lanes of the silent phone want the room.
    tokio::time::sleep(Duration::from_millis(100)).await;

    let events = rig.core.events();
    // 48 events of 512 KiB: 24 MiB, three times the byte limit.
    let count = 3 * LANE_BYTES / (EVENT_PAYLOAD_MAX / 2);
    let mut slowest = Duration::ZERO;
    for n in 0..count {
        let start = Instant::now();
        events.emit(big_activity(&room, n));
        slowest = slowest.max(start.elapsed());
        for stats in rig.service.lane_stats(&silent.public) {
            assert!(stats.queued <= LANE_BYTES, "{stats:?}");
            assert!(
                stats.in_flight <= CREDIT_BYTES + EVENT_PAYLOAD_MAX,
                "{stats:?}"
            );
        }
    }
    assert!(
        slowest < Duration::from_millis(200),
        "an emit waited {slowest:?}"
    );
    let stats = rig.service.lane_stats(&silent.public);
    assert_eq!(stats.len(), 1);
    assert!(
        stats[0].emptied >= 1,
        "the byte limit emptied the lanes: {stats:?}"
    );
    let window = rig
        .window
        .events()
        .into_iter()
        .filter(|event| matches!(event, UiEvent::Activity(a) if a.room_id == room))
        .count();
    assert_eq!(window, count, "the window got each event");

    // The other phone still gets a state event at once.
    events.emit(UiEvent::DataChanged(DataChanged {
        part: DataPart::Templates,
    }));
    guard("the event of the other phone", async {
        loop {
            match client.events.recv().await {
                Some(LinkEvent::Push(Push::Event { seq, name, .. })) => {
                    client.link.ack(seq).await;
                    if name == ai_chatrooms::events::DATA_CHANGED {
                        return;
                    }
                }
                Some(_) => {}
                None => panic!("the link ended"),
            }
        }
    })
    .await;
    client.stop().await;
    raw.close().await;
    until("the lanes go", || rig.service.open_lanes() == 0).await;
    rig.stop().await;
}

/// A large answer on a slow link does not hold up an event: the event
/// stream goes first (section 7.1).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_large_answer_does_not_hold_up_an_event() {
    let rig = Rig::start(Options::default()).await;
    let (room, members) = rig
        .room("large", &[("a", PermissionPreset::Ask, "p")])
        .await;
    rig.wait_state(&room, &members[0], MemberState::Idle).await;
    set_room_state_with(&rig.core, room.clone(), RoomAction::Pause)
        .await
        .unwrap();
    for n in 0..60 {
        post_message_with(
            &rig.core,
            room.clone(),
            draft("a", format!("{n} {}", "y".repeat(30 * 1024))),
        )
        .await
        .unwrap();
    }
    let phone = rig.add_phone("Pixel").await;
    let raw = rig.raw(&phone).await;
    // The event stream exists after its first frame: one event first.
    rig.core.events().emit(UiEvent::DataChanged(DataChanged {
        part: DataPart::Providers,
    }));
    let mut events = raw.events().await;
    let first: Push = guard(
        "the first event",
        wire::read_frame(&mut events, PUSH_FRAME_MAX),
    )
    .await
    .unwrap();
    let Push::Event { seq, .. } = first else {
        panic!("{first:?}")
    };
    let mut raw = raw;
    raw.control(&FromPhone::Ack { seq }).await;

    let (mut send, mut recv) = raw.connection().open_bi().await.unwrap();
    wire::write_frame(
        &mut send,
        &call_of("read_messages", json!({ "roomId": room.as_str() })),
        CALL_FRAME_MAX,
    )
    .await
    .unwrap();
    send.finish().unwrap();
    // The phone reads the answer at about 400 kB/s: 1.8 MB take 4 s.
    let read = Arc::new(AtomicUsize::new(0));
    let answer = tokio::spawn({
        let read = Arc::clone(&read);
        async move {
            let mut buf = vec![0u8; 8 * 1024];
            loop {
                match recv.read(&mut buf).await.unwrap() {
                    Some(n) => {
                        read.fetch_add(n, Ordering::SeqCst);
                        tokio::time::sleep(Duration::from_millis(20)).await;
                    }
                    None => return Instant::now(),
                }
            }
        }
    });
    until("the answer starts", || {
        read.load(Ordering::SeqCst) > 300_000
    })
    .await;
    rig.core.events().emit(UiEvent::DataChanged(DataChanged {
        part: DataPart::Templates,
    }));
    let _: Push = guard("the event", wire::read_frame(&mut events, PUSH_FRAME_MAX))
        .await
        .unwrap();
    let event_at = Instant::now();
    let answer_at = guard("the answer", answer).await.unwrap();
    assert!(read.load(Ordering::SeqCst) > 1_500_000);
    assert!(
        event_at + Duration::from_millis(500) < answer_at,
        "the event waited for the answer"
    );
    raw.close().await;
    rig.stop().await;
}

/// Round 1 review of PR #600 (mutation R12): an answer over
/// `REPLY_VALUE_MAX` is refused with `ANSWER_TOO_LARGE`, and a smaller page
/// of the same read works.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_answer_over_the_value_limit_is_refused_and_a_smaller_page_works() {
    let rig = Rig::start(Options::default()).await;
    let (room, members) = rig
        .room("too-large", &[("a", PermissionPreset::Ask, "p")])
        .await;
    rig.wait_state(&room, &members[0], MemberState::Idle).await;
    set_room_state_with(&rig.core, room.clone(), RoomAction::Pause)
        .await
        .unwrap();
    // Each body is 32 KiB of `"`: 64 KiB in JSON. 140 of them are over
    // 8 MiB.
    let quotes = "\"".repeat(ai_chatrooms::model::MAX_BODY_BYTES - 4);
    for n in 0..140 {
        let body = format!("{n:04}{quotes}");
        post_message_with(&rig.core, room.clone(), draft("a", body))
            .await
            .unwrap();
    }
    let phone = rig.add_phone("Pixel").await;
    let raw = rig.raw(&phone).await;
    let reply = guard(
        "the large read",
        raw.call(&call_of(
            "read_messages",
            json!({ "roomId": room.as_str(), "limit": 200 }),
        )),
    )
    .await;
    match reply {
        Ok(Reply::Failed { kind, message }) => {
            assert_eq!(kind, "invalid");
            assert_eq!(message, wire::ANSWER_TOO_LARGE);
        }
        other => panic!("{other:?}"),
    }
    let reply = raw
        .call(&call_of(
            "read_messages",
            json!({ "roomId": room.as_str(), "limit": 10 }),
        ))
        .await;
    assert!(matches!(reply, Ok(Reply::Done { .. })), "{reply:?}");
    raw.close().await;
    rig.stop().await;
}

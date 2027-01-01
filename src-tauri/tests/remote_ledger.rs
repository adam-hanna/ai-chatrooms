//! The ledger of the changes of a phone (phone issue 2.1;
//! `docs/design-phone.md`, sections 6.4 and 21.1): a change that loses its
//! connection at each point runs once, and the same call on a new
//! connection gets its answer. The real core with a `FakeProvider`, the
//! real remote service on 127.0.0.1, raw frames of a phone. Each wait has a
//! bound.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "A test fails with a panic."
)]

mod remote_rig;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use ai_chatrooms::model::{PermissionPreset, RoomId};
use ai_chatrooms::remote::bridge::{self, Hook, LEDGER_BYTES, LEDGER_ENTRIES, Step};
use aichatrooms_remote::wire::{self, CALL_FRAME_MAX, Call, REPLY_FRAME_MAX, Reply};
use remote_rig::{Options, Raw, Rig, call_of, done, failed, guard, until};
use serde_json::{Value, json};
use tokio::sync::Semaphore;

/// A hook that holds `post_message` at `at` until the test adds a permit.
fn gate(at: Step) -> (Hook, Arc<Semaphore>, Arc<AtomicUsize>) {
    let permits = Arc::new(Semaphore::new(0));
    let waiting = Arc::new(AtomicUsize::new(0));
    let hook: Hook = {
        let permits = Arc::clone(&permits);
        let waiting = Arc::clone(&waiting);
        Arc::new(move |step, name| {
            let permits = Arc::clone(&permits);
            let waiting = Arc::clone(&waiting);
            let hit = step == at && name == "post_message";
            Box::pin(async move {
                if hit {
                    waiting.fetch_add(1, Ordering::SeqCst);
                    permits.acquire().await.unwrap().forget();
                }
            })
        })
    };
    (hook, permits, waiting)
}

fn post(room: &RoomId, body: &str) -> Call {
    call_of(
        "post_message",
        json!({
            "roomId": room.as_str(),
            "draft": { "to": ["a"], "body": body, "kind": null, "replyTo": null, "urgent": false },
        }),
    )
}

/// The count of messages of the room with `body`.
async fn count(raw: &Raw, room: &RoomId, body: &str) -> usize {
    let value = done(
        raw.call(&call_of(
            "read_messages",
            json!({ "roomId": room.as_str(), "limit": 500 }),
        ))
        .await,
    );
    let list = match &value {
        Value::Array(list) => list.clone(),
        other => other["messages"].as_array().cloned().unwrap_or_default(),
    };
    list.iter()
        .filter(|message| message["body"] == body)
        .count()
}

/// Sends a call and drops the stream with no read: the phone lost it.
async fn send_only(raw: &Raw, call: &Call) {
    let (mut send, _recv) = raw.connection().open_bi().await.unwrap();
    wire::write_frame(&mut send, call, CALL_FRAME_MAX)
        .await
        .unwrap();
    send.finish().unwrap();
}

/// How the first connection of the phone ends while its change runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Break {
    /// The phone closes it: a lost connection.
    Close,
    /// Issue #638: the other slot of the key is in use (a handshake that did
    /// not end), and a new connection of the phone takes over both slots.
    TakeOver,
}

async fn lost_at(step: Step) {
    lost_by(step, Break::Close).await;
}

async fn lost_by(step: Step, how: Break) {
    let (hook, permits, waiting) = gate(step);
    let rig = Rig::start(Options {
        hook: Some(hook),
        ..Options::default()
    })
    .await;
    let (room, _) = rig
        .room("ledger", &[("a", PermissionPreset::Ask, "p")])
        .await;
    let phone = rig.add_phone("Pixel").await;
    let raw = rig.raw(&phone).await;
    let body = format!("lost at {step:?}");
    let call = post(&room, &body);
    let open = tokio::spawn({
        let connection = raw.connection().clone();
        let call = call.clone();
        async move {
            let (mut send, mut recv) = connection.open_bi().await.unwrap();
            wire::write_frame(&mut send, &call, CALL_FRAME_MAX)
                .await
                .unwrap();
            send.finish().unwrap();
            wire::read_frame::<Reply, _>(&mut recv, REPLY_FRAME_MAX).await
        }
    });
    until("the change waits", || waiting.load(Ordering::SeqCst) == 1).await;
    let again = match how {
        Break::Close => {
            // The connection breaks while the change runs.
            raw.close().await;
            assert!(guard("the lost call", open).await.unwrap().is_err());
            // The phone connects again and sends the same call.
            rig.raw(&phone).await
        }
        Break::TakeOver => {
            let key = iroh::PublicKey::from_bytes(&phone.public).unwrap();
            let held = rig.service.hold_key_slots(&key, 2).unwrap();
            assert_eq!(held.len(), 1, "the old session holds the other slot");
            // Without the take-over the new connection gets no Welcome.
            let again = rig.raw(&phone).await;
            assert_eq!(
                raw.link.closed_code(remote_rig::WAIT).await,
                Some(u64::from(wire::CloseCode::Replaced.code())),
                "the old session closes as on a replace; close reason: {:?}",
                raw.link.connection.close_reason()
            );
            assert!(held[0].is_taken_over());
            assert!(guard("the lost call", open).await.unwrap().is_err());
            raw.close().await;
            again
        }
    };
    let answer = tokio::spawn({
        let connection = again.connection().clone();
        let call = call.clone();
        async move {
            let (mut send, mut recv) = connection.open_bi().await.unwrap();
            wire::write_frame(&mut send, &call, CALL_FRAME_MAX)
                .await
                .unwrap();
            send.finish().unwrap();
            wire::read_frame::<Reply, _>(&mut recv, REPLY_FRAME_MAX).await
        }
    });
    permits.add_permits(1);
    let first = done(guard("the answer", answer).await.unwrap());
    // After the answer: the same call gets the same answer and runs no more.
    let second = done(again.call(&call).await);
    assert_eq!(first, second);
    assert_eq!(waiting.load(Ordering::SeqCst), 1, "the body ran once");
    assert_eq!(count(&again, &room, &body).await, 1, "one message");
    if how == Break::TakeOver {
        // One budget of call bytes for the phone, not one for each session:
        // the reserve is whole again when the calls ended.
        until("the reserve is whole", || {
            rig.service.free_reserve_bytes(&phone.public) == Some(bridge::CALL_RESERVE_BYTES)
        })
        .await;
        assert_eq!(rig.service.live_sessions(), 1);
    }
    again.close().await;
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_change_of_a_session_that_a_new_connection_took_over_runs_once() {
    lost_by(Step::BeforeBody, Break::TakeOver).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_change_done_in_a_session_that_a_new_connection_took_over_runs_once() {
    lost_by(Step::AfterBody, Break::TakeOver).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_change_lost_before_its_body_runs_once() {
    lost_at(Step::BeforeBody).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_change_lost_after_its_body_before_its_reply_runs_once() {
    lost_at(Step::AfterBody).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_change_whose_reply_was_lost_gets_the_same_answer_again() {
    let rig = Rig::start(Options::default()).await;
    let (room, _) = rig
        .room("ledger", &[("a", PermissionPreset::Ask, "p")])
        .await;
    let phone = rig.add_phone("Pixel").await;
    let raw = rig.raw(&phone).await;
    let call = post(&room, "after the reply");
    send_only(&raw, &call).await;
    guard("the change ran", async {
        while count(&raw, &room, "after the reply").await == 0 {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await;
    raw.close().await;
    let again = rig.raw(&phone).await;
    let reply = done(again.call(&call).await);
    assert_eq!(done(again.call(&call).await), reply);
    assert_eq!(count(&again, &room, "after the reply").await, 1);
    again.close().await;
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_request_id_of_another_action_is_refused() {
    let rig = Rig::start(Options::default()).await;
    let (room, _) = rig
        .room("ledger", &[("a", PermissionPreset::Ask, "p")])
        .await;
    let phone = rig.add_phone("Pixel").await;
    let raw = rig.raw(&phone).await;
    let call = post(&room, "one");
    done(raw.call(&call).await);
    // Other arguments with the same ID.
    let mut other = post(&room, "two");
    other.request_id.clone_from(&call.request_id);
    let (kind, message) = failed(raw.call(&other).await);
    assert_eq!(
        (kind.as_str(), message.as_str()),
        ("invalid", bridge::OTHER_CONTENT)
    );
    // Another command with the same ID.
    let mut other = call_of(
        "mark_room_read",
        json!({ "roomId": room.as_str(), "seq": 0 }),
    );
    other.request_id.clone_from(&call.request_id);
    assert_eq!(failed(raw.call(&other).await).1, bridge::OTHER_CONTENT);
    // The same ID of another phone is its own entry.
    let second = rig.add_phone("Tablet").await;
    let other_phone = rig.raw(&second).await;
    let mut same = post(&room, "three");
    same.request_id.clone_from(&call.request_id);
    done(other_phone.call(&same).await);
    assert_eq!(count(&raw, &room, "two").await, 0);
    other_phone.close().await;
    raw.close().await;
    rig.stop().await;
}

fn mark(room: &RoomId, seq: usize) -> Call {
    call_of(
        "mark_room_read",
        json!({ "roomId": room.as_str(), "seq": seq }),
    )
}

/// The worst case of section 6.4: a phone sends 64 changes in less than
/// 5 minutes. The 65th change gets a clear refusal, the bytes stay inside
/// the limit, and reads still work (they do not use the ledger).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_65th_change_in_the_resend_window_is_refused_and_reads_still_work() {
    let rig = Rig::start(Options::default()).await;
    let (room, _) = rig
        .room("ledger", &[("a", PermissionPreset::Ask, "p")])
        .await;
    let phone = rig.add_phone("Pixel").await;
    let raw = rig.raw(&phone).await;
    let first = mark(&room, 0);
    done(raw.call(&first).await);
    for n in 1..LEDGER_ENTRIES {
        done(raw.call(&mark(&room, n)).await);
        let bytes = rig.service.ledger_bytes(&phone.public).unwrap();
        assert!(bytes <= LEDGER_BYTES, "{bytes}");
    }
    let bytes = rig.service.ledger_bytes(&phone.public).unwrap();
    assert!(
        bytes <= LEDGER_ENTRIES * (bridge::LEDGER_ENTRY_BYTES + 64),
        "{bytes}"
    );
    // The 65th change: refused, and it did not run.
    let (kind, message) = failed(raw.call(&post(&room, "change 65")).await);
    assert_eq!(kind, "unavailable");
    assert_eq!(message, bridge::TOO_MANY_CHANGES);
    // A read works, and the refused change is not in the room.
    assert_eq!(count(&raw, &room, "change 65").await, 0);
    // A resend of a kept change still gets its answer.
    done(raw.call(&first).await);
    raw.close().await;
    rig.stop().await;
}

/// Round 1 review of PR #600, P2-1 (probe P-L1): change A loses its reply
/// in a break while 63 other changes fill the ledger. After the reconnect a
/// new change comes first, then the resend of A. The new change must not
/// push A out: A runs exactly once, and its resend gets the kept answer.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_full_ledger_never_drops_a_change_that_the_phone_can_send_again() {
    let (hook, permits, waiting) = gate(Step::BeforeBody);
    let rig = Rig::start(Options {
        hook: Some(hook),
        ..Options::default()
    })
    .await;
    let (room, _) = rig
        .room("ledger", &[("a", PermissionPreset::Ask, "p")])
        .await;
    let phone = rig.add_phone("Pixel").await;
    let raw = rig.raw(&phone).await;
    let a = post(&room, "change A");
    let lost = tokio::spawn({
        let connection = raw.connection().clone();
        let a = a.clone();
        async move {
            let (mut send, mut recv) = connection.open_bi().await.unwrap();
            wire::write_frame(&mut send, &a, CALL_FRAME_MAX)
                .await
                .unwrap();
            send.finish().unwrap();
            wire::read_frame::<Reply, _>(&mut recv, REPLY_FRAME_MAX).await
        }
    });
    until("A runs", || waiting.load(Ordering::SeqCst) == 1).await;
    // 63 more changes while A runs: the ledger holds 64 entries.
    for n in 0..(LEDGER_ENTRIES - 1) {
        done(raw.call(&mark(&room, n)).await);
    }
    // A break: the reply of A is lost. A ends during the break: its kept
    // answer adds bytes to the ledger.
    let running = rig.service.ledger_bytes(&phone.public).unwrap();
    raw.close().await;
    assert!(guard("the lost call", lost).await.unwrap().is_err());
    permits.add_permits(1);
    until("A ended", || {
        rig.service
            .ledger_bytes(&phone.public)
            .is_some_and(|bytes| bytes > running)
    })
    .await;
    // The reconnect: a new change comes before the resend of A. It is
    // refused, because each entry can still come back.
    let again = rig.raw(&phone).await;
    let (kind, message) = failed(again.call(&mark(&room, 999)).await);
    assert_eq!(
        (kind.as_str(), message.as_str()),
        ("unavailable", bridge::TOO_MANY_CHANGES)
    );
    // The resend of A with the same request ID: the kept answer, no run.
    done(again.call(&a).await);
    assert_eq!(waiting.load(Ordering::SeqCst), 1, "the body of A ran once");
    assert_eq!(
        count(&again, &room, "change A").await,
        1,
        "A is in the room once"
    );
    again.close().await;
    rig.stop().await;
}

/// The `bootId` of the Welcome (section 6.4): each start of the service
/// gives a new one, and the ledger of the old start is gone. So the phone
/// never sends an open change again after a new `bootId` (the rule of the
/// link, `remote/tests/client_link.rs`).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_new_start_gives_a_new_boot_id_and_an_empty_ledger() {
    let boot = |raw: &Raw| match &raw.link.welcome {
        wire::FromComputer::Welcome { boot_id, .. } => boot_id.clone(),
        other => panic!("{other:?}"),
    };
    let mut rig = Rig::start(Options::default()).await;
    let (room, _) = rig.room("boot", &[("a", PermissionPreset::Ask, "p")]).await;
    let phone = rig.add_phone("Pixel").await;
    let raw = rig.raw(&phone).await;
    let first = boot(&raw);
    let change = post(&room, "before the restart");
    done(raw.call(&change).await);
    assert!(rig.service.ledger_bytes(&phone.public).is_some());
    // The same connection again: the same `bootId`.
    raw.close().await;
    let again = rig.raw(&phone).await;
    assert_eq!(boot(&again), first);
    again.close().await;
    rig.restart_service().await;
    let after = rig.raw(&phone).await;
    assert_ne!(boot(&after), first, "a new start gives a new bootId");
    assert_eq!(rig.service.ledger_bytes(&phone.public), None);
    after.close().await;
    rig.stop().await;
}

//! The removal of a phone against its work in flight (phone issue 5.1;
//! `docs/design-phone.md`, sections 6.1, 6.4, 7.2 and 8.4): the rule "the
//! core removes the entry, writes the file, then closes the connection with
//! `NotPaired`. No call whose list check runs after the change of the list
//! in memory runs. The core changes that list right after it writes the
//! file and the counter. A change whose checks passed before runs to its
//! end, and its answer is not kept".
//!
//! What the code promises, exactly:
//!
//! - A call whose checks did not run when the phone is removed never runs
//!   its body: the close of the connection drops it, and the list check of
//!   the bridge refuses it (`a_call_that_waits_before_its_checks_never_runs_after_a_removal`).
//! - A change whose checks passed before the removal runs to its end, and
//!   its answer goes nowhere: the phone gets `NotPaired` and no `Reply`, and
//!   the ledger of the phone is gone (`a_change_that_runs_at_a_removal_ends_and_its_answer_is_not_kept`).
//!   The list check and the start of the task of a change are not under one
//!   lock, so a change whose check passed just before the list in memory
//!   changed can start its body just after the write.
//! - A session that read its `Hello` before the removal gets no `Welcome`
//!   (`a_removal_during_the_hello_gives_no_welcome`). The test holds the
//!   session before the list check; that the check and the live entry are
//!   under one lock comes from a reading of `phone_session`, not from a
//!   test. The same holds for the list check when a failed removal puts the
//!   live entry back (`restore_live`).
//! - A control frame that the session reads after the removal changes
//!   nothing (`a_control_change_read_after_a_removal_changes_nothing`).
//! - Section 7.2: the computer refuses a confirmed request ID that it saw
//!   before in this boot, also after the ledger of the phone forgot it
//!   (`a_confirmed_request_id_works_once_in_a_boot`).
//! - Sections 9.7 and 19.4: each change of a phone, its first connection
//!   and its removal have one line at the level info, with the short key of
//!   the phone and no other data of it
//!   (`each_change_of_a_phone_has_an_info_line_with_its_short_key`).
//! - Section 7.2: each phone key has its share of the request IDs of the
//!   boot, for the confirmed calls and the control frames. A phone that used
//!   its share does not stop another phone, and an ID never works twice
//!   (`a_phone_that_used_its_request_ids_does_not_stop_another`). A full
//!   share and the full limit of all phones each have one warning in a
//!   boot, with the short key and the cause
//!   (`a_used_up_share_has_one_warning_with_its_cause`).
//! - Section 9.7: a change of the list writes the counter entry of the key
//!   store and never the device key
//!   (`a_change_of_the_list_never_writes_the_device_key`).
//!
//! The real core with a `FakeProvider`, the real remote service on
//! 127.0.0.1 with no relay, the key store in memory, raw frames of a phone.
//! No test touches a key store of the OS. Each wait has a bound.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "A test fails with a panic."
)]

mod remote_rig;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use ai_chatrooms::commands::read_messages_with;
use ai_chatrooms::model::{PermissionPreset, RoomId};
use ai_chatrooms::remote::bridge::{self, Hook, Step};
use ai_chatrooms::remote::endpoint::loopback_builder;
use aichatrooms_remote::identity::Entry;
use aichatrooms_remote::view::RemoteState;
use aichatrooms_remote::wire::{
    self, CALL_FRAME_MAX, CONTROL_FRAME_MAX, Call, CloseCode, Confirmation, FromComputer,
    FromPhone, PROTOCOL, REPLY_FRAME_MAX, Reply,
};
use iroh::endpoint::ConnectionError;
use remote_rig::{APP, Options, Phone, Rig, call_of, done, failed, guard, until};
use serde_json::json;
use tokio::sync::Semaphore;

/// The time in which a change that must not come must not come.
const NOTHING_COMES: Duration = Duration::from_millis(500);

/// The counts of the hook: the calls that wait at the step, and the bodies
/// that began and ended.
#[derive(Default)]
struct Counts {
    waiting: AtomicUsize,
    began: AtomicUsize,
    ended: AtomicUsize,
}

/// A hook that holds each `post_message` at `at` until the test adds a
/// permit, and counts each body of it.
fn gate(at: Step) -> (Hook, Arc<Semaphore>, Arc<Counts>) {
    let permits = Arc::new(Semaphore::new(0));
    let counts = Arc::new(Counts::default());
    let hook: Hook = {
        let permits = Arc::clone(&permits);
        let counts = Arc::clone(&counts);
        Arc::new(move |step, name| {
            let permits = Arc::clone(&permits);
            let counts = Arc::clone(&counts);
            let ours = name == "post_message";
            Box::pin(async move {
                if !ours {
                    return;
                }
                match step {
                    Step::BeforeBody => {
                        let _ = counts.began.fetch_add(1, Ordering::SeqCst);
                    }
                    Step::AfterBody => {
                        let _ = counts.ended.fetch_add(1, Ordering::SeqCst);
                    }
                    Step::Received => {}
                }
                if step == at {
                    let _ = counts.waiting.fetch_add(1, Ordering::SeqCst);
                    permits.acquire().await.unwrap().forget();
                }
            })
        })
    };
    (hook, permits, counts)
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

/// The count of messages of the room with `body`, read in the core.
async fn count(rig: &Rig, room: &RoomId, body: &str) -> usize {
    let messages = read_messages_with(&rig.core, room.clone(), None, Some(500))
        .await
        .unwrap();
    let value = serde_json::to_value(messages).unwrap();
    value
        .as_array()
        .unwrap()
        .iter()
        .filter(|message| message["body"] == body)
        .count()
}

/// The close code of the computer, or what else ended the connection.
async fn close_code(connection: &iroh::endpoint::Connection) -> Result<u64, String> {
    match guard("the close", connection.closed()).await {
        ConnectionError::ApplicationClosed(close) => Ok(close.error_code.into_inner()),
        other => Err(format!("{other:?}")),
    }
}

fn not_paired() -> Result<u64, String> {
    Ok(u64::from(CloseCode::NotPaired.code()))
}

fn short(phone: &Phone) -> String {
    aichatrooms_remote::pairing::short_key(&phone.public)
}

fn hex_of(phone: &Phone) -> String {
    aichatrooms_remote::hex::encode(&phone.public)
}

/// Sends `call` on its own stream in a task: the `Reply`, or the error of
/// the read.
fn send_call(
    connection: &iroh::endpoint::Connection,
    call: &Call,
) -> tokio::task::JoinHandle<Result<Reply, wire::FrameError>> {
    let connection = connection.clone();
    let call = call.clone();
    tokio::spawn(async move {
        let (mut send, mut recv) = connection.open_bi().await.unwrap();
        wire::write_frame(&mut send, &call, CALL_FRAME_MAX)
            .await
            .unwrap();
        send.finish().unwrap();
        wire::read_frame::<Reply, _>(&mut recv, REPLY_FRAME_MAX).await
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_call_that_waits_before_its_checks_never_runs_after_a_removal() {
    let (hook, permits, counts) = gate(Step::Received);
    let rig = Rig::start(Options {
        hook: Some(hook),
        ..Options::default()
    })
    .await;
    let (room, _) = rig
        .room("removal", &[("a", PermissionPreset::Ask, "p")])
        .await;
    let phone = rig.add_phone("Pixel").await;
    let raw = rig.raw(&phone).await;
    let body = "a call before its checks";
    let call = send_call(raw.connection(), &post(&room, body));
    until("the call waits before its checks", || {
        counts.waiting.load(Ordering::SeqCst) == 1
    })
    .await;
    guard("the removal", rig.service.revoke_phone(&hex_of(&phone)))
        .await
        .unwrap();
    assert_eq!(close_code(raw.connection()).await, not_paired());
    permits.add_permits(1);
    let reply = guard("the end of the call", call).await.unwrap();
    assert!(reply.is_err(), "no reply after the removal: {reply:?}");
    tokio::time::sleep(NOTHING_COMES).await;
    assert_eq!(counts.began.load(Ordering::SeqCst), 0, "no body began");
    assert_eq!(count(&rig, &room, body).await, 0, "no message was posted");
    raw.close().await;
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_change_that_runs_at_a_removal_ends_and_its_answer_is_not_kept() {
    let (hook, permits, counts) = gate(Step::BeforeBody);
    let rig = Rig::start(Options {
        hook: Some(hook),
        ..Options::default()
    })
    .await;
    let (room, _) = rig
        .room("removal", &[("a", PermissionPreset::Ask, "p")])
        .await;
    let phone = rig.add_phone("Pixel").await;
    let raw = rig.raw(&phone).await;
    let body = "a change that runs";
    let call = send_call(raw.connection(), &post(&room, body));
    until("the change runs", || {
        counts.waiting.load(Ordering::SeqCst) == 1
    })
    .await;
    guard("the removal", rig.service.revoke_phone(&hex_of(&phone)))
        .await
        .unwrap();
    assert_eq!(close_code(raw.connection()).await, not_paired());
    assert_eq!(rig.service.ledger_bytes(&phone.public), None);
    // Section 6.4: a revoke does not stop a change that runs.
    permits.add_permits(1);
    until("the change ends", || {
        counts.ended.load(Ordering::SeqCst) == 1
    })
    .await;
    guard("the message of the change", async {
        while count(&rig, &room, body).await != 1 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    let reply = guard("the end of the call", call).await.unwrap();
    assert!(reply.is_err(), "no reply after the removal: {reply:?}");
    // The answer is kept for no one.
    assert_eq!(rig.service.ledger_bytes(&phone.public), None);
    raw.close().await;
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_removal_during_the_hello_gives_no_welcome() {
    let rig = Rig::start(Options::default()).await;
    let phone = rig.add_phone("Pixel").await;
    let hold = rig.service.hold_next_hello().unwrap();
    let endpoint = loopback_builder()
        .secret_key(phone.secret.clone())
        .bind()
        .await
        .unwrap();
    let connection = guard(
        "the connect",
        endpoint.connect(rig.service.endpoint_addr().unwrap(), wire::REMOTE_ALPN),
    )
    .await
    .unwrap();
    let (mut send, mut recv) = connection.open_bi().await.unwrap();
    wire::write_frame(
        &mut send,
        &FromPhone::Hello {
            protocol: PROTOCOL,
            app_version: APP.to_owned(),
        },
        CONTROL_FRAME_MAX,
    )
    .await
    .unwrap();
    until("the session waits after its Hello", || {
        rig.service.hellos_waiting() == 1
    })
    .await;
    guard("the removal", rig.service.revoke_phone(&hex_of(&phone)))
        .await
        .unwrap();
    drop(hold);
    let first = guard(
        "the answer to the Hello",
        wire::read_frame::<FromComputer, _>(&mut recv, CONTROL_FRAME_MAX),
    )
    .await;
    assert!(
        !matches!(first, Ok(FromComputer::Welcome { .. })),
        "no Welcome after the removal: {first:?}"
    );
    assert_eq!(close_code(&connection).await, not_paired());
    assert_eq!(rig.service.hellos_passed(), 0, "no live entry");
    assert!(rig.service.view().phones.is_empty());
    endpoint.close().await;
    rig.stop().await;
}

/// Phone A sends `frame`; the session reads it, and phone A is removed
/// before its step. The frame must change nothing.
async fn control_read_after_a_removal(frame: impl FnOnce(&Phone) -> FromPhone) {
    let rig = Rig::start(Options::default()).await;
    let a = rig.add_phone("Pixel").await;
    let b = rig.add_phone("Tablet").await;
    let mut raw = rig.raw(&a).await;
    let hold = rig.service.hold_next_control().unwrap();
    raw.control(&frame(&b)).await;
    until("the control frame waits", || {
        rig.service.controls_waiting() == 1
    })
    .await;
    guard("the removal", rig.service.revoke_phone(&hex_of(&a)))
        .await
        .unwrap();
    assert_eq!(close_code(raw.connection()).await, not_paired());
    drop(hold);
    until("the control frame goes on", || {
        rig.service.controls_waiting() == 0
    })
    .await;
    tokio::time::sleep(NOTHING_COMES).await;
    assert!(rig.service.idle(remote_rig::WAIT).await);
    assert_eq!(
        rig.service.state(),
        RemoteState::On,
        "remote access stays on"
    );
    let phones: Vec<String> = rig
        .service
        .view()
        .phones
        .iter()
        .map(|phone| phone.key.clone())
        .collect();
    assert_eq!(phones, vec![short(&b)], "the other phone stays paired");
    raw.close().await;
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_control_change_read_after_a_removal_changes_nothing() {
    control_read_after_a_removal(|b| {
        let id = wire::new_request_id().unwrap();
        FromPhone::RemovePhone {
            phone: short(b),
            confirmation: Confirmation::for_remove_phone(&id, &short(b)),
        }
    })
    .await;
    control_read_after_a_removal(|_| {
        let id = wire::new_request_id().unwrap();
        FromPhone::TurnOff {
            confirmation: Confirmation::for_turn_off(&id),
        }
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_confirmed_request_id_works_once_in_a_boot() {
    let rig = Rig::start(Options::default()).await;
    let (room, _) = rig.room("once", &[("a", PermissionPreset::Ask, "p")]).await;
    let phone = rig.add_phone("Pixel").await;
    let raw = rig.raw(&phone).await;
    done(
        raw.call(&call_of(
            "set_room_state",
            json!({ "roomId": room.as_str(), "action": "close" }),
        ))
        .await,
    );
    let args = json!({ "roomId": room.as_str() });
    let mut risky = call_of("delete_room", args.clone());
    let id = risky.request_id.clone().unwrap();
    risky.confirmation = Some(Confirmation::for_call(&id, "delete_room", &args));
    done(raw.call(&risky).await);
    // The phone is removed and paired again: its ledger is gone, the list
    // of the request IDs of this boot stays.
    guard("the removal", rig.service.revoke_phone(&hex_of(&phone)))
        .await
        .unwrap();
    assert_eq!(close_code(raw.connection()).await, not_paired());
    raw.close().await;
    assert_eq!(rig.service.ledger_bytes(&phone.public), None);
    rig.service
        .add_phone_for_test(&phone.public, "Pixel")
        .await
        .unwrap();
    let again = rig.raw(&phone).await;
    let (_, message) = failed(again.call(&risky).await);
    assert_eq!(message, bridge::USED_REQUEST_ID);
    again.close().await;
    rig.stop().await;
}

#[tokio::test]
async fn each_change_of_a_phone_has_an_info_line_with_its_short_key() {
    let logs = ai_chatrooms::logging::capture(tracing::Level::INFO);
    let rig = Rig::start(Options::default()).await;
    let (room, _) = rig
        .room("lines", &[("a", PermissionPreset::Ask, "p")])
        .await;
    let phone = rig.add_phone("Pixel").await;
    let raw = rig.raw(&phone).await;
    let body = "a body that no log line holds";
    done(raw.call(&post(&room, body)).await);
    guard("the removal", rig.service.revoke_phone(&hex_of(&phone)))
        .await
        .unwrap();
    assert_eq!(close_code(raw.connection()).await, not_paired());
    raw.close().await;
    rig.stop().await;
    let text = logs.text();
    let short = short(&phone);
    for wanted in [
        "a phone connected for the first time",
        "a phone ran a change",
        "a phone was removed",
    ] {
        let lines: Vec<&str> = text.lines().filter(|line| line.contains(wanted)).collect();
        assert_eq!(lines.len(), 1, "one line {wanted:?}: {lines:?}");
        assert!(lines[0].contains("INFO"), "{}", lines[0]);
        assert!(lines[0].contains(&short), "the short key: {}", lines[0]);
    }
    let change = text
        .lines()
        .find(|line| line.contains("a phone ran a change"))
        .unwrap();
    assert!(change.contains("post_message"), "{change}");
    assert!(!text.contains(&hex_of(&phone)), "no full key in the log");
    assert!(!text.contains(body), "no body in the log");
    assert!(!text.contains("Pixel"), "no name of the phone in the log");
}

#[tokio::test]
async fn a_change_of_the_list_never_writes_the_device_key() {
    let rig = Rig::start(Options::default()).await;
    let device_writes = rig.key_store.writes(Entry::DeviceKey);
    let file_writes = rig.key_store.writes(Entry::FileKey);
    let phone = rig.add_phone("Pixel").await;
    guard("the removal", rig.service.revoke_phone(&hex_of(&phone)))
        .await
        .unwrap();
    assert!(
        rig.key_store.writes(Entry::FileKey) >= file_writes + 2,
        "each change of the list writes the counter"
    );
    assert_eq!(rig.key_store.writes(Entry::DeviceKey), device_writes);
    rig.stop().await;
}

#[tokio::test]
async fn a_phone_that_used_its_request_ids_does_not_stop_another() {
    let rig = Rig::start(Options::default()).await;
    let (room, _) = rig
        .room("share", &[("a", PermissionPreset::Ask, "p")])
        .await;
    let first = rig.add_phone("Pixel").await;
    let second = rig.add_phone("Tablet").await;
    let mut ids = Vec::new();
    for _ in 0..ai_chatrooms::remote::REQUEST_IDS_EACH {
        let id = wire::new_request_id().unwrap();
        assert!(rig.service.claim_request_id(&first.public, &id));
        ids.push(id);
    }
    // The share of the first phone is used: a new ID of it is refused.
    let fresh = wire::new_request_id().unwrap();
    assert!(!rig.service.claim_request_id(&first.public, &fresh));
    // An ID of the first phone never works again, also for another phone.
    assert!(!rig.service.claim_request_id(&first.public, &ids[0]));
    assert!(!rig.service.claim_request_id(&second.public, &ids[0]));
    // A confirmed call of the first phone is refused; the second phone
    // still works.
    let close = json!({ "roomId": room.as_str(), "action": "close" });
    let args = json!({ "roomId": room.as_str() });
    let mut first_raw = rig.raw(&first).await;
    done(first_raw.call(&call_of("set_room_state", close)).await);
    let mut risky = call_of("delete_room", args.clone());
    let id = risky.request_id.clone().unwrap();
    risky.confirmation = Some(Confirmation::for_call(&id, "delete_room", &args));
    let (_, message) = failed(first_raw.call(&risky).await);
    assert_eq!(message, bridge::USED_REQUEST_ID);
    let mut second_raw = rig.raw(&second).await;
    let mut risky = call_of("delete_room", args.clone());
    let id = risky.request_id.clone().unwrap();
    risky.confirmation = Some(Confirmation::for_call(&id, "delete_room", &args));
    done(second_raw.call(&risky).await);
    // The control frames use the same share. The confirmed frames of the
    // first phone change nothing; its `Unpair` after them, on the same
    // stream, shows that the frames before it were read.
    let third = rig.add_phone("Watch").await;
    let remove_third = || {
        let id = wire::new_request_id().unwrap();
        FromPhone::RemovePhone {
            phone: short(&third),
            confirmation: Confirmation::for_remove_phone(&id, &short(&third)),
        }
    };
    first_raw.control(&remove_third()).await;
    let id = wire::new_request_id().unwrap();
    first_raw
        .control(&FromPhone::TurnOff {
            confirmation: Confirmation::for_turn_off(&id),
        })
        .await;
    first_raw.control(&FromPhone::Unpair).await;
    assert_eq!(close_code(first_raw.connection()).await, not_paired());
    first_raw.close().await;
    assert_eq!(rig.service.state(), RemoteState::On);
    let keys = |rig: &Rig| -> Vec<String> {
        rig.service
            .view()
            .phones
            .iter()
            .map(|phone| phone.key.clone())
            .collect()
    };
    assert_eq!(keys(&rig), vec![short(&second), short(&third)]);
    // The same frame of the second phone removes the third phone.
    second_raw.control(&remove_third()).await;
    until("the second phone removes the third", || {
        keys(&rig) == vec![short(&second)]
    })
    .await;
    assert_eq!(rig.service.state(), RemoteState::On);
    second_raw.close().await;
    rig.stop().await;
}

#[tokio::test]
async fn a_used_up_share_has_one_warning_with_its_cause() {
    let logs = ai_chatrooms::logging::capture(tracing::Level::WARN);
    let rig = Rig::start(Options::default()).await;
    let each = ai_chatrooms::remote::REQUEST_IDS_EACH;
    let phones = ai_chatrooms::remote::REQUEST_IDS_MAX / each;
    let key = |n: usize| [u8::try_from(n + 1).unwrap(); 32];
    let mut last = String::new();
    for n in 0..phones {
        for _ in 0..each {
            last = wire::new_request_id().unwrap();
            assert!(rig.service.claim_request_id(&key(n), &last));
        }
    }
    // The first key used its share: each new ID of it is refused, with one
    // warning.
    for _ in 0..5 {
        let id = wire::new_request_id().unwrap();
        assert!(!rig.service.claim_request_id(&key(0), &id));
    }
    // A new key has its share free, but the phones used the limit of all
    // phones together: refused, with one warning of that cause.
    for _ in 0..5 {
        let id = wire::new_request_id().unwrap();
        assert!(!rig.service.claim_request_id(&key(phones), &id));
    }
    rig.stop().await;
    let text = logs.text();
    let lines = |wanted: &str| -> Vec<String> {
        text.lines()
            .filter(|line| line.contains(wanted))
            .map(str::to_owned)
            .collect()
    };
    let share = lines("used its share of the request IDs");
    let all = lines("request IDs of this start of the app are used up");
    assert_eq!(share.len(), 1, "{text}");
    assert_eq!(all.len(), 1, "{text}");
    let short_of = |n: usize| aichatrooms_remote::pairing::short_key(&key(n));
    assert!(share[0].contains(&short_of(0)), "{}", share[0]);
    assert!(all[0].contains(&short_of(phones)), "{}", all[0]);
    for n in [0, phones] {
        let full = aichatrooms_remote::hex::encode(&key(n));
        assert!(!text.contains(&full), "no full key: {text}");
    }
    assert!(!text.contains(&last), "no request ID: {text}");
}

//! The bridge end to end on 127.0.0.1 (phone issue 2.1;
//! `docs/design-phone.md`, sections 6.1, 7.1, 7.4, 8.4, 9.5, 9.7, 16.1 and
//! 21.1): the real core with a `FakeProvider`, the real remote service with
//! its bridge, and a phone that is the real client of the shared crate or
//! raw frames. No relay, no lookup, no key store of the OS. Each wait has a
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
use std::time::Duration;

use ai_chatrooms::drivers::fake::{FakeScript, FakeStep, FakeTurn};
use ai_chatrooms::model::{MemberState, PermissionId, PermissionPreset};
use ai_chatrooms::remote::bridge::{self, Hook, Step};
use ai_chatrooms::remote::phones::NEW_PHONE_NOTICE;
use ai_chatrooms::remote::{RemoteAccess, stop_service};
use aichatrooms_remote::client::{CallError, CallRequest, LinkEvent};
use aichatrooms_remote::surface::{self, COMMANDS, Effect};
use aichatrooms_remote::view::RemoteAccessChange;
use aichatrooms_remote::wire::{
    self, CALL_ARGS_MAX, CALL_FRAME_MAX, Call, CloseCode, Confirmation, FrameError, Push,
    REPLY_FRAME_MAX, Reply,
};
use iroh::endpoint::ConnectionError;
use remote_rig::{Options, Rig, call_of, done, failed, guard, next_push, until};
use serde_json::{Value, json};
use tokio::sync::Semaphore;

/// A hook that holds each body of `command` until the test adds a permit.
fn gate(command: &'static str) -> (Hook, Arc<Semaphore>, Arc<AtomicUsize>) {
    let permits = Arc::new(Semaphore::new(0));
    let waiting = Arc::new(AtomicUsize::new(0));
    let hook: Hook = {
        let permits = Arc::clone(&permits);
        let waiting = Arc::clone(&waiting);
        Arc::new(move |step, name| {
            let permits = Arc::clone(&permits);
            let waiting = Arc::clone(&waiting);
            let hit = step == Step::BeforeBody && name == command;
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

/// The close code and the reason bytes of a closed connection.
async fn close_of(connection: &iroh::endpoint::Connection) -> (u64, Vec<u8>) {
    match guard("the close", connection.closed()).await {
        ConnectionError::ApplicationClosed(close) => {
            (close.error_code.into_inner(), close.reason.to_vec())
        }
        other => panic!("not closed by the computer: {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_paired_phone_reads_posts_answers_an_approval_and_gets_the_events() {
    let rig = Rig::start(Options::default()).await;
    let prompt = "agent-prompt-of-a.";
    rig.fake.script_for_text(
        prompt,
        FakeScript {
            turns: vec![FakeTurn::new(vec![
                FakeStep::PermissionRequest {
                    id: PermissionId::from("p1"),
                    tool: "Bash".to_owned(),
                    input: json!({ "command": "ls" }),
                    key: "k".to_owned(),
                    note: None,
                    shell: None,
                },
                FakeStep::Text("done".into()),
            ])],
            ..FakeScript::default()
        },
    );
    let (room, members) = rig
        .room("billing", &[("a", PermissionPreset::Ask, prompt)])
        .await;
    rig.wait_state(&room, &members[0], MemberState::Idle).await;

    let phone = rig.add_phone("Pixel").await;
    let mut client = rig.link(&phone).await;
    client.welcome().await;
    client
        .link
        .interest(Some(room.as_str().to_owned()), true)
        .await;

    // A read.
    let rooms = guard(
        "list_rooms",
        client
            .link
            .call(CallRequest::new("list_rooms", json!({})).unwrap()),
    )
    .await
    .unwrap();
    assert!(rooms.to_string().contains("billing"), "{rooms}");

    // A change: the same body as the window, with its events.
    let draft =
        json!({ "to": ["a"], "body": "Run ls.", "kind": null, "replyTo": null, "urgent": false });
    let request = CallRequest::new(
        "post_message",
        json!({ "roomId": room.as_str(), "draft": draft }),
    )
    .unwrap();
    assert!(request.is_change());
    guard("post_message", client.link.call(request))
        .await
        .unwrap();
    // The event of the new message reaches the phone.
    guard("the event of the message", async {
        loop {
            if let Push::Event { name, .. } = client.push().await
                && name == ai_chatrooms::events::MESSAGE_APPENDED
            {
                return;
            }
        }
    })
    .await;

    rig.wait_state(&room, &members[0], MemberState::NeedsApproval)
        .await;
    let approvals = guard(
        "list_approvals",
        client
            .link
            .call(CallRequest::new("list_approvals", json!({})).unwrap()),
    )
    .await
    .unwrap();
    let id = approvals[0]["id"].as_str().unwrap().to_owned();
    let request = CallRequest::new(
        "answer_approval",
        json!({ "approvalId": id, "answer": { "kind": "allow_once" } }),
    )
    .unwrap();
    assert!(!request.needs_proof(), "allow once needs no proof");
    guard("answer_approval", client.link.call(request))
        .await
        .unwrap();
    rig.wait_state(&room, &members[0], MemberState::Idle).await;

    client.stop().await;
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn each_refusal_of_a_call_is_one_reply_and_the_stream_then_ends() {
    let rig = Rig::start(Options::default()).await;
    let (room, _) = rig
        .room("refusals", &[("a", PermissionPreset::Ask, "p")])
        .await;
    let phone = rig.add_phone("Pixel").await;
    let raw = rig.raw(&phone).await;

    // Each case: the call and the expected kind and message.
    let missing = call_of("get_room", json!({}));
    let (kind, message) = failed(raw.call(&missing).await);
    assert_eq!(kind, "invalid");
    assert!(message.contains("missing field `roomId`"), "{message}");

    // A call with no optional key runs.
    let value = done(
        raw.call(&call_of(
            "read_messages",
            json!({ "roomId": room.as_str() }),
        ))
        .await,
    );
    assert!(value.is_array() || value.is_object(), "{value}");

    // An unknown key is refused, not ignored.
    let (kind, _) = failed(
        raw.call(&call_of(
            "get_room",
            json!({ "roomId": room.as_str(), "extra": 1 }),
        ))
        .await,
    );
    assert_eq!(kind, "invalid");

    // A desktop-only command and an unknown command.
    let desktop = COMMANDS.iter().find(|rule| !rule.phone()).unwrap();
    let (kind, message) = failed(raw.call(&call_of(desktop.name, json!({}))).await);
    assert_eq!(
        (kind.as_str(), message.as_str()),
        ("invalid", wire::DESKTOP_ONLY)
    );
    let (_, message) = failed(raw.call(&call_of("no_such_command", json!({}))).await);
    assert_eq!(message, wire::NEEDS_NEWER_COMPUTER);

    // A change with no request ID, and with a bad one.
    let mut change = call_of(
        "mark_room_read",
        json!({ "roomId": room.as_str(), "seq": 1 }),
    );
    change.request_id = None;
    let (_, message) = failed(raw.call(&change).await);
    assert_eq!(message, bridge::NEEDS_REQUEST_ID);
    change.request_id = Some("not a request id".to_owned());
    let (_, message) = failed(raw.call(&change).await);
    assert_eq!(message, bridge::BAD_REQUEST_ID);

    // A risky call: no confirmation, a confirmation of other arguments, of
    // another command and of another ID, then the right one.
    let args = json!({ "roomId": room.as_str() });
    assert!(surface::needs_proof("delete_room", &args));
    let mut risky = call_of("delete_room", args.clone());
    let id = risky.request_id.clone().unwrap();
    let (_, message) = failed(raw.call(&risky).await);
    assert_eq!(message, bridge::NEEDS_PROOF);
    risky.confirmation = Some(Confirmation::for_call(
        &id,
        "delete_room",
        &json!({ "roomId": "other" }),
    ));
    let (_, message) = failed(raw.call(&risky).await);
    assert_eq!(
        message,
        bridge::NEEDS_PROOF,
        "a wrong hash of the arguments"
    );
    risky.confirmation = Some(Confirmation::for_call(&id, "delete_worktree", &args));
    let (_, message) = failed(raw.call(&risky).await);
    assert_eq!(message, bridge::NEEDS_PROOF);
    risky.confirmation = Some(Confirmation::for_call(
        &wire::new_request_id().unwrap(),
        "delete_room",
        &args,
    ));
    let (_, message) = failed(raw.call(&risky).await);
    assert_eq!(message, bridge::NEEDS_PROOF);
    // A room is closed before its delete.
    done(
        raw.call(&call_of(
            "set_room_state",
            json!({ "roomId": room.as_str(), "action": "close" }),
        ))
        .await,
    );
    risky.confirmation = Some(Confirmation::for_call(&id, "delete_room", &args));
    done(raw.call(&risky).await);
    // The same confirmed call again: the ledger answers, the room is gone.
    done(raw.call(&risky).await);

    // Exactly one Reply: after it the stream ends.
    let (mut send, mut recv) = raw.connection().open_bi().await.unwrap();
    wire::write_frame(&mut send, &call_of("list_rooms", json!({})), CALL_FRAME_MAX)
        .await
        .unwrap();
    send.finish().unwrap();
    let _: Reply = wire::read_frame(&mut recv, REPLY_FRAME_MAX).await.unwrap();
    let after = wire::read_frame::<Reply, _>(&mut recv, REPLY_FRAME_MAX).await;
    assert!(matches!(after, Err(FrameError::Ended)), "{after:?}");

    // A stream with no call gets a Reply too.
    let (mut send, mut recv) = raw.connection().open_bi().await.unwrap();
    send.finish().unwrap();
    let reply = wire::read_frame::<Reply, _>(&mut recv, REPLY_FRAME_MAX).await;
    assert_eq!(failed(reply).1, bridge::NO_CALL);

    raw.close().await;
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn arguments_at_their_limit_get_a_reply_and_one_byte_over_closes_with_bad_frame() {
    let rig = Rig::start(Options::default()).await;
    let phone = rig.add_phone("Pixel").await;
    let raw = rig.raw(&phone).await;
    // `{"x":"..."}` with exactly CALL_ARGS_MAX bytes.
    let at = json!({ "x": "a".repeat(CALL_ARGS_MAX - 8) });
    assert_eq!(serde_json::to_vec(&at).unwrap().len(), CALL_ARGS_MAX);
    let (kind, _) = failed(raw.call(&call_of("list_rooms", at)).await);
    assert_eq!(kind, "invalid", "an unknown key, but a Reply");
    let over = json!({ "x": "a".repeat(CALL_ARGS_MAX - 7) });
    let (mut send, mut recv) = raw.connection().open_bi().await.unwrap();
    let _ = wire::write_frame(&mut send, &call_of("list_rooms", over), CALL_FRAME_MAX).await;
    let _ = send.finish();
    let reply = wire::read_frame::<Reply, _>(&mut recv, REPLY_FRAME_MAX).await;
    assert!(reply.is_err(), "no Reply: {reply:?}");
    assert_eq!(
        raw.link.closed_code(remote_rig::WAIT).await,
        Some(u64::from(CloseCode::BadFrame.code()))
    );
    raw.close().await;

    // A frame over the frame limit, and a frame that is not JSON.
    for bytes in [
        {
            let mut frame = u32::try_from(CALL_FRAME_MAX + 1)
                .unwrap()
                .to_be_bytes()
                .to_vec();
            frame.extend(std::iter::repeat_n(b' ', 16));
            frame
        },
        {
            let mut frame = 5u32.to_be_bytes().to_vec();
            frame.extend(b"{{{{{");
            frame
        },
    ] {
        let raw = rig.raw(&phone).await;
        let (mut send, _recv) = raw.connection().open_bi().await.unwrap();
        send.write_all(&bytes).await.unwrap();
        let _ = send.finish();
        assert_eq!(
            raw.link.closed_code(remote_rig::WAIT).await,
            Some(u64::from(CloseCode::BadFrame.code()))
        );
        raw.close().await;
    }
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_computer_permits_33_bidirectional_streams_and_no_more() {
    let (hook, permits, waiting) = gate("list_rooms");
    let rig = Rig::start(Options {
        hook: Some(hook),
        ..Options::default()
    })
    .await;
    let phone = rig.add_phone("Pixel").await;
    let raw = rig.raw(&phone).await;
    // The control stream is one; 32 calls make 33.
    let open = wire::MAX_BIDI_STREAMS - 1;
    let mut streams = Vec::new();
    for _ in 0..open {
        let (mut send, recv) = guard("an open", raw.connection().open_bi()).await.unwrap();
        wire::write_frame(&mut send, &call_of("list_rooms", json!({})), CALL_FRAME_MAX)
            .await
            .unwrap();
        send.finish().unwrap();
        streams.push(recv);
    }
    until("each call waits in its body", || {
        waiting.load(Ordering::SeqCst) == usize::try_from(open).unwrap()
    })
    .await;
    // The 34th stream gets no credit while 33 are open. A stream that the
    // limit permits opens with no network step at all.
    let mut extra = Box::pin(async {
        let (mut send, recv) = raw.connection().open_bi().await.unwrap();
        // A stream opens only when the phone writes to it.
        wire::write_frame(&mut send, &call_of("list_rooms", json!({})), CALL_FRAME_MAX)
            .await
            .unwrap();
        send.finish().unwrap();
        recv
    });
    assert!(
        tokio::time::timeout(Duration::from_millis(300), &mut extra)
            .await
            .is_err(),
        "a 34th stream opened"
    );
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(
        waiting.load(Ordering::SeqCst),
        usize::try_from(open).unwrap(),
        "no body of a 34th stream ran"
    );
    permits.add_permits(usize::try_from(open).unwrap() + 1);
    for mut recv in streams {
        done(wire::read_frame::<Reply, _>(&mut recv, REPLY_FRAME_MAX).await);
    }
    let mut recv = guard("the 34th stream", extra).await;
    done(wire::read_frame::<Reply, _>(&mut recv, REPLY_FRAME_MAX).await);
    raw.close().await;
    rig.stop().await;
}

/// The quit (design 7.4): the connection closes with `Stopping` while a body
/// runs, and the call stream never ends with a finish or a reset first.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_quit_closes_the_connection_before_the_call_tasks_end() {
    let (hook, _permits, waiting) = gate("list_rooms");
    let rig = Rig::start(Options {
        hook: Some(hook),
        ..Options::default()
    })
    .await;
    let phone = rig.add_phone("Pixel").await;
    let raw = rig.raw(&phone).await;
    let (mut send, mut recv) = raw.connection().open_bi().await.unwrap();
    wire::write_frame(&mut send, &call_of("list_rooms", json!({})), CALL_FRAME_MAX)
        .await
        .unwrap();
    send.finish().unwrap();
    until("the body waits", || waiting.load(Ordering::SeqCst) == 1).await;
    assert!(rig.service.bridge_tasks() > 0);
    assert!(guard("the stop", stop_service(&rig.service)).await);
    assert_eq!(
        rig.service.bridge_tasks(),
        0,
        "a task is left after the stop"
    );
    let read = wire::read_frame::<Reply, _>(&mut recv, REPLY_FRAME_MAX).await;
    // The connection closed first: the read fails with the close of the
    // connection, not with the end or the reset of the stream.
    match &read {
        Err(FrameError::Io(error)) => assert!(
            !error.to_string().contains("reset"),
            "a reset of the call stream: {error}"
        ),
        other => panic!("not a close of the connection: {other:?}"),
    }
    let (code, reason) = close_of(raw.connection()).await;
    assert_eq!(code, u64::from(CloseCode::Stopping.code()));
    assert!(reason.is_empty());
    // A second stop is safe.
    assert!(guard("the second stop", stop_service(&rig.service)).await);
    raw.close().await;
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn turn_off_closes_the_connection_with_remote_off_before_the_call_ends() {
    let (hook, permits, waiting) = gate("list_rooms");
    let rig = Rig::start(Options {
        hook: Some(hook),
        ..Options::default()
    })
    .await;
    let phone = rig.add_phone("Pixel").await;
    let raw = rig.raw(&phone).await;
    let (mut send, mut recv) = raw.connection().open_bi().await.unwrap();
    wire::write_frame(&mut send, &call_of("list_rooms", json!({})), CALL_FRAME_MAX)
        .await
        .unwrap();
    send.finish().unwrap();
    until("the body waits", || waiting.load(Ordering::SeqCst) == 1).await;
    guard("turn off", rig.service.change(RemoteAccessChange::TurnOff))
        .await
        .unwrap();
    let (code, _) = close_of(raw.connection()).await;
    assert_eq!(code, u64::from(CloseCode::RemoteOff.code()));
    permits.add_permits(1);
    let read = wire::read_frame::<Reply, _>(&mut recv, REPLY_FRAME_MAX).await;
    assert!(matches!(read, Err(FrameError::Io(_))), "{read:?}");
    until("each task of the call ends", || {
        rig.service.bridge_tasks() == 0
    })
    .await;
    raw.close().await;
    rig.stop().await;
}

/// The stop before a restart for an update (design 9.5): `Stopping` with the
/// reason "update", safe to call twice, and in the limit of the updater.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_stop_for_an_update_closes_each_phone_with_the_reason_update() {
    use ai_chatrooms::update::RemoteAccess as UpdateRemote;
    let rig = Rig::start(Options::default()).await;
    let access = RemoteAccess::default();
    assert!(!UpdateRemote::is_on(&access));
    access.attach(Arc::clone(&rig.service)).ok().unwrap();
    assert!(UpdateRemote::is_on(&access));
    let phone = rig.add_phone("Pixel").await;
    let raw = rig.raw(&phone).await;
    let start = tokio::time::Instant::now();
    UpdateRemote::stop_for_update(&access).await;
    assert!(start.elapsed() < ai_chatrooms::update::REMOTE_STOP_LIMIT);
    let (code, reason) = close_of(raw.connection()).await;
    assert_eq!(code, u64::from(CloseCode::Stopping.code()));
    assert_eq!(reason, wire::STOPPING_FOR_UPDATE);
    assert_eq!(rig.service.bridge_tasks(), 0);
    assert!(!UpdateRemote::is_on(&access));
    // Twice, then the stop of the core: each one finds nothing to do.
    UpdateRemote::stop_for_update(&access).await;
    let _ = access.stop().await;
    // No mark "off": the settings still say on.
    let settings = ai_chatrooms::remote::settings_with(&rig.data, rig.key_store.clone()).await;
    assert!(settings.on, "the stop for an update wrote no mark off");
    assert!(!format!("{settings:?}").contains("off_marked: true"));
    raw.close().await;
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_revoke_closes_the_phone_at_once_and_its_lanes_and_ledger_go() {
    let rig = Rig::start(Options::default()).await;
    let (room, _) = rig
        .room("revoke", &[("a", PermissionPreset::Ask, "p")])
        .await;
    let phone = rig.add_phone("Pixel").await;
    let raw = rig.raw(&phone).await;
    done(
        raw.call(&call_of(
            "mark_room_read",
            json!({ "roomId": room.as_str(), "seq": 0 }),
        ))
        .await,
    );
    assert!(rig.service.ledger_bytes(&phone.public).is_some());
    assert_eq!(rig.service.open_lanes(), 1);
    let hex = aichatrooms_remote::hex::encode(&phone.public);
    guard("the revoke", rig.service.revoke_phone(&hex))
        .await
        .unwrap();
    assert_eq!(
        raw.link.closed_code(remote_rig::WAIT).await,
        Some(u64::from(CloseCode::NotPaired.code()))
    );
    assert_eq!(rig.service.ledger_bytes(&phone.public), None);
    until("the lanes go", || rig.service.open_lanes() == 0).await;
    raw.close().await;
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_second_connection_replaces_the_first_and_a_new_phone_is_told_to_the_others() {
    let rig = Rig::start(Options::default()).await;
    let first = rig.add_phone("Pixel").await;
    let raw = rig.raw(&first).await;
    // A new phone connects for the first time: the first phone hears of it.
    // The event stream shows only with its first frame.
    let second = rig.add_phone("Tablet").await;
    let other = rig.raw(&second).await;
    let mut events = raw.events().await;
    let notice = guard("the notice of a new phone", async {
        loop {
            if let Push::Notice {
                kind, member_name, ..
            } = next_push(&mut events).await
            {
                return (kind, member_name);
            }
        }
    })
    .await;
    assert_eq!(
        notice,
        (NEW_PHONE_NOTICE.to_owned(), Some("Tablet".to_owned()))
    );
    // The same phone again: the older connection closes with `Replaced`.
    let again = rig.raw(&first).await;
    assert_eq!(
        raw.link.closed_code(remote_rig::WAIT).await,
        Some(u64::from(CloseCode::Replaced.code()))
    );
    until("one lane for each phone", || rig.service.open_lanes() == 2).await;
    done(again.call(&call_of("list_rooms", json!({}))).await);
    again.close().await;
    other.close().await;
    raw.close().await;
    rig.stop().await;
}

/// The real client sees a refusal of the bridge as the error of the call.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_client_gets_each_refusal_unchanged() {
    let rig = Rig::start(Options::default()).await;
    let phone = rig.add_phone("Pixel").await;
    let mut client = rig.link(&phone).await;
    client.welcome().await;
    let result = guard(
        "get_room",
        client
            .link
            .call(CallRequest::new("get_room", json!({})).unwrap()),
    )
    .await;
    match result {
        Err(CallError::Failed { kind, message }) => {
            assert_eq!(kind, "invalid");
            assert!(message.contains("roomId"), "{message}");
        }
        other => panic!("{other:?}"),
    }
    // Each read of the surface with `{}` gets one answer: a value or an
    // error, never a lost call.
    for rule in COMMANDS
        .iter()
        .filter(|rule| rule.phone() && rule.effect == Effect::Read)
        .filter(|rule| !aichatrooms_remote::client::OWN_LIMIT_READS.contains(&rule.name))
    {
        let request = CallRequest::new(rule.name, Value::Object(serde_json::Map::new())).unwrap();
        let result = guard(rule.name, client.link.call(request)).await;
        assert!(
            matches!(result, Ok(_) | Err(CallError::Failed { .. })),
            "{}: {result:?}",
            rule.name
        );
    }
    let _ = LinkEvent::Unpaired;
    client.stop().await;
    rig.stop().await;
}

/// The call frame of a test fits the frame limit.
#[test]
fn a_call_frame_of_the_tests_fits_its_limit() {
    let call = Call {
        command: "list_rooms".into(),
        args: json!({ "x": "a".repeat(CALL_ARGS_MAX - 8) }),
        request_id: None,
        confirmation: None,
    };
    assert!(serde_json::to_vec(&call).unwrap().len() <= CALL_FRAME_MAX);
}

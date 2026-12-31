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
use ai_chatrooms::remote::phones::{NEW_PHONE_NOTICE, NOT_SAVED_NOTICE};
use ai_chatrooms::remote::{RemoteAccess, stop_service};
use aichatrooms_remote::client::{CallError, CallRequest, LinkEvent};
use aichatrooms_remote::surface::{self, COMMANDS, Effect};
use aichatrooms_remote::view::RemoteAccessChange;
use aichatrooms_remote::wire::{
    self, CALL_ARGS_MAX, CALL_FRAME_MAX, Call, CloseCode, Confirmation, FrameError, FromPhone,
    Push, REPLY_FRAME_MAX, Reply,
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
        Some(u64::from(CloseCode::BadFrame.code())),
        "close reason: {:?}",
        raw.link.connection.close_reason()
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
            Some(u64::from(CloseCode::BadFrame.code())),
            "close reason: {:?}",
            raw.link.connection.close_reason()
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
    // The call ends with its connection, while its body still waits
    // (round 1 review of PR #600, mutation R22).
    until("each task of the call ends", || {
        rig.service.bridge_tasks() == 0
    })
    .await;
    assert_eq!(waiting.load(Ordering::SeqCst), 1);
    permits.add_permits(1);
    let read = wire::read_frame::<Reply, _>(&mut recv, REPLY_FRAME_MAX).await;
    assert!(matches!(read, Err(FrameError::Io(_))), "{read:?}");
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
        Some(u64::from(CloseCode::NotPaired.code())),
        "close reason: {:?}",
        raw.link.connection.close_reason()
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
                kind,
                room_id,
                member_name,
                ..
            } = next_push(&mut events).await
            {
                return (kind, room_id, member_name);
            }
        }
    })
    .await;
    // A notice of the computer has no room ID (issue #599).
    assert_eq!(
        notice,
        (NEW_PHONE_NOTICE.to_owned(), None, Some("Tablet".to_owned()))
    );
    // A notice of a room has the ID of the room, so that the phone decides
    // "this room is in front" by the ID, not by the name.
    rig.service
        .phone_notice("approval", "room-7", "Billing", Some("impl"), 1);
    let notice = guard("the notice of a room", async {
        loop {
            if let Push::Notice {
                kind,
                room_id,
                room_name,
                ..
            } = next_push(&mut events).await
            {
                return (kind, room_id, room_name);
            }
        }
    })
    .await;
    assert_eq!(
        notice,
        (
            "approval".to_owned(),
            Some("room-7".to_owned()),
            "Billing".to_owned()
        )
    );
    // The same phone again: the older connection closes with `Replaced`.
    let again = rig.raw(&first).await;
    assert_eq!(
        raw.link.closed_code(remote_rig::WAIT).await,
        Some(u64::from(CloseCode::Replaced.code())),
        "close reason: {:?}",
        raw.link.connection.close_reason()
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

/// The quit (design 7.4) while a change of a phone runs: the change runs in
/// a task of its own that no connection stops, and the stop ends it
/// (round 1 review of PR #600, mutation R18).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_quit_ends_a_change_that_runs() {
    let (hook, _permits, waiting) = gate("mark_room_read");
    let rig = Rig::start(Options {
        hook: Some(hook),
        ..Options::default()
    })
    .await;
    let (room, _) = rig.room("quit", &[("a", PermissionPreset::Ask, "p")]).await;
    let phone = rig.add_phone("Pixel").await;
    let raw = rig.raw(&phone).await;
    let (mut send, _recv) = raw.connection().open_bi().await.unwrap();
    let change = call_of(
        "mark_room_read",
        json!({ "roomId": room.as_str(), "seq": 0 }),
    );
    wire::write_frame(&mut send, &change, CALL_FRAME_MAX)
        .await
        .unwrap();
    send.finish().unwrap();
    until("the body waits", || waiting.load(Ordering::SeqCst) == 1).await;
    // The phone goes away: the change still runs.
    raw.close().await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(rig.service.bridge_tasks() > 0, "the change runs on");
    assert!(guard("the stop", stop_service(&rig.service)).await);
    assert_eq!(
        rig.service.bridge_tasks(),
        0,
        "the change is left after the stop"
    );
    rig.stop().await;
}

/// Round 1 review of PR #600, P2-3 (mutation R8): with the update hold on,
/// each command of the updater list gets the hold error of the window, also
/// from a phone, before its arguments are read. The list of the bridge is
/// the list of `src/commands/`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_update_hold_refuses_each_held_command_of_a_phone() {
    use ai_chatrooms::commands::refuse_during_update;
    let held: Vec<&'static str> = bridge::arms()
        .into_iter()
        .filter_map(|(name, _, held)| held.then_some(name))
        .collect();
    // Each `refuse_during_update(&hold, "<name>")` of `src/commands/`.
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/commands");
    let mut in_commands = Vec::new();
    for entry in std::fs::read_dir(&dir).unwrap() {
        let text = std::fs::read_to_string(entry.unwrap().path()).unwrap();
        for part in text.split("refuse_during_update(&hold, \"").skip(1) {
            in_commands.push(part.split('"').next().unwrap().to_owned());
        }
    }
    in_commands.sort();
    let mut sorted: Vec<String> = held.iter().map(|name| (*name).to_owned()).collect();
    sorted.sort();
    let phone_held: Vec<String> = in_commands
        .iter()
        .filter(|name| surface::phone_may_call(name))
        .cloned()
        .collect();
    assert_eq!(sorted, phone_held, "the [held] marks of the bridge");
    assert_eq!(held.len(), 6);

    let rig = Rig::start(Options::default()).await;
    let phone = rig.add_phone("Pixel").await;
    let raw = rig.raw(&phone).await;
    let call = |name: &str| {
        let args = json!({});
        let mut call = call_of(name, args.clone());
        if surface::needs_proof(name, &args) {
            let id = call.request_id.clone().unwrap();
            call.confirmation = Some(Confirmation::for_call(&id, name, &args));
        }
        call
    };
    rig.hold.set(true);
    for name in &held {
        let want = refuse_during_update(&rig.hold, name).unwrap_err();
        let (_, message) = failed(raw.call(&call(name)).await);
        assert_eq!(message, want.message, "{name}");
    }
    // With no hold the same call gets another answer.
    rig.hold.set(false);
    for name in &held {
        let want = refuse_during_update(&rig.hold, name);
        assert!(want.is_ok());
        let reply = raw.call(&call(name)).await;
        let message = match &reply {
            Ok(Reply::Failed { message, .. }) => message.clone(),
            other => format!("{other:?}"),
        };
        rig.hold.set(true);
        let held_text = refuse_during_update(&rig.hold, name).unwrap_err().message;
        rig.hold.set(false);
        assert_ne!(message, held_text, "{name}");
    }
    raw.close().await;
    rig.stop().await;
}

/// Round 1 review of PR #600 (mutation R11): a confirmed request ID of a
/// call goes into the list of the boot, so a control frame cannot use it
/// again.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_confirmed_request_id_of_a_call_cannot_confirm_a_control_frame() {
    let rig = Rig::start(Options::default()).await;
    let (room, _) = rig
        .room("risky", &[("a", PermissionPreset::Ask, "p")])
        .await;
    let a = rig.add_phone("Alpha").await;
    let b = rig.add_phone("Beta").await;
    let c = rig.add_phone("Gamma").await;
    let mut raw = rig.raw(&a).await;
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
    // The same ID for a removal of B: refused, B stays.
    let short_b = aichatrooms_remote::hex::encode(&b.public)[..8].to_owned();
    raw.control(&FromPhone::RemovePhone {
        phone: short_b.clone(),
        confirmation: Confirmation::for_remove_phone(&id, &short_b),
    })
    .await;
    // A new ID for a removal of C: control frames run in order, so when C
    // is gone the frame for B was read.
    let short_c = aichatrooms_remote::hex::encode(&c.public)[..8].to_owned();
    let fresh = wire::new_request_id().unwrap();
    raw.control(&FromPhone::RemovePhone {
        phone: short_c.clone(),
        confirmation: Confirmation::for_remove_phone(&fresh, &short_c),
    })
    .await;
    until("C is removed", || {
        !rig.service.view().phones.iter().any(|p| p.name == "Gamma")
    })
    .await;
    assert!(
        rig.service.view().phones.iter().any(|p| p.name == "Beta"),
        "the used ID removed B"
    );
    raw.close().await;
    rig.stop().await;
}

/// The kinds of the notices of `events` in the next `wait`.
async fn notices_in(events: &mut iroh::endpoint::RecvStream, wait: Duration) -> Vec<String> {
    let mut kinds = Vec::new();
    let end = tokio::time::Instant::now() + wait;
    while let Ok(Ok(push)) = tokio::time::timeout_at(
        end,
        wire::read_frame::<Push, _>(events, wire::PUSH_FRAME_MAX),
    )
    .await
    {
        if let Push::Notice { kind, .. } = push {
            kinds.push(kind);
        }
    }
    kinds
}

/// A phone with its event stream open (the stream shows with its first
/// frame).
async fn with_events(rig: &Rig, raw: &remote_rig::Raw) -> iroh::endpoint::RecvStream {
    use ai_chatrooms::events::{DataChanged, DataPart, UiEvent};
    rig.core.events().emit(UiEvent::DataChanged(DataChanged {
        part: DataPart::Templates,
    }));
    let mut events = raw.events().await;
    let _ = next_push(&mut events).await;
    events
}

/// Round 1 review of PR #600, P2-2 (probe P-N1): phone A removes phone B and
/// unpairs itself while `remote.json` cannot be written. Nothing changed:
/// A gets `not_removed` and never `not_saved` or `Unpaired`, and both phones
/// stay paired and connected.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_removal_that_writes_nothing_says_so_and_each_phone_stays_paired() {
    use ai_chatrooms::remote::phones::NOT_REMOVED_NOTICE;
    use aichatrooms_remote::wire::FromComputer;
    use std::os::unix::fs::PermissionsExt;
    let rig = Rig::start(Options::default()).await;
    let a = rig.add_phone("Alpha").await;
    let b = rig.add_phone("Beta").await;
    let mut raw_a = rig.raw(&a).await;
    let raw_b = rig.raw(&b).await;
    let mut events = with_events(&rig, &raw_a).await;
    std::fs::set_permissions(&rig.data, std::fs::Permissions::from_mode(0o500)).unwrap();
    let short = aichatrooms_remote::hex::encode(&b.public)[..8].to_owned();
    let id = wire::new_request_id().unwrap();
    raw_a
        .control(&FromPhone::RemovePhone {
            phone: short.clone(),
            confirmation: Confirmation::for_remove_phone(&id, &short),
        })
        .await;
    let first = notices_in(&mut events, Duration::from_secs(2)).await;
    // An unpair of A itself: no `Unpaired`, and the connection stays.
    raw_a.control(&FromPhone::Unpair).await;
    let second = notices_in(&mut events, Duration::from_secs(2)).await;
    let unpaired = tokio::time::timeout(
        Duration::from_millis(300),
        wire::read_frame::<FromComputer, _>(&mut raw_a.link.recv, wire::CONTROL_FRAME_MAX),
    )
    .await;
    std::fs::set_permissions(&rig.data, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(first, [NOT_REMOVED_NOTICE]);
    assert_eq!(second, [NOT_REMOVED_NOTICE]);
    assert!(
        !first
            .iter()
            .chain(&second)
            .any(|kind| kind == NOT_SAVED_NOTICE)
    );
    assert!(
        unpaired.is_err(),
        "no frame after a failed unpair: {unpaired:?}"
    );
    let phones = rig.service.view().phones;
    assert!(phones.iter().any(|p| p.name == "Alpha"));
    assert!(phones.iter().any(|p| p.name == "Beta"));
    done(raw_b.call(&call_of("list_rooms", json!({}))).await);
    done(raw_a.call(&call_of("list_rooms", json!({}))).await);
    assert!(raw_a.connection().close_reason().is_none());
    assert!(raw_b.connection().close_reason().is_none());
    raw_a.close().await;
    raw_b.close().await;
    rig.stop().await;
}

/// The true `not_saved` case: the file is written, but the key store does
/// not take the counter. B is out of the list and closed; A gets
/// `not_saved`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_removal_in_effect_but_not_saved_tells_not_saved() {
    use aichatrooms_remote::identity::{StoreError, StoreFault};
    let rig = Rig::start(Options::default()).await;
    let a = rig.add_phone("Alpha").await;
    let b = rig.add_phone("Beta").await;
    let mut raw_a = rig.raw(&a).await;
    let raw_b = rig.raw(&b).await;
    let mut events = with_events(&rig, &raw_a).await;
    rig.key_store
        .fail_writes(Some(StoreError::new(StoreFault::Refused, "a test")));
    let short = aichatrooms_remote::hex::encode(&b.public)[..8].to_owned();
    let id = wire::new_request_id().unwrap();
    raw_a
        .control(&FromPhone::RemovePhone {
            phone: short.clone(),
            confirmation: Confirmation::for_remove_phone(&id, &short),
        })
        .await;
    let kinds = notices_in(&mut events, Duration::from_secs(2)).await;
    rig.key_store.fail_writes(None);
    assert_eq!(kinds, [NOT_SAVED_NOTICE]);
    assert_eq!(
        raw_b.link.closed_code(remote_rig::WAIT).await,
        Some(u64::from(CloseCode::NotPaired.code())),
        "close reason: {:?}",
        raw_b.link.connection.close_reason()
    );
    assert!(!rig.service.view().phones.iter().any(|p| p.name == "Beta"));
    raw_a.close().await;
    raw_b.close().await;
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

/// A frame of `call` of exactly `bytes` bytes with its length: spaces in
/// the JSON make it large.
fn padded(call: &Call, bytes: usize) -> Vec<u8> {
    let json = serde_json::to_vec(call).unwrap();
    let pad = bytes - wire::LENGTH_BYTES - json.len();
    let mut body = Vec::with_capacity(json.len() + pad);
    body.push(b'{');
    body.extend(std::iter::repeat_n(b' ', pad));
    body.extend_from_slice(&json[1..]);
    let mut frame = u32::try_from(body.len()).unwrap().to_be_bytes().to_vec();
    frame.extend(body);
    frame
}

/// Round 1 and 2 reviews of PR #600 (P3 memory, R2-P3-3, R2-P3-4, R2-P3-5):
/// the calls of one phone hold at most `CALL_BYTES_BUDGET` bytes of call
/// frames, over each connection and each change that still runs. A change
/// keeps its bytes until its body ends, also after its connection ended. A
/// call that does not fit waits for the bytes; it is not refused at once.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_calls_of_one_phone_hold_at_most_their_byte_budget() {
    let (hook, permits, waiting) = gate("post_message");
    let rig = Rig::start(Options {
        hook: Some(hook),
        ..Options::default()
    })
    .await;
    let (room, _) = rig
        .room("budget", &[("a", PermissionPreset::Ask, "p")])
        .await;
    let phone = rig.add_phone("Pixel").await;
    let half = bridge::CALL_BYTES_BUDGET / 2;
    let first = rig.raw(&phone).await;
    // Two changes of half the budget each: their bodies wait.
    for n in 0..2 {
        let change = call_of(
            "post_message",
            json!({
                "roomId": room.as_str(),
                "draft": { "to": ["a"], "body": format!("large {n}"), "kind": null,
                           "replyTo": null, "urgent": false },
            }),
        );
        let (mut send, _recv) = first.connection().open_bi().await.unwrap();
        send.write_all(&padded(&change, half)).await.unwrap();
        send.finish().unwrap();
    }
    until("both bodies wait", || waiting.load(Ordering::SeqCst) == 2).await;
    assert_eq!(rig.service.free_call_bytes(&phone.public), Some(0));
    // The connection ends; the changes run on and keep their bytes, also
    // for the next connection of the same phone.
    first.close().await;
    let second = rig.raw(&phone).await;
    assert_eq!(rig.service.free_call_bytes(&phone.public), Some(0));
    let (mut send, mut recv) = second.connection().open_bi().await.unwrap();
    // The write waits too (flow control), so it runs in a task.
    let write = tokio::spawn(async move {
        send.write_all(&padded(&call_of("list_rooms", Value::Null), half))
            .await
            .unwrap();
        send.finish().unwrap();
        send
    });
    // The read waits for the bytes: no answer yet.
    let early = tokio::time::timeout(
        Duration::from_millis(500),
        wire::read_frame::<Reply, _>(&mut recv, REPLY_FRAME_MAX),
    )
    .await;
    assert!(
        early.is_err(),
        "an answer before the bytes came free: {early:?}"
    );
    // The bodies end: their bytes come back, and the read runs.
    permits.add_permits(2);
    done(
        guard(
            "the read",
            wire::read_frame::<Reply, _>(&mut recv, REPLY_FRAME_MAX),
        )
        .await,
    );
    drop(guard("the write", write).await.unwrap());
    until("each byte comes back", || {
        rig.service.free_call_bytes(&phone.public) == Some(bridge::CALL_BYTES_BUDGET)
    })
    .await;
    second.close().await;
    rig.stop().await;
}

/// Issue #599 (review of PR #600, P3 2): a small call (a Stop, a Deny) does
/// not wait behind a large call of the same phone. With the budget taken
/// and a large call that waits for it, a small read still gets its answer
/// at once, from the reserve of the small calls. The reserve is bounded: a
/// call one byte over the size of a small call waits for the main budget.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_small_call_does_not_wait_behind_a_large_call_of_the_same_phone() {
    let (hook, permits, waiting) = gate("post_message");
    let rig = Rig::start(Options {
        hook: Some(hook),
        ..Options::default()
    })
    .await;
    let (room, _) = rig
        .room("reserve", &[("a", PermissionPreset::Ask, "p")])
        .await;
    let phone = rig.add_phone("Pixel").await;
    let half = bridge::CALL_BYTES_BUDGET / 2;
    let raw = rig.raw(&phone).await;
    // Two changes of half the budget each take the whole budget.
    for n in 0..2 {
        let change = call_of(
            "post_message",
            json!({
                "roomId": room.as_str(),
                "draft": { "to": ["a"], "body": format!("large {n}"), "kind": null,
                           "replyTo": null, "urgent": false },
            }),
        );
        let (mut send, _recv) = raw.connection().open_bi().await.unwrap();
        send.write_all(&padded(&change, half)).await.unwrap();
        send.finish().unwrap();
    }
    until("both bodies wait", || waiting.load(Ordering::SeqCst) == 2).await;
    assert_eq!(rig.service.free_call_bytes(&phone.public), Some(0));
    // A large read waits for the budget.
    let (mut large_send, mut large_recv) = raw.connection().open_bi().await.unwrap();
    let large = tokio::spawn(async move {
        large_send
            .write_all(&padded(&call_of("list_rooms", Value::Null), half))
            .await
            .unwrap();
        large_send.finish().unwrap();
        large_send
    });
    // A call one byte over the size of a small call waits too.
    let (mut over_send, mut over_recv) = raw.connection().open_bi().await.unwrap();
    over_send
        .write_all(&padded(
            &call_of("list_rooms", Value::Null),
            bridge::SMALL_CALL_MAX + 1,
        ))
        .await
        .unwrap();
    over_send.finish().unwrap();
    // A small read of the largest small size gets its answer at once.
    let (mut send, mut recv) = raw.connection().open_bi().await.unwrap();
    send.write_all(&padded(
        &call_of("list_rooms", Value::Null),
        bridge::SMALL_CALL_MAX,
    ))
    .await
    .unwrap();
    send.finish().unwrap();
    done(
        tokio::time::timeout(
            Duration::from_secs(5),
            wire::read_frame::<Reply, _>(&mut recv, REPLY_FRAME_MAX),
        )
        .await
        .expect("a small call waited behind a large call"),
    );
    assert_eq!(rig.service.free_call_bytes(&phone.public), Some(0));
    for (name, recv) in [("large", &mut large_recv), ("over", &mut over_recv)] {
        let early = tokio::time::timeout(
            Duration::from_millis(500),
            wire::read_frame::<Reply, _>(recv, REPLY_FRAME_MAX),
        )
        .await;
        assert!(early.is_err(), "the {name} call did not wait: {early:?}");
    }
    // The bodies end: the waiting calls get their bytes and their answers.
    permits.add_permits(2);
    done(
        guard(
            "the large read",
            wire::read_frame::<Reply, _>(&mut large_recv, REPLY_FRAME_MAX),
        )
        .await,
    );
    done(
        guard(
            "the read over the small size",
            wire::read_frame::<Reply, _>(&mut over_recv, REPLY_FRAME_MAX),
        )
        .await,
    );
    drop(guard("the large write", large).await.unwrap());
    raw.close().await;
    rig.stop().await;
}

/// A gate for each command of `commands`: the body of each call of that
/// command waits for a permit of its own semaphore. The counters count the
/// bodies that came to their gate.
fn gates(commands: &'static [&'static str]) -> (Hook, Vec<Arc<Semaphore>>, Vec<Arc<AtomicUsize>>) {
    let permits: Vec<_> = commands
        .iter()
        .map(|_| Arc::new(Semaphore::new(0)))
        .collect();
    let waiting: Vec<_> = commands
        .iter()
        .map(|_| Arc::new(AtomicUsize::new(0)))
        .collect();
    let hook: Hook = {
        let permits = permits.clone();
        let waiting = waiting.clone();
        Arc::new(move |step, name| {
            let at = commands.iter().position(|command| *command == name);
            let gate = at
                .filter(|_| step == Step::BeforeBody)
                .map(|at| (Arc::clone(&permits[at]), Arc::clone(&waiting[at])));
            Box::pin(async move {
                if let Some((permits, waiting)) = gate {
                    waiting.fetch_add(1, Ordering::SeqCst);
                    permits.acquire().await.unwrap().forget();
                }
            })
        })
    };
    (hook, permits, waiting)
}

/// Review of PR #622 (P2-1): the reserve of the small calls is bounded, and
/// a small call takes the main budget first. With the main budget taken by
/// two gated changes and the reserve taken by four gated small reads, the
/// next small read waits. It goes on when a read of the reserve ends, and
/// also when a change ends and gives its bytes back to the main budget.
/// With the main budget free, a small call takes its bytes from it, not
/// from the reserve.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_reserve_of_the_small_calls_is_bounded_and_the_main_budget_comes_first() {
    const LARGE: usize = 0;
    const SMALL: usize = 1;
    let (hook, permits, waiting) = gates(&["post_message", "list_templates"]);
    let rig = Rig::start(Options {
        hook: Some(hook),
        ..Options::default()
    })
    .await;
    let (room, _) = rig
        .room("reserve", &[("a", PermissionPreset::Ask, "p")])
        .await;
    let phone = rig.add_phone("Pixel").await;
    let raw = rig.raw(&phone).await;
    let half = bridge::CALL_BYTES_BUDGET / 2;
    let mut held = Vec::new();
    let send_frame = async |frame: Vec<u8>| {
        let (mut send, recv) = raw.connection().open_bi().await.unwrap();
        send.write_all(&frame).await.unwrap();
        send.finish().unwrap();
        recv
    };
    let small = |command: &str| padded(&call_of(command, Value::Null), bridge::SMALL_CALL_MAX);
    // Two changes of half the budget each take the whole main budget.
    for n in 0..2 {
        let change = call_of(
            "post_message",
            json!({
                "roomId": room.as_str(),
                "draft": { "to": ["a"], "body": format!("large {n}"), "kind": null,
                           "replyTo": null, "urgent": false },
            }),
        );
        held.push(send_frame(padded(&change, half)).await);
    }
    until("both changes wait", || {
        waiting[LARGE].load(Ordering::SeqCst) == 2
    })
    .await;
    assert_eq!(rig.service.free_call_bytes(&phone.public), Some(0));
    // Four small reads take the whole reserve.
    let in_reserve = bridge::CALL_RESERVE_BYTES / bridge::SMALL_CALL_MAX;
    assert_eq!(in_reserve, 4);
    for _ in 0..in_reserve {
        held.push(send_frame(small("list_templates")).await);
    }
    until("the small reads wait", || {
        waiting[SMALL].load(Ordering::SeqCst) == in_reserve
    })
    .await;
    assert_eq!(rig.service.free_reserve_bytes(&phone.public), Some(0));
    assert_eq!(rig.service.free_call_bytes(&phone.public), Some(0));
    // The next small read waits: the reserve has a limit.
    let mut next = send_frame(small("list_rooms")).await;
    let early = tokio::time::timeout(
        Duration::from_millis(500),
        wire::read_frame::<Reply, _>(&mut next, REPLY_FRAME_MAX),
    )
    .await;
    assert!(early.is_err(), "a small call passed the reserve: {early:?}");
    // A read of the reserve ends: the waiting read gets its bytes.
    permits[SMALL].add_permits(1);
    done(
        guard(
            "the read after a read of the reserve",
            wire::read_frame::<Reply, _>(&mut next, REPLY_FRAME_MAX),
        )
        .await,
    );
    // The reserve is full again. A change ends: the waiting read takes the
    // bytes of the main budget, and does not wait for the reserve.
    held.push(send_frame(small("list_templates")).await);
    until("the reserve is full again", || {
        rig.service.free_reserve_bytes(&phone.public) == Some(0)
    })
    .await;
    let mut next = send_frame(small("list_rooms")).await;
    let early = tokio::time::timeout(
        Duration::from_millis(500),
        wire::read_frame::<Reply, _>(&mut next, REPLY_FRAME_MAX),
    )
    .await;
    assert!(early.is_err(), "a small call passed the reserve: {early:?}");
    permits[LARGE].add_permits(1);
    done(
        guard(
            "the read after a change",
            wire::read_frame::<Reply, _>(&mut next, REPLY_FRAME_MAX),
        )
        .await,
    );
    assert_eq!(
        rig.service.free_reserve_bytes(&phone.public),
        Some(0),
        "the read took the reserve"
    );
    // Each call ends: each byte comes back.
    permits[LARGE].add_permits(1);
    permits[SMALL].add_permits(in_reserve);
    until("each byte comes back", || {
        rig.service.free_call_bytes(&phone.public) == Some(bridge::CALL_BYTES_BUDGET)
            && rig.service.free_reserve_bytes(&phone.public) == Some(bridge::CALL_RESERVE_BYTES)
    })
    .await;
    for mut recv in held {
        done(
            guard(
                "each answer",
                wire::read_frame::<Reply, _>(&mut recv, REPLY_FRAME_MAX),
            )
            .await,
        );
    }
    // With the main budget free, a small call takes its bytes from it, not
    // from the reserve. Eight times, so that a wait with no order between
    // the two (a random choice) fails this test nearly always.
    for n in 1..=8 {
        let mut recv = send_frame(small("list_templates")).await;
        until("the read waits", || {
            waiting[SMALL].load(Ordering::SeqCst) == in_reserve + 1 + n
        })
        .await;
        assert_eq!(
            rig.service.free_call_bytes(&phone.public),
            Some(bridge::CALL_BYTES_BUDGET - bridge::SMALL_CALL_MAX)
        );
        assert_eq!(
            rig.service.free_reserve_bytes(&phone.public),
            Some(bridge::CALL_RESERVE_BYTES)
        );
        permits[SMALL].add_permits(1);
        done(
            guard(
                "the read",
                wire::read_frame::<Reply, _>(&mut recv, REPLY_FRAME_MAX),
            )
            .await,
        );
        until("its bytes come back", || {
            rig.service.free_call_bytes(&phone.public) == Some(bridge::CALL_BYTES_BUDGET)
        })
        .await;
    }
    raw.close().await;
    rig.stop().await;
}

/// Holds the lock of the changes with a "Reset" whose panel waits, so that
/// a removal from a phone passes its limit of 5 s. Release it with
/// `rig.os.release(Answer::DoNotAllow)`.
async fn hold_the_lock(rig: &Rig) -> tokio::task::JoinHandle<()> {
    rig.os.hold_reset();
    let service = Arc::clone(&rig.service);
    let reset = tokio::spawn(async move {
        let _ = service.change(RemoteAccessChange::Reset).await;
    });
    guard("the lock is held", async {
        while rig.service.idle(Duration::from_millis(5)).await {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    reset
}

/// The short key of a phone, as a phone sends it.
fn short(phone: &remote_rig::Phone) -> String {
    aichatrooms_remote::hex::encode(&phone.public)[..8].to_owned()
}

/// Round 2 review of PR #600 (R2-P3-1): a removal of another phone that
/// passes the limit of 5 s gives `removal_pending` at the limit and the
/// result later; a short key of no phone gives `not_removed`, not only a
/// log line.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_removal_past_its_limit_says_so_and_its_result_comes_later() {
    use ai_chatrooms::remote::notices::Answer;
    use ai_chatrooms::remote::phones::{
        NOT_REMOVED_NOTICE, REMOVAL_PENDING_NOTICE, REMOVED_NOTICE,
    };
    let rig = Rig::start(Options::default()).await;
    let a = rig.add_phone("Alpha").await;
    let b = rig.add_phone("Beta").await;
    let mut raw_a = rig.raw(&a).await;
    let raw_b = rig.raw(&b).await;
    let mut events = with_events(&rig, &raw_a).await;
    // A short key of no phone: `not_removed`.
    let id = wire::new_request_id().unwrap();
    raw_a
        .control(&FromPhone::RemovePhone {
            phone: "00000000".to_owned(),
            confirmation: Confirmation::for_remove_phone(&id, "00000000"),
        })
        .await;
    assert_eq!(
        notices_in(&mut events, Duration::from_secs(2)).await,
        [NOT_REMOVED_NOTICE]
    );
    // The lock is held: the removal of B passes its limit.
    let reset = hold_the_lock(&rig).await;
    let id = wire::new_request_id().unwrap();
    raw_a
        .control(&FromPhone::RemovePhone {
            phone: short(&b),
            confirmation: Confirmation::for_remove_phone(&id, &short(&b)),
        })
        .await;
    let at_limit = notices_in(&mut events, Duration::from_secs(7)).await;
    assert_eq!(at_limit, [REMOVAL_PENDING_NOTICE]);
    assert!(rig.service.view().phones.iter().any(|p| p.name == "Beta"));
    // The panel ends: the removal runs, B goes, and A hears it.
    rig.os.release(Answer::DoNotAllow);
    guard("the reset", reset).await.unwrap();
    let later = guard("the result", async {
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
    assert_eq!(later, (REMOVED_NOTICE.to_owned(), Some("Beta".to_owned())));
    assert_eq!(
        raw_b.link.closed_code(remote_rig::WAIT).await,
        Some(u64::from(CloseCode::NotPaired.code())),
        "close reason: {:?}",
        raw_b.link.connection.close_reason()
    );
    raw_a.close().await;
    raw_b.close().await;
    rig.stop().await;
}

/// Round 2 review of PR #600 (R2-P3-1): an unpair that passes its limit does
/// not close with `NotPaired` (the phone reads it as "unpaired") while the
/// removal can still fail. The phone gets `removal_pending`, stays
/// connected, and the removal that ends well later closes it with
/// `NotPaired`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_unpair_past_its_limit_stays_open_until_the_removal_ends() {
    use ai_chatrooms::remote::notices::Answer;
    use ai_chatrooms::remote::phones::REMOVAL_PENDING_NOTICE;
    let rig = Rig::start(Options::default()).await;
    let a = rig.add_phone("Alpha").await;
    let mut raw_a = rig.raw(&a).await;
    let mut events = with_events(&rig, &raw_a).await;
    let reset = hold_the_lock(&rig).await;
    raw_a.control(&FromPhone::Unpair).await;
    let at_limit = notices_in(&mut events, Duration::from_secs(7)).await;
    assert_eq!(at_limit, [REMOVAL_PENDING_NOTICE]);
    assert!(raw_a.connection().close_reason().is_none());
    done(raw_a.call(&call_of("list_rooms", json!({}))).await);
    rig.os.release(Answer::DoNotAllow);
    guard("the reset", reset).await.unwrap();
    assert_eq!(
        raw_a.link.closed_code(remote_rig::WAIT).await,
        Some(u64::from(CloseCode::NotPaired.code())),
        "close reason: {:?}",
        raw_a.link.connection.close_reason()
    );
    assert!(!rig.service.view().phones.iter().any(|p| p.name == "Alpha"));
    raw_a.close().await;
    rig.stop().await;
}

/// Round 2 review of PR #600 (R2-P3-2): a second connection of the same
/// phone that comes during an unpair that then fails replaces the first, so
/// no connection stays outside the list of connections; a later revoke at
/// the computer closes each connection of that phone.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_second_connection_during_a_failed_unpair_replaces_the_first() {
    use ai_chatrooms::remote::notices::Answer;
    use ai_chatrooms::remote::phones::{NOT_REMOVED_NOTICE, REMOVAL_PENDING_NOTICE};
    use std::os::unix::fs::PermissionsExt;
    let rig = Rig::start(Options::default()).await;
    let a = rig.add_phone("Alpha").await;
    let mut first = rig.raw(&a).await;
    let reset = hold_the_lock(&rig).await;
    first.control(&FromPhone::Unpair).await;
    // Wait until the unpair took the live entry of the first connection.
    tokio::time::sleep(Duration::from_millis(300)).await;
    let second = rig.raw(&a).await;
    let mut events = with_events(&rig, &second).await;
    // The unpair passes its limit while the second connection is live.
    let at_limit = notices_in(&mut events, Duration::from_secs(7)).await;
    assert_eq!(at_limit, [REMOVAL_PENDING_NOTICE]);
    // The removal fails: the data folder is read-only.
    std::fs::set_permissions(&rig.data, std::fs::Permissions::from_mode(0o500)).unwrap();
    rig.os.release(Answer::DoNotAllow);
    guard("the reset", reset).await.unwrap();
    // Issue #599 (review of PR #600, P3 3): the result of the removal still
    // reaches the phone, on its second connection. The folder stays
    // read-only until then, so the removal really fails.
    let result = notices_in(&mut events, Duration::from_secs(3)).await;
    let code = first.link.closed_code(remote_rig::WAIT).await;
    std::fs::set_permissions(&rig.data, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(result, [NOT_REMOVED_NOTICE]);
    assert_eq!(
        code,
        Some(u64::from(CloseCode::Replaced.code())),
        "close reason: {:?}",
        first.link.connection.close_reason()
    );
    assert!(rig.service.view().phones.iter().any(|p| p.name == "Alpha"));
    done(second.call(&call_of("list_rooms", json!({}))).await);
    let hex = aichatrooms_remote::hex::encode(&a.public);
    guard("the revoke", rig.service.revoke_phone(&hex))
        .await
        .unwrap();
    assert_eq!(
        second.link.closed_code(remote_rig::WAIT).await,
        Some(u64::from(CloseCode::NotPaired.code())),
        "close reason: {:?}",
        second.link.connection.close_reason()
    );
    first.close().await;
    second.close().await;
    rig.stop().await;
}

/// Round 2 review of PR #600 (R2-P3-5): the order of a stop. The bridge
/// tasks end before the wait for the close of the endpoint, so they end
/// also when that close uses the whole stop limit.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_bridge_tasks_end_before_the_wait_for_the_endpoint() {
    let (hook, _permits, waiting) = gate("mark_room_read");
    let rig = Rig::start(Options {
        hook: Some(hook),
        ..Options::default()
    })
    .await;
    let (room, _) = rig
        .room("order", &[("a", PermissionPreset::Ask, "p")])
        .await;
    let phone = rig.add_phone("Pixel").await;
    let raw = rig.raw(&phone).await;
    let (mut send, _recv) = raw.connection().open_bi().await.unwrap();
    let change = call_of(
        "mark_room_read",
        json!({ "roomId": room.as_str(), "seq": 0 }),
    );
    wire::write_frame(&mut send, &change, CALL_FRAME_MAX)
        .await
        .unwrap();
    send.finish().unwrap();
    until("the body waits", || waiting.load(Ordering::SeqCst) == 1).await;
    assert!(rig.service.bridge_tasks() > 0);
    let held = rig.service.hold_close().unwrap();
    let service = Arc::clone(&rig.service);
    let stop = tokio::spawn(async move { service.stop().await });
    until("the close of the endpoint waits", || {
        rig.service.closes_waiting() == 1
    })
    .await;
    assert_eq!(
        rig.service.bridge_tasks(),
        0,
        "a bridge task waits for the close of the endpoint"
    );
    drop(held);
    guard("the stop", stop).await.unwrap();
    raw.close().await;
    rig.stop().await;
}

// ---------------------------------------------------------------------------
// A connect over more than one route (docs/design-phone.md, section 8.5,
// issue #638)

/// Where one connect of the phone is, for [`TwoRoutes`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    /// The first packets of a connect: both routes carry them. Only the
    /// first `Retry` of the computer goes to the phone.
    Fresh,
    /// A forced connect after its `Retry`: each packet of the phone goes to
    /// the computer by the other route, so the token names another address.
    Token,
    /// A forced connect after the refusal: the later copies of the phone go
    /// nowhere, so that they start no handshake.
    Refused,
    /// A connect that is not forced: on the route of its `Retry` only.
    Plain,
}

/// What the two routes saw, and when they force the refusal.
struct RouteState {
    phase: Phase,
    /// The port of the phone of the `Retry` of each connect.
    retries: Vec<u16>,
    /// The refusals that went to the phone.
    refused: usize,
    /// Forces the refusal for the `Retry` with this index and this port of
    /// the phone.
    force: Box<dyn Fn(usize, u16) -> bool + Send>,
    /// One line for each packet, for the message of a failed test.
    trace: Vec<String>,
}

/// Two UDP forwarders on 127.0.0.1 to the computer: two direct routes of one
/// phone. They make the fault of section 8.5 on purpose, with no sleep and
/// no timer: the packet with the token reaches the computer by another route
/// than the packet that got the `Retry`. `iroh` sends the first packets of a
/// connect on both routes. The computer answers the copy that comes first
/// with a `Retry` whose token names the address of that route; only that
/// `Retry` goes to the phone. For a forced connect, each later packet of the
/// phone then goes to the computer by the other route, and the computer
/// refuses the token at once (`INVALID_TOKEN`). A connect that is not forced
/// goes on the route of its `Retry` only.
struct TwoRoutes {
    addrs: Vec<std::net::SocketAddr>,
    state: Arc<std::sync::Mutex<RouteState>>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for TwoRoutes {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// A QUIC version 1 `Retry` packet: long header, type 3.
fn is_retry(packet: &[u8]) -> bool {
    packet.len() > 5 && packet[0] & 0xf0 == 0xf0 && packet[1..5] == [0, 0, 0, 1]
}

/// The destination and the source connection ID of a QUIC version 1 packet
/// with a long header. The IDs have no header protection.
fn long_ids(packet: &[u8]) -> Option<(&[u8], &[u8])> {
    if packet.len() < 7 || packet[0] & 0x80 == 0 || packet[1..5] != [0, 0, 0, 1] {
        return None;
    }
    let dcid_end = 6 + usize::from(packet[5]);
    let scid_len = usize::from(*packet.get(dcid_end)?);
    let scid = packet.get(dcid_end + 1..dcid_end + 1 + scid_len)?;
    Some((&packet[6..dcid_end], scid))
}

/// The two connection IDs of a QUIC version 1 `Initial` packet with no
/// token: the first packets of a connect, also when the phone sends them
/// again. A new connect has new IDs. The type and the token length have no
/// header protection.
fn first_initial(packet: &[u8]) -> Option<(Vec<u8>, Vec<u8>)> {
    if packet.first()? & 0xb0 != 0x80 {
        return None;
    }
    let (dcid, scid) = long_ids(packet)?;
    let token = 7 + dcid.len() + scid.len();
    // A token length of 0 is the one byte 0 (a QUIC varint).
    (packet.get(token) == Some(&0)).then(|| (dcid.to_vec(), scid.to_vec()))
}

impl TwoRoutes {
    async fn start(
        computer: std::net::SocketAddr,
        force: impl Fn(usize, u16) -> bool + Send + 'static,
    ) -> Self {
        use tokio::net::UdpSocket;
        let state = Arc::new(std::sync::Mutex::new(RouteState {
            phase: Phase::Plain,
            retries: Vec::new(),
            refused: 0,
            force: Box::new(force),
            trace: Vec::new(),
        }));
        let mut fronts = Vec::new();
        let mut backs = Vec::new();
        for _ in 0..2 {
            let back = UdpSocket::bind("127.0.0.1:0").await.unwrap();
            back.connect(computer).await.unwrap();
            fronts.push(UdpSocket::bind("127.0.0.1:0").await.unwrap());
            backs.push(back);
        }
        let addrs = fronts.iter().map(|f| f.local_addr().unwrap()).collect();
        let task = tokio::spawn({
            let state = Arc::clone(&state);
            async move {
                let mut phone: [Option<std::net::SocketAddr>; 2] = [None, None];
                // The route of the last packet of the phone, and of the
                // `Retry` of the connect.
                let mut last = 0usize;
                let mut retry_route = 0usize;
                // The connection IDs of the first packets of the connect:
                // the one that the phone chose for the computer, and its own.
                let mut connect: Option<Vec<u8>> = None;
                let mut phone_cid: Option<Vec<u8>> = None;
                let mut bufs = [
                    vec![0u8; 65_536],
                    vec![0u8; 65_536],
                    vec![0u8; 65_536],
                    vec![0u8; 65_536],
                ];
                loop {
                    let [b0, b1, b2, b3] = &mut bufs;
                    // (route, from the phone, the bytes)
                    let (route, up, packet) = tokio::select! {
                        got = fronts[0].recv_from(b0) => match got {
                            Ok((len, from)) => { phone[0] = Some(from); (0, true, b0[..len].to_vec()) }
                            Err(_) => continue,
                        },
                        got = fronts[1].recv_from(b1) => match got {
                            Ok((len, from)) => { phone[1] = Some(from); (1, true, b1[..len].to_vec()) }
                            Err(_) => continue,
                        },
                        got = backs[0].recv(b2) => match got { Ok(len) => (0, false, b2[..len].to_vec()), Err(_) => continue },
                        got = backs[1].recv(b3) => match got { Ok(len) => (1, false, b3[..len].to_vec()), Err(_) => continue },
                    };
                    // Where the bytes go: (route, to the phone).
                    let target: Option<(usize, bool)> = {
                        let mut st = state.lock().unwrap();
                        if up {
                            last = route;
                            if let Some((id, phone_id)) = first_initial(&packet) {
                                // A packet that the phone sends again keeps
                                // the phase of its connect.
                                if connect.as_ref() != Some(&id) {
                                    connect = Some(id);
                                    phone_cid = Some(phone_id);
                                    st.phase = Phase::Fresh;
                                }
                            }
                            match st.phase {
                                Phase::Fresh => Some((route, false)),
                                // The packet with the token goes by the other
                                // route than its `Retry`.
                                Phase::Token => Some((1 - retry_route, false)),
                                Phase::Refused => None,
                                Phase::Plain => Some((retry_route, false)),
                            }
                        } else if long_ids(&packet)
                            .is_some_and(|(to, _)| Some(to) != phone_cid.as_deref())
                        {
                            // A late packet of an earlier connect of the
                            // phone (a second refusal, a late `Retry`).
                            None
                        } else {
                            match st.phase {
                                // The first `Retry`, by either route: the
                                // computer answers each first packet that it
                                // has not seen by its connection ID, so the
                                // copy that comes first gets it.
                                Phase::Fresh if is_retry(&packet) => {
                                    let index = st.retries.len();
                                    let port = phone[route].map_or(0, |a| a.port());
                                    st.retries.push(port);
                                    retry_route = route;
                                    st.phase = if (st.force)(index, port) {
                                        Phase::Token
                                    } else {
                                        Phase::Plain
                                    };
                                    Some((route, true))
                                }
                                // The refusal; the late `Retry` of the
                                // other route goes nowhere.
                                Phase::Token if route != retry_route && !is_retry(&packet) => {
                                    st.refused += 1;
                                    st.phase = Phase::Refused;
                                    Some((last, true))
                                }
                                Phase::Plain if route == retry_route => Some((last, true)),
                                _ => None,
                            }
                        }
                    };
                    {
                        let mut st = state.lock().unwrap();
                        let kind = if is_retry(&packet) {
                            "retry"
                        } else if first_initial(&packet).is_some() {
                            "first"
                        } else if packet[0] & 0x80 != 0 {
                            "long"
                        } else {
                            "short"
                        };
                        let line = format!(
                            "{} route {route} port {} {kind} {} -> {target:?} ({:?})",
                            if up { "up" } else { "down" },
                            phone[route].map_or(0, |a| a.port()),
                            packet.len(),
                            st.phase
                        );
                        if st.trace.len() < 500 {
                            st.trace.push(line);
                        }
                    }
                    match target {
                        Some((to, true)) => {
                            if let Some(addr) = phone[to] {
                                let _ = fronts[to].send_to(&packet, addr).await;
                            }
                        }
                        Some((to, false)) => {
                            let _ = backs[to].send(&packet).await;
                        }
                        None => {}
                    }
                }
            }
        });
        Self { addrs, state, task }
    }

    /// The ports of the phone of each `Retry`, and the count of refusals.
    fn seen(&self) -> (Vec<u16>, usize) {
        let state = self.state.lock().unwrap();
        (state.retries.clone(), state.refused)
    }

    /// The lines of each packet so far.
    fn trace(&self) -> String {
        self.state.lock().unwrap().trace.join("\n")
    }
}

/// The endpoint of `phone` with the two routes as its known direct routes.
async fn net_on(
    routes: &TwoRoutes,
    phone: &remote_rig::Phone,
) -> aichatrooms_remote::client::IrohNetwork {
    aichatrooms_remote::client::IrohNetwork::bind(
        &phone.key,
        aichatrooms_remote::client::EndpointPlan::loopback_routes(&routes.addrs),
        Arc::new(|| true),
    )
    .await
    .unwrap()
}

async fn dial(
    rig: &Rig,
    net: &aichatrooms_remote::client::IrohNetwork,
    routes: &TwoRoutes,
) -> Result<Arc<dyn aichatrooms_remote::client::Connection>, aichatrooms_remote::client::Ending> {
    use aichatrooms_remote::client::{Network as _, Route};
    let computer = *rig.service.endpoint_id().unwrap().as_bytes();
    match tokio::time::timeout(remote_rig::WAIT, net.dial(computer, Route::Lookup)).await {
        Ok(result) => result,
        Err(_) => panic!("the dial did not end:\n{}", routes.trace()),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_refused_retry_token_dials_again_at_once_on_the_same_endpoint() {
    let rig = Rig::start(Options::default()).await;
    let phone = rig.add_phone("Pixel").await;
    // The first connect meets the race, the second one does not.
    let routes = TwoRoutes::start(rig.addr(), |index, _| index < 1).await;
    let net = net_on(&routes, &phone).await;
    let socket = net.bound_sockets();
    let conn = dial(&rig, &net, &routes)
        .await
        .expect("the second connect passes");
    assert_eq!(
        &conn.computer(),
        rig.service.endpoint_id().unwrap().as_bytes()
    );
    let (retries, refused) = routes.seen();
    assert_eq!(
        refused,
        1,
        "refused tokens: {retries:?}\n{}",
        routes.trace()
    );
    assert_eq!(retries.len(), 2, "{}", routes.trace());
    assert!(
        retries.iter().all(|port| *port == retries[0]),
        "one endpoint: {retries:?}"
    );
    assert_eq!(net.bound_sockets(), socket, "no new endpoint");
    conn.close(0, b"");
    net.close().await;
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_second_refused_token_dials_with_a_new_endpoint_with_the_same_key() {
    // Alone: the test binds the port of the old endpoint again (issue #667).
    let rig = Rig::start(Options {
        alone: true,
        ..Options::default()
    })
    .await;
    let phone = rig.add_phone("Pixel").await;
    // Each connect of the first endpoint meets the race.
    let first = Arc::new(std::sync::OnceLock::new());
    let routes = TwoRoutes::start(rig.addr(), {
        let first = Arc::clone(&first);
        move |_, port| *first.get_or_init(|| port) == port
    })
    .await;
    let net = net_on(&routes, &phone).await;
    let old = net.bound_sockets();
    let conn = dial(&rig, &net, &routes)
        .await
        .expect("the new endpoint passes");
    let (retries, refused) = routes.seen();
    assert_eq!(
        refused,
        2,
        "refused tokens: {retries:?}\n{}",
        routes.trace()
    );
    assert_eq!(retries.len(), 3, "{}", routes.trace());
    assert_eq!(retries[1], retries[0], "two connects of the old endpoint");
    assert_ne!(
        retries[2], retries[0],
        "the third connect came from a new socket"
    );
    assert_ne!(net.bound_sockets(), old);
    // The same key: the key check of the computer put the connection in a
    // slot of the key of the phone.
    let short = aichatrooms_remote::pairing::short_key(&phone.public);
    until("the key check of the phone key", || {
        rig.service
            .gate_counts()
            .unwrap()
            .key_slots
            .iter()
            .any(|(key, _)| *key == short)
    })
    .await;
    // The old endpoint is closed: its socket is free again. The socket
    // closes a moment after the close of the endpoint (a blocking task of
    // `netwatch`), so the check waits, with a bound.
    until("the old socket is free", || {
        old.iter()
            .all(|addr| std::net::UdpSocket::bind(addr).is_ok())
    })
    .await;
    conn.close(0, b"");
    net.close().await;
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_dial_whose_token_is_always_refused_ends_after_three_connects() {
    let rig = Rig::start(Options::default()).await;
    let phone = rig.add_phone("Pixel").await;
    let routes = TwoRoutes::start(rig.addr(), |_, _| true).await;
    let net = net_on(&routes, &phone).await;
    assert_eq!(
        dial(&rig, &net, &routes).await.err(),
        Some(aichatrooms_remote::client::Ending::Lost)
    );
    let (retries, refused) = routes.seen();
    assert_eq!(
        (retries.len(), refused),
        (3, 3),
        "{retries:?}\n{}",
        routes.trace()
    );
    let ports: std::collections::BTreeSet<u16> = retries.into_iter().collect();
    assert_eq!(ports.len(), 2, "one new endpoint");
    net.close().await;
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_new_endpoint_after_the_close_of_the_network_takes_no_place() {
    // Review of PR #642: a close of the network during the change of the
    // endpoint must not leave the new endpoint open in its place. The close
    // marks the network first, and the change checks the mark when it puts
    // the new endpoint in place.
    let rig = Rig::start(Options::default()).await;
    let phone = rig.add_phone("Pixel").await;
    let net = aichatrooms_remote::client::IrohNetwork::bind(
        &phone.key,
        aichatrooms_remote::client::EndpointPlan::loopback(rig.addr()),
        Arc::new(|| true),
    )
    .await
    .unwrap();
    let before = net.bound_sockets();
    net.close().await;
    assert!(
        guard("the new endpoint", net.renew_for_test())
            .await
            .is_err()
    );
    assert_eq!(net.bound_sockets(), before, "the closed endpoint stays");
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_close_after_the_change_of_the_endpoint_closes_the_new_endpoint() {
    // Issue #650: the review of PR #642 checked this path by reading only.
    // After the change, the close must close the endpoint that took the
    // place of the old one, so that no later dial can use it.
    use aichatrooms_remote::client::{Network as _, Route};
    let rig = Rig::start(Options::default()).await;
    let phone = rig.add_phone("Pixel").await;
    let net = aichatrooms_remote::client::IrohNetwork::bind(
        &phone.key,
        aichatrooms_remote::client::EndpointPlan::loopback(rig.addr()),
        Arc::new(|| true),
    )
    .await
    .unwrap();
    let old = net.bound_sockets();
    guard("the new endpoint", net.renew_for_test())
        .await
        .unwrap();
    assert_ne!(net.bound_sockets(), old, "the new endpoint is in place");
    let computer = *rig.service.endpoint_id().unwrap().as_bytes();
    // The new endpoint dials.
    let conn = guard("a dial", net.dial(computer, Route::Lookup))
        .await
        .expect("the new endpoint dials");
    conn.close(0, b"");
    guard("the close of the network", net.close()).await;
    // The endpoint of now is closed: a dial fails.
    let after = guard("a dial after the close", net.dial(computer, Route::Lookup)).await;
    assert!(after.is_err(), "a dial after the close passed");
    rig.stop().await;
}

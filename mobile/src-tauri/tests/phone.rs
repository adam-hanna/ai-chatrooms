//! The phone with a computer in memory (`src/standin.rs`), a scripted
//! device, a recording webview and a recording notifier. No test touches a
//! key store, a biometric prompt, a notification centre or a network
//! (`docs/design-phone.md`, sections 6, 8, 12, 16, 17 and 20.1).

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "A test fails with a panic; the lints of the crate are for its code."
)]

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use aichatrooms_phone::device::{Device, DeviceLock, NO_DEVICE_LOCK, Proof, ScriptedDevice};
use aichatrooms_phone::lock::LOCKED;
use aichatrooms_phone::notices::RecordingNotifier;
use aichatrooms_phone::phone::{
    COMPUTER_CHANGED, LOCKED_AFTER_CHANGE, NOT_CONFIRMED, Parts, Phone, PhoneError,
};
use aichatrooms_phone::plog::LogBuffer;
use aichatrooms_phone::settings::{self, Patch};
use aichatrooms_phone::standin::{self, Answer, StandIn};
use aichatrooms_phone::ui::{self, RecordingUi};
use aichatrooms_remote::client::{Clock, OUTCOME_UNKNOWN, SystemClock};
use aichatrooms_remote::hex;
use aichatrooms_remote::identity::{self, Entry, KeyStore, MemoryStore, StoreError, StoreFault};
use aichatrooms_remote::paired::{ComputerEntry, PairedList};
use aichatrooms_remote::surface;
use aichatrooms_remote::view::LinkState;
use aichatrooms_remote::wire::{self, Call, Confirmation, FromPhone, Push, Reply};
use serde_json::{Value, json};
use tempfile::TempDir;

const COMPUTER: [u8; 32] = [0x22; 32];
const MARKER: &str = "ROOM-CONTENT-MARKER-7f3a";

struct Rig {
    dir: TempDir,
    computer: StandIn,
    device: Arc<ScriptedDevice>,
    ui: Arc<RecordingUi>,
    notifier: Arc<RecordingNotifier>,
    keys: Arc<MemoryStore>,
    phone: Arc<Phone>,
}

struct Plan {
    lock_on: bool,
    device: DeviceLock,
    answers: Vec<Proof>,
    paired: bool,
    clock: Arc<dyn Clock>,
}

impl Default for Plan {
    fn default() -> Self {
        Self {
            lock_on: false,
            device: DeviceLock::Set,
            answers: Vec::new(),
            paired: true,
            clock: Arc::new(SystemClock),
        }
    }
}

/// The answers of the computer: each read gives data with the marker, each
/// change gives `null`, `answer_approval` never answers.
fn computer_answers() -> Answer {
    Arc::new(|call: &Call| match call.command.as_str() {
        "get_room" => Some(Reply::Done {
            value: json!({
                "room": { "name": format!("Billing {MARKER}") },
                "members": [{ "name": "impl", "isModerator": false, "removed": false, "provider": "p1" }],
            }),
        }),
        "list_rooms" => Some(Reply::Done {
            value: json!([{ "id": "r1", "name": format!("Billing {MARKER}"), "brief": MARKER }]),
        }),
        "read_messages" => Some(Reply::Done {
            value: json!([{ "seq": 1, "body": format!("secret body {MARKER}") }]),
        }),
        "answer_approval" => None,
        _ => Some(Reply::Done { value: Value::Null }),
    })
}

async fn rig(plan: Plan) -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let computer = StandIn::new(COMPUTER, "Desk", env!("CARGO_PKG_VERSION"));
    computer.answer_with(computer_answers());
    let keys = Arc::new(MemoryStore::new());
    let (key, _) = identity::load_or_make_device_key(&*keys).unwrap();
    if plan.paired {
        computer.pair_device(standin::public_key(&key));
        let list = PairedList::in_dir(dir.path());
        list.add(ComputerEntry {
            key: hex::encode(&COMPUTER),
            relay: Some(standin::RELAY.to_owned()),
            computer_name: Some("Desk".to_owned()),
            name: None,
            paired_at: 1,
            last_seen: None,
        })
        .unwrap();
    }
    if !plan.lock_on {
        std::fs::write(
            dir.path().join(settings::FILE),
            serde_json::to_string(&json!({ "lock": false })).unwrap(),
        )
        .unwrap();
    }
    let device = Arc::new(ScriptedDevice::new(plan.device, plan.answers));
    let ui = Arc::new(RecordingUi::default());
    let notifier = Arc::new(RecordingNotifier::default());
    let phone = Phone::start(Parts {
        data_dir: dir.path().to_path_buf(),
        keys: keys.clone(),
        device: device.clone(),
        notifier: notifier.clone(),
        ui: ui.clone(),
        networks: Arc::new(computer.clone()),
        clock: plan.clock,
        app_version: env!("CARGO_PKG_VERSION").to_owned(),
        log: LogBuffer::default(),
        start_unlocked: false,
    })
    .await;
    Rig {
        dir,
        computer,
        device,
        ui,
        notifier,
        keys,
        phone,
    }
}

/// Waits (real time, only when a step never comes) until `test` holds.
async fn until(what: &str, mut test: impl FnMut() -> bool) {
    for _ in 0..2000 {
        if test() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    panic!("the step did not come: {what}");
}

/// Lets the tasks run for a short real time, for a check that nothing came.
async fn settle() {
    tokio::time::sleep(Duration::from_millis(100)).await;
}

impl Rig {
    async fn connected(&self) {
        let ui = self.ui.clone();
        until("the Welcome", || {
            ui.names().iter().any(|name| name == ui::CORE_RESYNC)
        })
        .await;
    }

    async fn connected_locked(&self) {
        for _ in 0..2000 {
            // The view holds no link while locked: the computer saw the Hello.
            if self.computer.dials() > 0
                && self.computer.push(Push::Event {
                    seq: 0,
                    name: "core://ready".to_owned(),
                    payload: Value::Null,
                })
            {
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("no connection while locked");
    }

    fn count(&self, name: &str) -> usize {
        self.ui.names().iter().filter(|seen| *seen == name).count()
    }

    fn calls_of(&self, command: &str) -> Vec<Call> {
        self.computer
            .calls()
            .into_iter()
            .filter(|call| call.command == command)
            .collect()
    }
}

/// Each file under `dir`, with its bytes.
fn files(dir: &Path) -> Vec<(String, Vec<u8>)> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let entry = entry.unwrap();
        let path = entry.path();
        if path.is_dir() {
            out.extend(files(&path));
        } else {
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            out.push((name, std::fs::read(&path).unwrap()));
        }
    }
    out
}

// ---------------------------------------------------------------------------
// The lock

#[tokio::test]
async fn while_locked_no_command_leaves_the_phone() {
    let rig = rig(Plan {
        lock_on: true,
        ..Plan::default()
    })
    .await;
    assert!(rig.phone.is_locked());
    rig.connected_locked().await;
    let locked = PhoneError::unavailable(LOCKED);
    // A read, a change, a risky change: none leaves the phone, and no prompt
    // shows.
    for (command, args) in [
        ("list_rooms", json!({})),
        ("post_message", json!({ "roomId": "r1", "draft": {} })),
        ("delete_room", json!({ "roomId": "r1" })),
    ] {
        assert_eq!(
            rig.phone.remote_call(command, args).await,
            Err(locked.clone()),
            "{command}"
        );
    }
    let key = hex::encode(&COMPUTER);
    assert_eq!(rig.phone.open_from_ui(&key).await, Err(locked.clone()));
    assert_eq!(rig.phone.retry().await, Err(locked.clone()));
    assert_eq!(rig.phone.interest(None, None).await, Err(locked.clone()));
    assert_eq!(rig.phone.pair_begin("x").await, Err(locked.clone()));
    assert_eq!(rig.phone.pair_finish().await, Err(locked.clone()));
    assert_eq!(rig.phone.remove_computer(&key).await, Err(locked.clone()));
    assert_eq!(
        rig.phone.rename_computer(&key, Some("n")),
        Err(locked.clone())
    );
    assert_eq!(
        rig.phone.remove_phone("abcd", "P").await,
        Err(locked.clone())
    );
    assert_eq!(rig.phone.turn_off().await, Err(locked.clone()));
    assert_eq!(rig.phone.set_lock(false).await, Err(locked.clone()));
    assert_eq!(
        rig.phone.apply_settings(&Patch::default()),
        Err(locked.clone())
    );
    assert_eq!(rig.phone.log_lines(), Err(locked.clone()));
    settle().await;
    assert!(
        rig.computer.calls().is_empty(),
        "{:?}",
        rig.computer.calls()
    );
    assert!(rig.device.prompts().is_empty());
    assert!(!rig.computer.control().iter().any(|frame| matches!(
        frame,
        FromPhone::Unpair | FromPhone::RemovePhone { .. } | FromPhone::TurnOff { .. }
    )),);
    // The view of a locked app holds no computer name and no setting.
    let view = rig.phone.view().await;
    assert!(view.locked);
    assert!(view.computers.is_empty());
    assert_eq!(view.settings, None);
    assert_eq!(view.link, None);
    assert!(!serde_json::to_string(&view).unwrap().contains("Desk"));
}

#[tokio::test]
async fn while_locked_no_content_reaches_the_webview_and_notices_have_no_names() {
    let rig = rig(Plan {
        lock_on: true,
        ..Plan::default()
    })
    .await;
    rig.connected_locked().await;
    assert!(rig.computer.push(Push::Event {
        seq: 1,
        name: "room://changed".to_owned(),
        payload: json!({ "name": MARKER }),
    }));
    assert!(rig.computer.push(Push::Notice {
        seq: 2,
        kind: "approval".to_owned(),
        room_name: format!("Room {MARKER}"),
        member_name: Some(format!("Agent {MARKER}")),
        count: 1,
    }));
    let notifier = rig.notifier.clone();
    until("the notification", || !notifier.shown().is_empty()).await;
    assert_eq!(rig.notifier.shown(), vec!["An approval waits".to_owned()]);
    // Each event was acknowledged, so that the credit of the computer does
    // not stop (design 6.3).
    let computer = rig.computer.clone();
    until("the Acks", || {
        computer
            .control()
            .iter()
            .filter(|frame| matches!(frame, FromPhone::Ack { .. }))
            .count()
            >= 3
    })
    .await;
    let events = rig.ui.events();
    assert!(
        events.is_empty(),
        "the webview got content while locked: {events:?}"
    );
    // The interest says "not in front" while locked: no activity comes.
    assert!(
        rig.computer
            .control()
            .iter()
            .any(|frame| matches!(frame, FromPhone::Interest { front: false, .. }))
    );
    assert!(
        !rig.computer
            .control()
            .iter()
            .any(|frame| matches!(frame, FromPhone::Interest { front: true, .. }))
    );
}

#[tokio::test]
async fn only_the_proof_unlocks_and_the_unlock_gives_one_resync() {
    let rig = rig(Plan {
        lock_on: true,
        answers: vec![
            Proof::Refused,
            Proof::Failed("no window".into()),
            Proof::Given,
        ],
        ..Plan::default()
    })
    .await;
    rig.connected_locked().await;
    assert!(!rig.phone.unlock().await);
    assert!(!rig.phone.unlock().await);
    assert!(rig.phone.is_locked());
    assert_eq!(rig.count(ui::CORE_RESYNC), 0);
    assert!(rig.phone.unlock().await);
    assert_eq!(
        rig.device.prompts(),
        vec!["Unlock AI Chatrooms".to_owned(); 3]
    );
    assert_eq!(
        rig.ui.names(),
        vec![ui::PHONE_UNLOCKED.to_owned(), ui::CORE_RESYNC.to_owned()],
        "the unlock gives exactly one core://resync"
    );
    assert_eq!(rig.ui.events()[1].1, json!({ "lost": 0 }));
    // Now the calls go.
    assert!(rig.phone.remote_call("list_rooms", json!({})).await.is_ok());
    let computer = rig.computer.clone();
    until("the interest in front", || {
        computer
            .control()
            .iter()
            .any(|frame| matches!(frame, FromPhone::Interest { front: true, .. }))
    })
    .await;
    // A lock again: no content after it.
    rig.phone.lock_now().await;
    rig.ui.clear();
    rig.computer.push(Push::Event {
        seq: 9,
        name: "room://changed".to_owned(),
        payload: json!({}),
    });
    settle().await;
    assert!(rig.ui.events().is_empty());
}

#[tokio::test]
async fn a_phone_with_no_lock_does_not_lock_and_refuses_each_risky_action() {
    let rig = rig(Plan {
        lock_on: true,
        device: DeviceLock::None,
        ..Plan::default()
    })
    .await;
    assert!(!rig.phone.is_locked(), "nothing to unlock with");
    rig.connected().await;
    let error = rig
        .phone
        .remote_call("delete_room", json!({ "roomId": "r1" }))
        .await
        .unwrap_err();
    assert_eq!(error.message, NO_DEVICE_LOCK);
    assert!(rig.calls_of("delete_room").is_empty());
    assert!(rig.device.prompts().is_empty());
    assert_eq!(
        rig.phone.set_lock(false).await.unwrap_err().message,
        NO_DEVICE_LOCK
    );
}

#[tokio::test]
async fn the_lock_goes_off_only_with_the_proof() {
    let rig = rig(Plan {
        lock_on: true,
        answers: vec![Proof::Given, Proof::Refused, Proof::Given],
        ..Plan::default()
    })
    .await;
    assert!(rig.phone.unlock().await);
    assert_eq!(
        rig.phone.set_lock(false).await.unwrap_err().message,
        NOT_CONFIRMED
    );
    assert!(rig.phone.view().await.settings.unwrap().lock);
    assert!(!rig.phone.set_lock(false).await.unwrap().lock);
    assert!(
        rig.phone.set_lock(true).await.unwrap().lock,
        "on needs no proof"
    );
    assert_eq!(rig.device.prompts().len(), 3);
}

#[tokio::test]
async fn five_minutes_in_the_background_lock_the_app() {
    let clock = aichatrooms_remote::client::testing::ManualClock::new(1_800_000_000_000);
    let rig = rig(Plan {
        lock_on: true,
        answers: vec![Proof::Given],
        clock: clock.clone(),
        ..Plan::default()
    })
    .await;
    assert!(rig.phone.unlock().await);
    rig.phone.suspended().await;
    clock.advance(Duration::from_secs(5 * 60));
    rig.phone.resumed().await;
    assert!(rig.phone.is_locked());
    assert!(rig.ui.names().contains(&ui::PHONE_LOCKED.to_owned()));
}

// ---------------------------------------------------------------------------
// The events

#[tokio::test]
async fn each_welcome_gives_one_resync_and_events_keep_their_desktop_name() {
    let rig = rig(Plan::default()).await;
    rig.connected().await;
    assert_eq!(rig.count(ui::CORE_RESYNC), 1);
    // A gap in `seq` is normal: one counter serves each connection.
    for seq in [5, 9] {
        assert!(rig.computer.push(Push::Event {
            seq,
            name: "room://changed".to_owned(),
            payload: json!({ "id": "r1", "seq": seq }),
        }));
    }
    // An event that a phone does not get is dropped.
    assert!(rig.computer.push(Push::Event {
        seq: 10,
        name: "remote://changed".to_owned(),
        payload: json!({}),
    }));
    assert!(!surface::phone_may_get("remote://changed"));
    let ui_events = rig.ui.clone();
    until("two events", || {
        ui_events
            .names()
            .iter()
            .filter(|name| *name == "room://changed")
            .count()
            == 2
    })
    .await;
    settle().await;
    let changed: Vec<Value> = rig
        .ui
        .events()
        .into_iter()
        .filter(|(name, _)| name == "room://changed")
        .map(|(_, payload)| payload)
        .collect();
    assert_eq!(
        changed,
        vec![
            json!({ "id": "r1", "seq": 5 }),
            json!({ "id": "r1", "seq": 9 })
        ]
    );
    assert!(!rig.ui.names().contains(&"remote://changed".to_owned()));
    assert_eq!(rig.count(ui::CORE_RESYNC), 1, "a gap is not a loss");
    // A new connection: one more resync.
    rig.computer.lose();
    let ui = rig.ui.clone();
    until("the second Welcome", || {
        ui.names()
            .iter()
            .filter(|name| *name == ui::CORE_RESYNC)
            .count()
            == 2
    })
    .await;
    // A restart of the app on the computer.
    rig.computer.restart("boot-2");
    let ui = rig.ui.clone();
    until("the restart", || {
        ui.names().contains(&ui::PHONE_RESTARTED.to_owned())
    })
    .await;
    assert_eq!(rig.count(ui::CORE_RESYNC), 3);
}

#[tokio::test]
async fn notices_follow_the_switches_and_skip_the_room_in_front() {
    let rig = rig(Plan::default()).await;
    rig.connected().await;
    rig.phone
        .interest(Some("r1".into()), Some("Billing".into()))
        .await
        .unwrap();
    let notice = |seq, kind: &str, room: &str| Push::Notice {
        seq,
        kind: kind.to_owned(),
        room_name: room.to_owned(),
        member_name: Some("impl".to_owned()),
        count: 1,
    };
    rig.computer.push(notice(1, "approval", "Billing"));
    rig.computer.push(notice(2, "quiet", "Other"));
    rig.computer.push(notice(3, "new_phone", "Billing"));
    let ui = rig.ui.clone();
    until("three notices to the UI", || {
        ui.names()
            .iter()
            .filter(|name| *name == ui::PHONE_NOTICE)
            .count()
            == 3
    })
    .await;
    assert_eq!(
        rig.notifier.shown(),
        vec![
            "A room is quiet".to_owned(),
            "A new phone connected to your computer. If it is not yours, remove it at the computer."
                .to_owned()
        ]
    );
}

// ---------------------------------------------------------------------------
// remote_call and the proof

#[tokio::test]
async fn a_desktop_only_command_and_a_call_over_four_mib_never_leave_the_phone() {
    let rig = rig(Plan::default()).await;
    rig.connected().await;
    let desktop_only = surface::COMMANDS
        .iter()
        .find(|rule| !surface::phone_may_call(rule.name))
        .unwrap()
        .name;
    let error = rig
        .phone
        .remote_call(desktop_only, json!({}))
        .await
        .unwrap_err();
    assert_eq!(error.message, wire::DESKTOP_ONLY);
    let big = json!({ "roomId": "r1", "draft": { "body": "a".repeat(wire::CALL_ARGS_MAX) } });
    let error = rig
        .phone
        .remote_call("post_message", big)
        .await
        .unwrap_err();
    assert_eq!(error.kind, "invalid");
    // A risky call over the limit asks nothing.
    let big = json!({ "path": "a".repeat(wire::CALL_ARGS_MAX), "trusted": true });
    assert!(rig.phone.remote_call("set_repo_trust", big).await.is_err());
    settle().await;
    assert!(rig.computer.calls().is_empty());
    assert!(rig.device.prompts().is_empty());
}

#[tokio::test]
async fn a_risky_call_leaves_the_phone_only_after_the_proof_with_its_confirmation() {
    let rig = rig(Plan {
        answers: vec![Proof::Refused, Proof::Given],
        ..Plan::default()
    })
    .await;
    rig.connected().await;
    let args = json!({ "roomId": "r1" });
    assert!(surface::needs_proof("delete_room", &args));
    let error = rig
        .phone
        .remote_call("delete_room", args.clone())
        .await
        .unwrap_err();
    assert_eq!(error.message, NOT_CONFIRMED);
    assert!(rig.calls_of("delete_room").is_empty());
    // The text of the prompt comes from the computer (the room name).
    assert!(rig.device.prompts()[0].starts_with("Delete the room \"Billing"));
    assert_eq!(
        rig.phone.remote_call("delete_room", args.clone()).await,
        Ok(Value::Null)
    );
    let sent = rig.calls_of("delete_room");
    assert_eq!(sent.len(), 1);
    let id = sent[0].request_id.clone().unwrap();
    assert_eq!(
        sent[0].confirmation,
        Some(Confirmation::for_call(&id, "delete_room", &args))
    );
    // A call that is not risky asks nothing and has no confirmation.
    let before = rig.device.prompts().len();
    rig.phone
        .remote_call("post_message", json!({ "roomId": "r1", "draft": {} }))
        .await
        .unwrap();
    assert_eq!(rig.device.prompts().len(), before);
    assert_eq!(rig.calls_of("post_message")[0].confirmation, None);
}

#[tokio::test]
async fn remove_phone_and_turn_off_need_the_proof() {
    let rig = rig(Plan {
        answers: vec![Proof::Refused, Proof::Given, Proof::Refused, Proof::Given],
        ..Plan::default()
    })
    .await;
    rig.connected().await;
    assert_eq!(
        rig.phone
            .remove_phone("abcd1234", "Old phone")
            .await
            .unwrap_err()
            .message,
        NOT_CONFIRMED
    );
    rig.phone
        .remove_phone("abcd1234", "Old phone")
        .await
        .unwrap();
    assert_eq!(
        rig.phone.turn_off().await.unwrap_err().message,
        NOT_CONFIRMED
    );
    rig.phone.turn_off().await.unwrap();
    let computer = rig.computer.clone();
    until("the two control frames", || {
        computer
            .control()
            .iter()
            .filter(|frame| {
                matches!(
                    frame,
                    FromPhone::RemovePhone { .. } | FromPhone::TurnOff { .. }
                )
            })
            .count()
            == 2
    })
    .await;
    for frame in rig.computer.control() {
        match frame {
            FromPhone::RemovePhone {
                phone,
                confirmation,
            } => assert!(confirmation.confirms_remove_phone(&phone)),
            FromPhone::TurnOff { confirmation } => assert!(confirmation.confirms_turn_off()),
            _ => {}
        }
    }
    assert_eq!(
        rig.device.prompts()[0],
        "Remove the phone \"Old phone\" from \"Desk\""
    );
    assert_eq!(
        rig.device.prompts()[2],
        "Turn off remote access on \"Desk\""
    );
}

#[tokio::test]
async fn an_answer_to_an_approval_that_never_returns_waits_and_a_restart_ends_it() {
    // The transport has no time limit for a change (design 6.4). The phone
    // waits while the connection lives; a new boot ID of the computer ends
    // the change with "It is not known if this action was done".
    let rig = rig(Plan::default()).await;
    rig.connected().await;
    let phone = rig.phone.clone();
    let answer = tokio::spawn(async move {
        phone
            .remote_call(
                "answer_approval",
                json!({ "approvalId": "a1", "answer": { "kind": "allow_once" } }),
            )
            .await
    });
    settle().await;
    assert!(!answer.is_finished(), "a change has no time limit");
    rig.computer.restart("boot-2");
    let result = tokio::time::timeout(Duration::from_secs(10), answer)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(result.unwrap_err().message, OUTCOME_UNKNOWN);
}

// ---------------------------------------------------------------------------
// The list, the key and the disk

#[tokio::test]
async fn a_pairing_writes_the_computer_and_opens_it() {
    let rig = rig(Plan {
        paired: false,
        ..Plan::default()
    })
    .await;
    assert!(rig.phone.view().await.computers.is_empty());
    let view = rig
        .phone
        .pair_begin(&rig.computer.pairing_text())
        .await
        .unwrap();
    assert_eq!(view.digits.len(), 6);
    let computer = rig.phone.pair_finish().await.unwrap();
    assert_eq!(computer.computer_name.as_deref(), Some("Desk"));
    rig.connected().await;
    let state = rig.phone.view().await;
    assert_eq!(state.computers.len(), 1);
    assert!(state.computers[0].open);
    assert!(matches!(state.link, Some(LinkState::Connected { .. })));
    // A text that is not a pairing code.
    assert_eq!(
        rig.phone.pair_begin("hello").await.unwrap_err().kind,
        "invalid"
    );
}

#[tokio::test]
async fn a_removal_tells_the_open_computer_and_empties_the_entry() {
    let rig = rig(Plan::default()).await;
    rig.connected().await;
    let removed = rig
        .phone
        .remove_computer(&hex::encode(&COMPUTER))
        .await
        .unwrap();
    assert!(removed.told_the_computer);
    assert!(rig.computer.control().contains(&FromPhone::Unpair));
    assert!(rig.phone.view().await.computers.is_empty());
    assert_eq!(
        PairedList::in_dir(rig.dir.path()).read().unwrap().current,
        None
    );
}

#[tokio::test]
async fn start_again_makes_a_new_key_and_empties_the_list() {
    let rig = rig(Plan::default()).await;
    rig.connected().await;
    let old = rig.keys.get(Entry::DeviceKey).unwrap();
    rig.phone.start_again().await.unwrap();
    let new = rig.keys.get(Entry::DeviceKey).unwrap();
    assert_ne!(old, new);
    let view = rig.phone.view().await;
    assert!(view.computers.is_empty());
    assert_eq!(view.key_problem, None);
}

#[tokio::test]
async fn a_key_that_does_not_read_says_start_again_and_start_again_fixes_it() {
    let dir = tempfile::tempdir().unwrap();
    let keys = Arc::new(MemoryStore::new());
    keys.put(Entry::DeviceKey, &[1, 2, 3]);
    let computer = StandIn::new(COMPUTER, "Desk", env!("CARGO_PKG_VERSION"));
    let phone = Phone::start(Parts {
        data_dir: dir.path().to_path_buf(),
        keys: keys.clone(),
        device: Arc::new(ScriptedDevice::new(DeviceLock::None, [])),
        notifier: Arc::new(RecordingNotifier::default()),
        ui: Arc::new(RecordingUi::default()),
        networks: Arc::new(computer),
        clock: Arc::new(SystemClock),
        app_version: env!("CARGO_PKG_VERSION").to_owned(),
        log: LogBuffer::default(),
        start_unlocked: false,
    })
    .await;
    let view = phone.view().await;
    assert!(
        view.key_problem
            .unwrap()
            .contains("Start again on this phone")
    );
    assert_eq!(
        keys.get(Entry::DeviceKey),
        Some(vec![1, 2, 3]),
        "never replaced"
    );
    phone.start_again().await.unwrap();
    assert_eq!(phone.view().await.key_problem, None);
    assert_eq!(keys.get(Entry::DeviceKey).unwrap().len(), 32);
}

#[tokio::test]
async fn no_room_content_goes_to_the_disk_of_the_phone() {
    let rig = rig(Plan {
        answers: vec![Proof::Given],
        ..Plan::default()
    })
    .await;
    rig.connected().await;
    // Reads with room content, events, notices, a risky call, settings.
    rig.phone
        .remote_call("list_rooms", json!({}))
        .await
        .unwrap();
    rig.phone
        .remote_call("read_messages", json!({ "roomId": "r1" }))
        .await
        .unwrap();
    rig.phone
        .remote_call("delete_room", json!({ "roomId": "r1" }))
        .await
        .unwrap();
    rig.phone
        .interest(Some("r1".into()), Some(format!("Billing {MARKER}")))
        .await
        .unwrap();
    rig.computer.push(Push::Event {
        seq: 1,
        name: "message://appended".to_owned(),
        payload: json!({ "body": MARKER }),
    });
    rig.computer.push(Push::Notice {
        seq: 2,
        kind: "approval".to_owned(),
        room_name: MARKER.to_owned(),
        member_name: Some(MARKER.to_owned()),
        count: 1,
    });
    rig.phone
        .apply_settings(&Patch {
            show_names: Some(true),
            ..Patch::default()
        })
        .unwrap();
    let ui = rig.ui.clone();
    until("the event", || {
        ui.names().contains(&"message://appended".to_owned())
    })
    .await;
    settle().await;
    let written = files(rig.dir.path());
    let names: Vec<&str> = written.iter().map(|(name, _)| name.as_str()).collect();
    for name in &names {
        assert!(
            [settings::FILE, aichatrooms_remote::paired::FILE].contains(name),
            "the phone wrote a file that it must not write: {name}"
        );
    }
    for (name, bytes) in &written {
        let text = String::from_utf8_lossy(bytes);
        assert!(!text.contains(MARKER), "{name} holds room content");
    }
}

#[tokio::test]
async fn the_key_file_of_a_debug_build_holds_only_the_key() {
    let dir = tempfile::tempdir().unwrap();
    let store = aichatrooms_phone::keys::app_store(dir.path());
    identity::load_or_make_device_key(&*store).unwrap();
    let written = files(dir.path());
    assert_eq!(written.len(), 1);
    assert_eq!(written[0].0, aichatrooms_phone::keys::DEV_KEY_FILE);
    assert!(store.read(Entry::FileKey).unwrap().is_none());
}

#[cfg(all(feature = "mock-computer", debug_assertions))]
#[tokio::test]
async fn the_mock_computer_answers_the_reads_and_refuses_changes() {
    let dir = tempfile::tempdir().unwrap();
    let networks = aichatrooms_phone::mock::prepare(dir.path()).unwrap();
    let ui = Arc::new(RecordingUi::default());
    let phone = Phone::start(Parts {
        data_dir: dir.path().to_path_buf(),
        keys: Arc::new(MemoryStore::new()),
        device: Arc::new(ScriptedDevice::new(DeviceLock::Set, [])),
        notifier: Arc::new(RecordingNotifier::default()),
        ui: ui.clone(),
        networks,
        clock: Arc::new(SystemClock),
        app_version: env!("CARGO_PKG_VERSION").to_owned(),
        log: LogBuffer::default(),
        start_unlocked: true,
    })
    .await;
    assert!(!phone.is_locked(), "the mock build starts unlocked");
    until("the Welcome", || {
        ui.names().contains(&ui::CORE_RESYNC.to_owned())
    })
    .await;
    let rooms = phone.remote_call("list_rooms", json!({})).await.unwrap();
    assert_eq!(rooms.as_array().unwrap().len(), 2);
    let error = phone
        .remote_call("post_message", json!({ "roomId": "r1", "draft": {} }))
        .await
        .unwrap_err();
    assert_eq!(error.message, aichatrooms_phone::mock::NO_CHANGE);
    // A second start finds the mock computer in the list and adds it once.
    aichatrooms_phone::mock::prepare(dir.path()).unwrap();
    assert_eq!(
        PairedList::in_dir(dir.path())
            .read()
            .unwrap()
            .computers
            .len(),
        1
    );
}

// ---------------------------------------------------------------------------
// Fix round 1 of the review of PR #609

/// Parts of a phone with the computer of `rig`-like tests, but with any
/// device and key store.
async fn start_with(
    dir: &Path,
    keys: Arc<dyn KeyStore>,
    device: Arc<dyn Device>,
    ui: Arc<RecordingUi>,
    computer: &StandIn,
) -> Arc<Phone> {
    Phone::start(Parts {
        data_dir: dir.to_path_buf(),
        keys,
        device,
        notifier: Arc::new(RecordingNotifier::default()),
        ui,
        networks: Arc::new(computer.clone()),
        clock: Arc::new(SystemClock),
        app_version: env!("CARGO_PKG_VERSION").to_owned(),
        log: LogBuffer::default(),
        start_unlocked: false,
    })
    .await
}

/// A computer whose answer to `command` waits until the test sends one
/// message on the sender.
fn computer_that_waits(command: &'static str) -> (StandIn, std::sync::mpsc::Sender<()>) {
    let computer = StandIn::new(COMPUTER, "Desk", env!("CARGO_PKG_VERSION"));
    let (release, wait) = std::sync::mpsc::channel::<()>();
    let wait = std::sync::Mutex::new(wait);
    let rest = computer_answers();
    computer.answer_with(Arc::new(move |call: &Call| {
        if call.command == command {
            let _ = wait.lock().unwrap().recv_timeout(Duration::from_secs(10));
        }
        rest(call)
    }));
    (computer, release)
}

async fn paired_rig_with(
    computer: StandIn,
    device: Arc<dyn Device>,
) -> (TempDir, Arc<Phone>, Arc<RecordingUi>, StandIn) {
    let dir = tempfile::tempdir().unwrap();
    let keys = Arc::new(MemoryStore::new());
    let (key, _) = identity::load_or_make_device_key(&*keys).unwrap();
    computer.pair_device(standin::public_key(&key));
    PairedList::in_dir(dir.path())
        .add(ComputerEntry {
            key: hex::encode(&COMPUTER),
            relay: Some(standin::RELAY.to_owned()),
            computer_name: Some("Desk".to_owned()),
            name: None,
            paired_at: 1,
            last_seen: None,
        })
        .unwrap();
    std::fs::write(dir.path().join(settings::FILE), r#"{"lock":false}"#).unwrap();
    let ui = Arc::new(RecordingUi::default());
    let phone = start_with(dir.path(), keys, device, ui.clone(), &computer).await;
    let seen = ui.clone();
    until("the Welcome", || {
        seen.names().contains(&ui::CORE_RESYNC.to_owned())
    })
    .await;
    (dir, phone, ui, computer)
}

/// P1-1: a read that starts before the lock and answers after it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_answer_that_comes_after_the_lock_never_reaches_the_webview() {
    let (computer, release) = computer_that_waits("read_messages");
    let device = Arc::new(ScriptedDevice::new(DeviceLock::Set, []));
    let (_dir, phone, ui, computer) = paired_rig_with(computer, device).await;
    let caller = phone.clone();
    let read = tokio::spawn(async move {
        caller
            .remote_call("read_messages", json!({ "roomId": "r1" }))
            .await
    });
    let at = computer.clone();
    until("the read at the computer", || {
        at.calls()
            .iter()
            .any(|call| call.command == "read_messages")
    })
    .await;
    phone.lock_now().await;
    ui.clear();
    release.send(()).unwrap();
    let result = tokio::time::timeout(Duration::from_secs(10), read)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(result, Err(PhoneError::unavailable(LOCKED)));
    settle().await;
    assert!(ui.events().is_empty(), "{:?}", ui.events());
}

/// P1-1: a change whose answer comes after the lock: it was sent, and its
/// answer is dropped.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_change_whose_answer_comes_after_the_lock_says_it_was_sent() {
    let (computer, release) = computer_that_waits("post_message");
    let device = Arc::new(ScriptedDevice::new(DeviceLock::Set, []));
    let (_dir, phone, _ui, computer) = paired_rig_with(computer, device).await;
    let caller = phone.clone();
    let post = tokio::spawn(async move {
        caller
            .remote_call("post_message", json!({ "roomId": "r1", "draft": {} }))
            .await
    });
    let at = computer.clone();
    until("the post at the computer", || {
        at.calls().iter().any(|call| call.command == "post_message")
    })
    .await;
    phone.lock_now().await;
    release.send(()).unwrap();
    let result = tokio::time::timeout(Duration::from_secs(10), post)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(result, Err(PhoneError::unavailable(LOCKED_AFTER_CHANGE)));
}

/// A device whose prompt waits until the test answers it.
struct WaitingDevice {
    prompts: std::sync::Mutex<Vec<String>>,
    answers: std::sync::Mutex<std::sync::mpsc::Receiver<Proof>>,
}

impl Device for WaitingDevice {
    fn confirm(&self, text: &str) -> Proof {
        self.prompts.lock().unwrap().push(text.to_owned());
        self.answers
            .lock()
            .unwrap()
            .recv_timeout(Duration::from_secs(10))
            .unwrap_or(Proof::Refused)
    }

    fn lock_state(&self) -> DeviceLock {
        DeviceLock::Set
    }
}

fn waiting_device() -> (Arc<WaitingDevice>, std::sync::mpsc::Sender<Proof>) {
    let (answer, answers) = std::sync::mpsc::channel();
    (
        Arc::new(WaitingDevice {
            prompts: std::sync::Mutex::new(Vec::new()),
            answers: std::sync::Mutex::new(answers),
        }),
        answer,
    )
}

/// P1-1: the app locks while the prompt shows: the proof that comes after
/// the lock sends nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_lock_during_the_prompt_sends_nothing() {
    let computer = StandIn::new(COMPUTER, "Desk", env!("CARGO_PKG_VERSION"));
    computer.answer_with(computer_answers());
    let (device, answer) = waiting_device();
    let (_dir, phone, _ui, computer) = paired_rig_with(computer, device.clone()).await;
    let caller = phone.clone();
    let delete = tokio::spawn(async move {
        caller
            .remote_call("delete_room", json!({ "roomId": "r1" }))
            .await
    });
    let shown = device.clone();
    until("the prompt", || !shown.prompts.lock().unwrap().is_empty()).await;
    phone.lock_now().await;
    answer.send(Proof::Given).unwrap();
    let result = tokio::time::timeout(Duration::from_secs(10), delete)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(result, Err(PhoneError::unavailable(LOCKED)));
    settle().await;
    assert!(
        !computer
            .calls()
            .iter()
            .any(|call| call.command == "delete_room"),
        "the risky call left the phone after the lock"
    );
}

/// P3-2: the open computer changes while the prompt shows: nothing goes.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_switch_of_the_computer_during_the_prompt_sends_nothing() {
    let computer = StandIn::new(COMPUTER, "Desk", env!("CARGO_PKG_VERSION"));
    computer.answer_with(computer_answers());
    let (device, answer) = waiting_device();
    let (_dir, phone, _ui, computer) = paired_rig_with(computer, device.clone()).await;
    let caller = phone.clone();
    let delete = tokio::spawn(async move {
        caller
            .remote_call("delete_room", json!({ "roomId": "r1" }))
            .await
    });
    let shown = device.clone();
    until("the prompt", || !shown.prompts.lock().unwrap().is_empty()).await;
    phone.open_from_ui(&hex::encode(&COMPUTER)).await.unwrap();
    answer.send(Proof::Given).unwrap();
    let result = tokio::time::timeout(Duration::from_secs(10), delete)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(result, Err(PhoneError::unavailable(COMPUTER_CHANGED)));
    settle().await;
    assert!(
        !computer
            .calls()
            .iter()
            .any(|call| call.command == "delete_room")
    );
}

/// P1-2 and the general rule: for each answer that the status and the
/// prompt can give, the app never stays with no way out. Either the unlock
/// works, or "Start again on this phone" works and leaves the app unlocked.
/// A status that gives an error is `Unknown` (`device::device_lock_of`), and
/// a cancelled prompt is `Refused`.
#[tokio::test]
async fn no_answer_of_the_os_leaves_the_app_with_no_way_out() {
    let statuses = [DeviceLock::Set, DeviceLock::None, DeviceLock::Unknown];
    let answers = [
        Proof::Given,
        Proof::Refused,
        Proof::NoDeviceLock,
        Proof::Failed("the prompt cannot show".into()),
    ];
    for status in statuses {
        for answer in &answers {
            let dir = tempfile::tempdir().unwrap();
            let computer = StandIn::new(COMPUTER, "Desk", env!("CARGO_PKG_VERSION"));
            let device = Arc::new(ScriptedDevice::new(status, vec![answer.clone(); 4]));
            let ui = Arc::new(RecordingUi::default());
            let keys = Arc::new(MemoryStore::new());
            let phone = start_with(dir.path(), keys, device.clone(), ui, &computer).await;
            let case = format!("{status:?} / {answer:?}");
            assert_eq!(phone.is_locked(), status != DeviceLock::None, "{case}");
            let unlocked = phone.unlock().await;
            let expected =
                matches!(answer, Proof::Given | Proof::NoDeviceLock) || status == DeviceLock::None;
            assert_eq!(unlocked, expected, "{case}");
            assert_eq!(!phone.is_locked(), expected, "{case}");
            if matches!(answer, Proof::NoDeviceLock) {
                // No screen lock: each risky action is refused. With a status
                // that says "a lock" (the cache of iOS), the prompt shows and
                // says "no lock" again; else no prompt shows.
                let before = device.prompts().len();
                assert_eq!(
                    phone.set_lock(false).await.unwrap_err().message,
                    NO_DEVICE_LOCK,
                    "{case}"
                );
                if status != DeviceLock::Set {
                    assert_eq!(device.prompts().len(), before, "{case}");
                }
            }
            if !unlocked {
                // The way out: "Start again" works while locked.
                phone.start_again().await.unwrap();
                assert!(!phone.is_locked(), "{case}");
                assert!(phone.view().await.key_problem.is_none(), "{case}");
            }
        }
    }
}

/// P1-2: the Android case. The status says "not enrolled" (Unknown), the
/// prompt says "no screen lock": the app unlocks, and the next time it comes
/// back it does not lock again.
#[tokio::test]
async fn an_android_phone_with_no_screen_lock_unlocks_and_stays_unlocked() {
    let clock = aichatrooms_remote::client::testing::ManualClock::new(1_800_000_000_000);
    let rig = rig(Plan {
        lock_on: true,
        device: DeviceLock::Unknown,
        answers: vec![Proof::NoDeviceLock],
        clock: clock.clone(),
        ..Plan::default()
    })
    .await;
    assert!(rig.phone.is_locked());
    assert!(rig.phone.unlock().await);
    assert_eq!(rig.phone.view().await.device_lock, DeviceLock::None);
    rig.phone.suspended().await;
    clock.advance(Duration::from_secs(10 * 60));
    rig.phone.resumed().await;
    assert!(!rig.phone.is_locked(), "nothing to unlock with");
    // The user sets a screen lock: the status says so, and the lock applies
    // again.
    rig.device.set_lock(DeviceLock::Set);
    rig.device.answer([Proof::Refused]);
    assert_eq!(
        rig.phone
            .remote_call("delete_room", json!({ "roomId": "r1" }))
            .await
            .unwrap_err()
            .message,
        NOT_CONFIRMED
    );
    rig.phone.suspended().await;
    clock.advance(Duration::from_secs(10 * 60));
    rig.phone.resumed().await;
    assert!(rig.phone.is_locked());
}

/// A key store whose store is lost (Android: the Keystore key is gone):
/// each read fails until "Start again" removes the store.
struct LostStore {
    inner: MemoryStore,
    lost: std::sync::atomic::AtomicBool,
}

impl KeyStore for LostStore {
    fn read(&self, entry: Entry) -> Result<Option<Vec<u8>>, StoreError> {
        if self.lost.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(StoreError::new(
                StoreFault::Refused,
                "the store key is gone",
            ));
        }
        self.inner.read(entry)
    }

    fn write(&self, entry: Entry, bytes: &[u8]) -> Result<(), StoreError> {
        if self.lost.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(StoreError::new(
                StoreFault::Refused,
                "the store key is gone",
            ));
        }
        self.inner.write(entry, bytes)
    }

    fn delete(&self, entry: Entry) -> Result<(), StoreError> {
        self.lost.store(false, std::sync::atomic::Ordering::SeqCst);
        self.inner.delete(entry)
    }

    fn name(&self) -> &'static str {
        "a lost store"
    }
}

/// P2-1: the app starts with a lost key store and offers "Start again".
#[tokio::test]
async fn a_lost_key_store_starts_the_app_and_start_again_fixes_it() {
    let dir = tempfile::tempdir().unwrap();
    let computer = StandIn::new(COMPUTER, "Desk", env!("CARGO_PKG_VERSION"));
    let keys = Arc::new(LostStore {
        inner: MemoryStore::new(),
        lost: std::sync::atomic::AtomicBool::new(true),
    });
    // Lock on, and a phone with a lock: the app starts locked.
    let device = Arc::new(ScriptedDevice::new(DeviceLock::Set, [Proof::Given]));
    let ui = Arc::new(RecordingUi::default());
    let phone = start_with(dir.path(), keys.clone(), device, ui, &computer).await;
    assert!(phone.unlock().await);
    let problem = phone.view().await.key_problem.unwrap();
    assert!(problem.contains("Start again on this phone"), "{problem}");
    assert!(problem.contains("cannot give the key"), "{problem}");
    phone.start_again().await.unwrap();
    assert_eq!(phone.view().await.key_problem, None);
    assert_eq!(keys.inner.get(Entry::DeviceKey).unwrap().len(), 32);
}

/// P2-2: the cover goes to the UI before anything else when the app goes
/// away, and the window hides its snapshots while the app lock is on.
#[tokio::test]
async fn the_cover_comes_first_and_snapshots_are_hidden_while_the_lock_is_on() {
    let clock = aichatrooms_remote::client::testing::ManualClock::new(1_800_000_000_000);
    let rig = rig(Plan {
        lock_on: true,
        answers: vec![Proof::Given, Proof::Given, Proof::Given],
        clock: clock.clone(),
        ..Plan::default()
    })
    .await;
    assert_eq!(rig.ui.hidden(), vec![true], "hidden from the start");
    assert!(rig.phone.unlock().await);
    rig.ui.clear();
    rig.phone.going_away();
    assert_eq!(
        rig.ui.events(),
        vec![(ui::PHONE_COVER.to_owned(), json!({ "cover": true }))],
        "the cover is the first and only step before the app is away"
    );
    clock.advance(Duration::from_secs(6 * 60));
    rig.phone.resumed().await;
    assert_eq!(
        rig.ui.names(),
        vec![
            ui::PHONE_COVER.to_owned(),
            ui::PHONE_LOCKED.to_owned(),
            ui::PHONE_COVER.to_owned()
        ],
        "the lock screen is there before the cover goes"
    );
    assert_eq!(rig.ui.events()[2].1, json!({ "cover": false }));
    // The lock off: no cover and no hidden snapshots.
    assert!(rig.phone.unlock().await);
    rig.phone.set_lock(false).await.unwrap();
    assert_eq!(rig.ui.hidden(), vec![true, false]);
    rig.ui.clear();
    rig.phone.going_away();
    assert!(rig.ui.events().is_empty());
    rig.phone.set_lock(true).await.unwrap();
    assert_eq!(rig.ui.hidden(), vec![true, false, true]);
}

/// P2-4: a notification centre that does not answer never stops the events.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_notification_that_waits_does_not_stop_the_events() {
    let rig = rig(Plan::default()).await;
    rig.connected().await;
    let release = rig.notifier.hold();
    rig.computer.push(Push::Notice {
        seq: 1,
        kind: "approval".to_owned(),
        room_name: "Other".to_owned(),
        member_name: None,
        count: 1,
    });
    rig.computer.push(Push::Event {
        seq: 2,
        name: "room://changed".to_owned(),
        payload: json!({ "id": "r1" }),
    });
    let ui = rig.ui.clone();
    until("the event after the notice", || {
        ui.names().contains(&"room://changed".to_owned())
    })
    .await;
    assert!(
        rig.notifier.shown().is_empty(),
        "the notification still waits"
    );
    release.send(()).unwrap();
    let notifier = rig.notifier.clone();
    until("the notification", || !notifier.shown().is_empty()).await;
    // The question about notifications comes at a moment with the user (the
    // start of an unlocked app), never in the pump.
    assert_eq!(rig.notifier.asked(), 1);
}

/// "Start again" removes each file that the phone wrote.
#[tokio::test]
async fn start_again_leaves_no_file_of_before() {
    let rig = rig(Plan::default()).await;
    rig.connected().await;
    std::fs::write(rig.dir.path().join("paired-computers.json.new"), "{}").unwrap();
    rig.phone.start_again().await.unwrap();
    let left: Vec<String> = files(rig.dir.path())
        .into_iter()
        .map(|(name, _)| name)
        .collect();
    assert!(left.is_empty(), "{left:?}");
}

/// P1-1: the app locks while the prompt text is read from the computer: no
/// prompt shows, and nothing is sent.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_lock_during_the_read_of_the_prompt_text_shows_no_prompt() {
    let (computer, release) = computer_that_waits("get_room");
    let device = Arc::new(ScriptedDevice::new(DeviceLock::Set, [Proof::Given]));
    let (_dir, phone, _ui, computer) = paired_rig_with(computer, device.clone()).await;
    let caller = phone.clone();
    let delete = tokio::spawn(async move {
        caller
            .remote_call("delete_room", json!({ "roomId": "r1" }))
            .await
    });
    let at = computer.clone();
    until("the read of the room name", || {
        at.calls().iter().any(|call| call.command == "get_room")
    })
    .await;
    phone.lock_now().await;
    release.send(()).unwrap();
    let result = tokio::time::timeout(Duration::from_secs(10), delete)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(result, Err(PhoneError::unavailable(LOCKED)));
    assert!(
        device.prompts().is_empty(),
        "a prompt with names over a locked app"
    );
    assert!(
        !computer
            .calls()
            .iter()
            .any(|call| call.command == "delete_room")
    );
}

/// P1-1: the app locks while the view waits for the state: the view holds
/// only the lock.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_lock_during_the_view_gives_the_locked_view() {
    let rig = rig(Plan::default()).await;
    rig.connected().await;
    let held = rig.phone.hold_state_for_test().await;
    let viewer = rig.phone.clone();
    let view = tokio::spawn(async move { viewer.view().await });
    settle().await;
    let locker = rig.phone.clone();
    let lock = tokio::spawn(async move { locker.lock_now().await });
    let phone = rig.phone.clone();
    until("the lock", || phone.is_locked()).await;
    drop(held);
    let view = tokio::time::timeout(Duration::from_secs(10), view)
        .await
        .unwrap()
        .unwrap();
    lock.await.unwrap();
    assert!(view.locked);
    assert!(view.computers.is_empty());
    assert_eq!(view.settings, None);
}

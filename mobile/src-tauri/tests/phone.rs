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
use aichatrooms_phone::lock::{LOCK_AFTER, LOCKED};
use aichatrooms_phone::notices::{self, RecordingNotifier};
use aichatrooms_phone::phone::{
    CAN_SCAN, COMPUTER_CHANGED, LOCKED_AFTER_CHANGE, NOT_CONFIRMED, NetworkMaker, PAIRING_STOPPED,
    PROMPT_FAILED, Parts, Phone, PhoneError, SENT_WHILE_LOCKED, STARTED_AGAIN,
};
use aichatrooms_phone::plog::LogBuffer;
use aichatrooms_phone::returns::{Back, System};
use aichatrooms_phone::scan::{Failed, LIMITS, Limits, ScanState, Scanner};
use aichatrooms_phone::settings::{self, Patch};
use aichatrooms_phone::standin::{self, Answer, StandIn};
use aichatrooms_phone::ui::{self, RecordingUi};
use aichatrooms_remote::client::testing::ManualClock;
use aichatrooms_remote::client::{
    BoxFuture, CallError, Clock, Connection, Ending, EndpointError, Network, OUTCOME_UNKNOWN,
    PairingEndpoint, Route, SystemClock,
};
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
    assert_eq!(rig.phone.remove_phone("abcd").await, Err(locked.clone()));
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

/// Phone issue 4.1: the UI shows the button of the camera only when the
/// view says that this build can scan (Android and iOS, issue #613), also
/// while locked.
#[tokio::test]
async fn the_view_gives_the_camera_and_the_short_key_of_this_phone() {
    assert_eq!(
        CAN_SCAN,
        cfg!(any(target_os = "android", target_os = "ios"))
    );
    for lock_on in [false, true] {
        let rig = rig(Plan {
            lock_on,
            ..Plan::default()
        })
        .await;
        let view = serde_json::to_value(rig.phone.view().await).unwrap();
        assert_eq!(view["locked"], json!(lock_on));
        assert_eq!(view["canScan"], json!(CAN_SCAN));
        // The short key of this phone shows only while the app is unlocked.
        if lock_on {
            assert_eq!(view["shortKey"], Value::Null);
        } else {
            let short = view["shortKey"].as_str().unwrap();
            assert_eq!(short.len(), 8);
            assert!(
                short
                    .chars()
                    .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
            );
        }
    }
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
        room_id: Some("r1".to_owned()),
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
    // The UI says its room; a lock ends that interest: the frame after the
    // lock names no room (so an unlock cannot say the old room again).
    rig.phone
        .interest(Some("r1".into()), Some("Billing".into()))
        .await
        .unwrap();
    until("the interest in the room", || {
        computer.control().iter().any(|frame| {
            matches!(frame, FromPhone::Interest { room: Some(room), front: true } if room == "r1")
        })
    })
    .await;
    // A lock again: no content after it.
    rig.phone.lock_now().await;
    until("the interest with no room", || {
        matches!(
            computer
                .control()
                .iter()
                .rev()
                .find(|frame| matches!(frame, FromPhone::Interest { .. })),
            Some(FromPhone::Interest {
                room: None,
                front: false
            })
        )
    })
    .await;
    rig.ui.clear();
    rig.computer.push(Push::Event {
        seq: 9,
        name: "room://changed".to_owned(),
        payload: json!({}),
    });
    settle().await;
    assert!(rig.ui.events().is_empty());
}

/// A phone with no screen lock: the app does not lock at the start, and each
/// risky action shows the prompt (the status decides nothing), whose fresh
/// answer "no screen lock" refuses it.
#[tokio::test]
async fn a_phone_with_no_lock_does_not_lock_at_the_start_and_refuses_each_risky_action() {
    let rig = rig(Plan {
        lock_on: true,
        device: DeviceLock::None,
        answers: vec![Proof::NoDeviceLock, Proof::NoDeviceLock],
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
    assert_eq!(
        rig.phone.set_lock(false).await.unwrap_err().message,
        NO_DEVICE_LOCK
    );
    assert_eq!(rig.device.prompts().len(), 2, "each one asked the OS");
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

/// The last interest frame that the computer got.
fn last_interest(computer: &StandIn) -> Option<(Option<String>, bool)> {
    computer
        .control()
        .iter()
        .rev()
        .find_map(|frame| match frame {
            FromPhone::Interest { room, front } => Some((room.clone(), *front)),
            _ => None,
        })
}

#[tokio::test]
async fn the_background_ends_the_interest_in_the_room_and_the_front_says_it_again() {
    let rig = rig(Plan::default()).await;
    rig.connected().await;
    rig.phone
        .interest(Some("r1".into()), Some("Billing".into()))
        .await
        .unwrap();
    let computer = rig.computer.clone();
    until("the room in front", || {
        last_interest(&computer) == Some((Some("r1".to_owned()), true))
    })
    .await;
    rig.phone.suspended().await;
    until("not in front", || {
        last_interest(&computer) == Some((Some("r1".to_owned()), false))
    })
    .await;
    rig.phone.resumed().await;
    until("in front again", || {
        last_interest(&computer) == Some((Some("r1".to_owned()), true))
    })
    .await;
}

#[tokio::test]
async fn the_lock_after_the_time_in_the_background_forgets_the_room() {
    let clock = aichatrooms_remote::client::testing::ManualClock::new(1_800_000_000_000);
    let rig = rig(Plan {
        lock_on: true,
        answers: vec![Proof::Given],
        clock: clock.clone(),
        ..Plan::default()
    })
    .await;
    assert!(rig.phone.unlock().await);
    rig.connected().await;
    rig.phone
        .interest(Some("r1".into()), Some("Billing".into()))
        .await
        .unwrap();
    let computer = rig.computer.clone();
    until("the room in front", || {
        last_interest(&computer) == Some((Some("r1".to_owned()), true))
    })
    .await;
    rig.phone.suspended().await;
    clock.advance(Duration::from_secs(5 * 60));
    rig.phone.resumed().await;
    assert!(rig.phone.is_locked());
    until("no room after the lock", || {
        last_interest(&computer) == Some((None, false))
    })
    .await;
}

#[tokio::test]
async fn an_open_of_a_computer_starts_with_no_room() {
    let rig = rig(Plan::default()).await;
    rig.connected().await;
    rig.phone
        .interest(Some("r1".into()), Some("Billing".into()))
        .await
        .unwrap();
    let computer = rig.computer.clone();
    until("the room in front", || {
        last_interest(&computer) == Some((Some("r1".to_owned()), true))
    })
    .await;
    rig.phone
        .open_from_ui(&hex::encode(&COMPUTER))
        .await
        .unwrap();
    until("no room on the new link", || {
        last_interest(&computer) == Some((None, true))
    })
    .await;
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
    let notice = |seq, kind: &str, id: Option<&str>, room: &str| Push::Notice {
        seq,
        kind: kind.to_owned(),
        room_id: id.map(str::to_owned),
        room_name: room.to_owned(),
        member_name: Some("impl".to_owned()),
        count: 1,
    };
    rig.computer
        .push(notice(1, "approval", Some("r1"), "Billing"));
    rig.computer.push(notice(2, "quiet", Some("r2"), "Other"));
    rig.computer.push(notice(3, "new_phone", None, "Billing"));
    // Issue #599: another room with the same name is not the room in front.
    rig.computer
        .push(notice(4, "agent_error", Some("r3"), "Billing"));
    let ui = rig.ui.clone();
    until("four notices to the UI", || {
        ui.names()
            .iter()
            .filter(|name| *name == ui::PHONE_NOTICE)
            .count()
            == 4
    })
    .await;
    // Each notification shows from its own blocking task, so they can
    // come in any order, and after the events of the UI.
    let notifier = rig.notifier.clone();
    until("three notifications", || notifier.shown().len() == 3).await;
    let mut shown = rig.notifier.shown();
    shown.sort();
    assert_eq!(
        shown,
        vec![
            "A new phone connected to your computer. If it is not yours, remove it at the computer."
                .to_owned(),
            "A room is quiet".to_owned(),
            "An agent stopped with an error".to_owned(),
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
async fn a_risky_call_with_no_connection_asks_nothing_and_says_not_connected() {
    // Design 12 (review of PR #635, P3-a): in the short delay before the UI
    // turns its controls off, a risky call must not show the prompt of the
    // OS: the client would refuse it after the proof anyway.
    let rig = rig(Plan {
        answers: vec![Proof::Given; 4],
        ..Plan::default()
    })
    .await;
    rig.connected().await;
    rig.computer.set_online(false);
    rig.computer.lose();
    let mut down = false;
    for _ in 0..2000 {
        if !matches!(
            rig.phone.view().await.link,
            Some(LinkState::Connected { .. })
        ) {
            down = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert!(down, "the link did not go down");
    let not_connected = CallError::NotConnected.message();
    let trust = json!({ "path": "/work/app", "trusted": true });
    assert!(surface::needs_proof("set_repo_trust", &trust));
    for (command, args) in [
        ("set_repo_trust", trust),
        ("delete_room", json!({ "roomId": "r1" })),
    ] {
        let error = rig.phone.remote_call(command, args).await.unwrap_err();
        assert_eq!(error.message, not_connected, "{command}");
    }
    assert_eq!(
        rig.phone
            .remove_phone("abcd1234")
            .await
            .unwrap_err()
            .message,
        not_connected
    );
    assert_eq!(
        rig.phone.turn_off().await.unwrap_err().message,
        not_connected
    );
    assert!(rig.device.prompts().is_empty(), "no prompt of the OS");
    assert!(rig.computer.calls().is_empty());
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
            .remove_phone("abcd1234")
            .await
            .unwrap_err()
            .message,
        NOT_CONFIRMED
    );
    rig.phone.remove_phone("abcd1234").await.unwrap();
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
        "Remove the phone with the short key \"abcd1234\" from \"Desk\""
    );
    assert_eq!(
        rig.device.prompts()[2],
        "Turn off remote access on \"Desk\""
    );
}

/// Design 16.1 (issue 5.1): the webview gives no text of the prompt of
/// "Remove another phone". The prompt names the short key that the phone
/// sends; another text gets no prompt and sends nothing.
#[tokio::test]
async fn the_prompt_of_a_removal_holds_only_the_key_that_the_phone_sends() {
    let rig = rig(Plan {
        answers: vec![Proof::Given],
        ..Plan::default()
    })
    .await;
    rig.connected().await;
    for text in [
        "Old phone",
        "abcd123",
        "abcd12345",
        "abcd\u{202e}1234",
        "abcd 1234",
        "abcd123g",
        "\"abcd1234\"",
    ] {
        assert_eq!(
            rig.phone.remove_phone(text).await.unwrap_err().message,
            aichatrooms_phone::phone::NOT_A_SHORT_KEY,
            "{text:?}"
        );
    }
    assert!(rig.device.prompts().is_empty(), "no prompt for a text");
    rig.phone.remove_phone("ABCD1234").await.unwrap();
    assert_eq!(
        rig.device.prompts(),
        vec!["Remove the phone with the short key \"abcd1234\" from \"Desk\"".to_owned()]
    );
    let computer = rig.computer.clone();
    until("the removal", || {
        computer
            .control()
            .iter()
            .any(|frame| matches!(frame, FromPhone::RemovePhone { .. }))
    })
    .await;
    let sent: Vec<String> = rig
        .computer
        .control()
        .into_iter()
        .filter_map(|frame| match frame {
            FromPhone::RemovePhone {
                phone,
                confirmation,
            } => {
                assert!(confirmation.confirms_remove_phone(&phone));
                Some(phone)
            }
            _ => None,
        })
        .collect();
    assert_eq!(sent, ["abcd1234"]);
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
        room_id: Some("r9".to_owned()),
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
    start_parts(
        dir,
        keys,
        device,
        ui,
        Arc::new(RecordingNotifier::default()),
        Arc::new(computer.clone()),
        Arc::new(SystemClock),
    )
    .await
}

async fn start_parts(
    dir: &Path,
    keys: Arc<dyn KeyStore>,
    device: Arc<dyn Device>,
    ui: Arc<RecordingUi>,
    notifier: Arc<RecordingNotifier>,
    networks: Arc<dyn NetworkMaker>,
    clock: Arc<dyn Clock>,
) -> Arc<Phone> {
    Phone::start(Parts {
        data_dir: dir.to_path_buf(),
        keys,
        device,
        notifier,
        ui,
        networks,
        clock,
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
    assert_eq!(
        result,
        Err(PhoneError::new(SENT_WHILE_LOCKED, LOCKED_AFTER_CHANGE))
    );
    assert_ne!(SENT_WHILE_LOCKED, "unavailable", "its own kind: no retry");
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

/// A device whose status stays at its first value for ever, as the iOS
/// plugin does (tauri-plugin-biometric 2.5.0 reads it once, when it loads),
/// while its prompt asks the OS fresh each time.
struct FirstStatusDevice {
    first: DeviceLock,
    inner: ScriptedDevice,
}

impl Device for FirstStatusDevice {
    fn confirm(&self, text: &str) -> Proof {
        self.inner.confirm(text)
    }

    fn lock_state(&self) -> DeviceLock {
        self.first
    }
}

/// P1-2, V2-P1-1, V3-P1-1 and the general rule: for each status and each
/// answer of the prompt, the app never stays with no way out, and it fails
/// closed. Either the unlock works, or "Start again on this phone" works and
/// leaves the app unlocked. Then the screen lock of the phone changes. After
/// it, the app locks again after 5 minutes away (the lock setting is on),
/// and a risky action shows the prompt: no status decides after the start,
/// also not a status that stays at its first value for ever (the iOS
/// plugin), and an answer of an earlier prompt changes nothing. A status
/// that gives an error is `Unknown` (`device::device_lock_of`), and a
/// cancelled prompt is `Refused`.
#[tokio::test]
async fn no_answer_of_the_os_leaves_the_app_with_no_way_out_and_each_fails_closed() {
    let statuses = [DeviceLock::Set, DeviceLock::None, DeviceLock::Unknown];
    let answers = [
        Proof::Given,
        Proof::Refused,
        Proof::NoDeviceLock,
        Proof::Failed("the prompt cannot show".into()),
    ];
    for stale in [false, true] {
        for status in statuses {
            for answer in &answers {
                let dir = tempfile::tempdir().unwrap();
                let computer = StandIn::new(COMPUTER, "Desk", env!("CARGO_PKG_VERSION"));
                let scripted = Arc::new(ScriptedDevice::new(status, vec![answer.clone(); 4]));
                let first = Arc::new(FirstStatusDevice {
                    first: status,
                    inner: ScriptedDevice::new(status, vec![answer.clone(); 4]),
                });
                let device: Arc<dyn Device> = if stale {
                    first.clone()
                } else {
                    scripted.clone()
                };
                let prompts = || {
                    if stale {
                        first.inner.prompts().len()
                    } else {
                        scripted.prompts().len()
                    }
                };
                let clock = ManualClock::new(1_800_000_000_000);
                let phone = start_parts(
                    dir.path(),
                    Arc::new(MemoryStore::new()),
                    device,
                    Arc::new(RecordingUi::default()),
                    Arc::new(RecordingNotifier::default()),
                    Arc::new(computer.clone()),
                    clock.clone(),
                )
                .await;
                let case = format!("stale status {stale}: {status:?} / {answer:?}");
                // The start: the status decides (it is fresh then).
                let has_lock = status != DeviceLock::None;
                assert_eq!(phone.is_locked(), has_lock, "{case}");
                let unlocked = phone.unlock().await;
                let expected = matches!(answer, Proof::Given | Proof::NoDeviceLock) || !has_lock;
                assert_eq!(unlocked, expected, "{case}");
                assert_eq!(!phone.is_locked(), expected, "{case}");
                if !unlocked {
                    // The way out: "Start again" works while locked.
                    phone.start_again().await.unwrap();
                    assert!(!phone.is_locked(), "{case}");
                    assert!(phone.view().await.key_problem.is_none(), "{case}");
                }
                // The user changes the screen lock. The stale status does
                // not see it; the other one does.
                let changed = if has_lock {
                    DeviceLock::None
                } else {
                    DeviceLock::Set
                };
                scripted.set_lock(changed);
                first.inner.set_lock(changed);
                // Fails closed: each return after the time away locks.
                phone.suspended().await;
                clock.advance(Duration::from_secs(6 * 60));
                phone.resumed().await;
                assert!(phone.is_locked(), "{case}: after 6 minutes away");
                if !phone.unlock().await {
                    phone.start_again().await.unwrap();
                }
                assert!(!phone.is_locked(), "{case}");
                // A risky action: always the prompt; its fresh answer decides.
                let before = prompts();
                let result = phone.set_lock(false).await.map(|_| ());
                assert_eq!(prompts(), before + 1, "{case}: one prompt");
                let want = match answer {
                    Proof::Given => Ok(()),
                    Proof::Refused => Err(NOT_CONFIRMED),
                    Proof::NoDeviceLock => Err(NO_DEVICE_LOCK),
                    Proof::Failed(_) => Err(PROMPT_FAILED),
                };
                assert_eq!(
                    result.map_err(|e| e.message),
                    want.map_err(str::to_owned),
                    "{case}"
                );
            }
        }
    }
}

/// V3-P1-1: an iPhone with no passcode at the start. Its status says "no
/// lock" for ever (the iOS plugin reads it once). The user sets a passcode,
/// so the prompt now gives the proof. The app locks after the time away,
/// and a risky action shows the prompt and goes.
#[tokio::test]
async fn an_iphone_that_gets_a_passcode_later_locks_and_asks() {
    let dir = tempfile::tempdir().unwrap();
    let computer = StandIn::new(COMPUTER, "Desk", env!("CARGO_PKG_VERSION"));
    computer.answer_with(computer_answers());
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
    let device = Arc::new(FirstStatusDevice {
        first: DeviceLock::None,
        inner: ScriptedDevice::new(DeviceLock::None, []),
    });
    let clock = ManualClock::new(1_800_000_000_000);
    let ui = Arc::new(RecordingUi::default());
    let phone = start_parts(
        dir.path(),
        keys,
        device.clone(),
        ui.clone(),
        Arc::new(RecordingNotifier::default()),
        Arc::new(computer.clone()),
        clock.clone(),
    )
    .await;
    assert!(!phone.is_locked(), "no passcode at the start");
    // The user sets a passcode.
    device.inner.answer([Proof::Given, Proof::Given]);
    phone.suspended().await;
    clock.advance(Duration::from_secs(10 * 60));
    phone.resumed().await;
    assert!(phone.is_locked(), "the stale status does not keep it open");
    assert!(phone.unlock().await);
    let seen = ui.clone();
    until("the resync", || {
        seen.names().contains(&ui::CORE_RESYNC.to_owned())
    })
    .await;
    let at = computer.clone();
    until("the connection", || at.dials() > 0).await;
    phone
        .remote_call("delete_room", json!({ "roomId": "r1" }))
        .await
        .unwrap();
    assert_eq!(
        device.inner.prompts().len(),
        2,
        "the unlock and the risky action"
    );
    assert!(
        computer
            .calls()
            .iter()
            .any(|call| call.command == "delete_room")
    );
}

/// V2-P1-1: an Android phone with a PIN and no fingerprint. Its status says
/// "not enrolled" (`Unknown`). One prompt said "no screen lock", then the
/// user set a PIN. The app locks after the time away, and a risky action
/// shows the prompt (the probe of the review).
#[tokio::test]
async fn a_pin_set_after_the_answer_no_screen_lock_locks_and_asks() {
    let clock = ManualClock::new(1_800_000_000_000);
    let rig = rig(Plan {
        lock_on: true,
        device: DeviceLock::Unknown,
        answers: vec![Proof::NoDeviceLock],
        clock: clock.clone(),
        ..Plan::default()
    })
    .await;
    assert!(rig.phone.is_locked());
    assert!(
        rig.phone.unlock().await,
        "no screen lock: the answer unlocks"
    );
    assert_eq!(
        rig.phone.view().await.device_lock,
        DeviceLock::None,
        "the fresh answer is the hint of the view, and decides nothing more"
    );
    // The user sets a PIN; the status still says "not enrolled".
    rig.device.answer([Proof::Given, Proof::Given]);
    rig.phone.suspended().await;
    clock.advance(Duration::from_secs(30 * 60));
    rig.phone.resumed().await;
    assert!(rig.phone.is_locked(), "30 minutes away: locked");
    assert!(rig.phone.unlock().await);
    rig.connected().await;
    let before = rig.device.prompts().len();
    rig.phone
        .remote_call("delete_room", json!({ "roomId": "r1" }))
        .await
        .unwrap();
    assert_eq!(rig.device.prompts().len(), before + 1, "one prompt");
    assert_eq!(rig.calls_of("delete_room").len(), 1);
}

/// P1-2: an Android phone with no screen lock at all. Each return after 5
/// minutes locks (one tap: the prompt says "no screen lock" at once), and
/// each risky action shows the prompt, which refuses it.
#[tokio::test]
async fn an_android_phone_with_no_screen_lock_unlocks_with_one_tap_each_time() {
    let clock = ManualClock::new(1_800_000_000_000);
    let rig = rig(Plan {
        lock_on: true,
        device: DeviceLock::Unknown,
        answers: vec![Proof::NoDeviceLock; 3],
        clock: clock.clone(),
        ..Plan::default()
    })
    .await;
    assert!(rig.phone.unlock().await);
    rig.phone.suspended().await;
    clock.advance(Duration::from_secs(10 * 60));
    rig.phone.resumed().await;
    assert!(rig.phone.is_locked(), "the status is not known: it locks");
    assert!(rig.phone.unlock().await, "one tap");
    rig.connected().await;
    assert_eq!(
        rig.phone
            .remote_call("delete_room", json!({ "roomId": "r1" }))
            .await
            .unwrap_err()
            .message,
        NO_DEVICE_LOCK
    );
    assert_eq!(rig.device.prompts().len(), 3);
    assert!(rig.calls_of("delete_room").is_empty());
}

/// A phone whose status said "no lock" at the start, and that gets a screen
/// lock later: the next return after 5 minutes asks the status again and
/// locks.
#[tokio::test]
async fn a_phone_that_gets_a_screen_lock_later_locks_after_the_time_away() {
    let clock = ManualClock::new(1_800_000_000_000);
    let rig = rig(Plan {
        lock_on: true,
        device: DeviceLock::None,
        clock: clock.clone(),
        ..Plan::default()
    })
    .await;
    assert!(!rig.phone.is_locked());
    rig.device.set_lock(DeviceLock::Set);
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
    assert_eq!(
        rig.ui.hidden(),
        vec![true, true],
        "set again at each return: Android can make the window again"
    );
    assert!(rig.phone.unlock().await);
    rig.phone.set_lock(false).await.unwrap();
    assert_eq!(rig.ui.hidden(), vec![true, true, false]);
    rig.ui.clear();
    rig.phone.going_away();
    assert!(rig.ui.events().is_empty());
    rig.phone.set_lock(true).await.unwrap();
    assert_eq!(rig.ui.hidden(), vec![true, true, false, true]);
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
        room_id: Some("r2".to_owned()),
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

// ---------------------------------------------------------------------------
// Fix round 2 of the review of PR #609

/// V2-P2-1: "Start again" while locked. Before the unlock, the webview loads
/// again and the notifications go; only then the app unlocks and the new
/// page gets `phone://unlocked` and one `core://resync`.
#[tokio::test]
async fn start_again_reloads_the_webview_and_removes_the_notifications_before_the_unlock() {
    let dir = tempfile::tempdir().unwrap();
    let computer = StandIn::new(COMPUTER, "Desk", env!("CARGO_PKG_VERSION"));
    let ui = Arc::new(RecordingUi::default());
    let notifier = Arc::new(RecordingNotifier::with_journal(ui.clone()));
    let phone = start_parts(
        dir.path(),
        Arc::new(MemoryStore::new()),
        Arc::new(ScriptedDevice::new(DeviceLock::Set, [])),
        ui.clone(),
        notifier.clone(),
        Arc::new(computer.clone()),
        Arc::new(SystemClock),
    )
    .await;
    assert!(phone.is_locked());
    ui.clear();
    phone.start_again().await.unwrap();
    assert!(!phone.is_locked());
    assert_eq!(notifier.removed(), 1);
    let names = ui.names();
    assert_eq!(
        names.get(..4).unwrap_or_default(),
        [
            ui::RELOAD_STEP.to_owned(),
            notices::REMOVE_ALL_STEP.to_owned(),
            ui::PHONE_UNLOCKED.to_owned(),
            ui::CORE_RESYNC.to_owned(),
        ],
        "{names:?}"
    );
}

/// V2-P2-1: a read that started before "Start again" gives no result after
/// it, also when the app was not locked.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn start_again_drops_each_pending_answer() {
    let (computer, release) = computer_that_waits("read_messages");
    let device = Arc::new(ScriptedDevice::new(DeviceLock::Set, []));
    let (_dir, phone, _ui, computer) = paired_rig_with(computer, device).await;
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
    // "Start again" runs while the read waits at the computer (a send of
    // the answer before it ran would be a true answer of before).
    phone.start_again().await.unwrap();
    let _ = release.send(());
    let result = tokio::time::timeout(Duration::from_secs(10), read)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(result.unwrap_err().kind, STARTED_AGAIN, "a true answer");
}

/// P3: a "back in front" that runs after a newer "going away" changes
/// nothing: no late "cover off" after the new "cover on", and the time away
/// of before stays, so the next return locks.
#[tokio::test]
async fn a_late_return_after_a_newer_going_away_changes_nothing() {
    let clock = ManualClock::new(1_800_000_000_000);
    let rig = rig(Plan {
        lock_on: true,
        answers: vec![Proof::Given],
        clock: clock.clone(),
        ..Plan::default()
    })
    .await;
    assert!(rig.phone.unlock().await);
    rig.phone.going_away();
    clock.advance(Duration::from_secs(30 * 60));
    // Focused(true) takes its mark, then the user leaves again before its
    // task runs.
    let mark = rig.phone.coming_back();
    rig.ui.clear();
    rig.phone.going_away();
    rig.phone.resumed_from(mark).await;
    assert_eq!(
        rig.ui.events(),
        vec![(ui::PHONE_COVER.to_owned(), json!({ "cover": true }))],
        "no cover off after the newer cover on"
    );
    assert!(!rig.phone.is_locked());
    clock.advance(Duration::from_secs(60));
    rig.phone.resumed().await;
    assert!(
        rig.phone.is_locked(),
        "31 minutes since the first going away: locked"
    );
    assert_eq!(rig.ui.events().last().unwrap().1, json!({ "cover": false }));
}

/// A rig with the app lock on, unlocked, and its clock.
async fn camera_rig() -> (Rig, Arc<ManualClock>) {
    let clock = ManualClock::new(1_800_000_000_000);
    let rig = rig(Plan {
        lock_on: true,
        answers: vec![Proof::Given],
        clock: clock.clone(),
        ..Plan::default()
    })
    .await;
    assert!(rig.phone.unlock().await);
    rig.ui.clear();
    (rig, clock)
}

/// Verify round 3 of PR #643, P0: the answer to the camera question
/// applies the return rule of the lock. A long time away locks at the
/// answer, and the return event after it keeps the lock.
#[tokio::test]
async fn the_answer_after_a_long_time_away_locks_before_the_return() {
    let (rig, clock) = camera_rig().await;
    let mark = rig.phone.coming_back();
    rig.phone.going_away();
    clock.advance(Duration::from_secs(60 * 60));
    assert!(rig.phone.sheet_answered(mark));
    assert!(rig.phone.is_locked(), "an hour away locks at the answer");
    assert_eq!(
        rig.ui.names()[1..],
        [ui::PHONE_LOCKED.to_owned(), ui::PHONE_COVER.to_owned()],
        "the lock screen is there before the cover goes"
    );
    let back = rig.phone.coming_back();
    rig.phone.resumed_from(back).await;
    assert!(rig.phone.is_locked(), "the return keeps the lock");
}

/// The return event first, then the answer: the return locks, and the
/// answer changes nothing.
#[tokio::test]
async fn the_answer_after_the_return_keeps_the_lock() {
    let (rig, clock) = camera_rig().await;
    let mark = rig.phone.coming_back();
    rig.phone.going_away();
    clock.advance(Duration::from_secs(60 * 60));
    let back = rig.phone.coming_back();
    rig.phone.resumed_from(back).await;
    assert!(rig.phone.is_locked());
    rig.phone.sheet_answered(mark);
    assert!(rig.phone.is_locked(), "the answer does not unlock");
}

/// A normal camera question takes seconds: no lock, and the cover goes with
/// no return event. A later trip to the background counts from its own
/// "going away": a long one locks.
#[tokio::test]
async fn a_short_question_takes_the_cover_off_and_a_later_trip_still_locks() {
    let (rig, clock) = camera_rig().await;
    let mark = rig.phone.coming_back();
    assert!(!rig.phone.sheet_answered(mark), "no question came");
    rig.phone.going_away();
    clock.advance(Duration::from_secs(5));
    assert!(rig.phone.sheet_answered(mark));
    assert!(!rig.phone.is_locked(), "five seconds do not lock");
    assert_eq!(
        rig.ui.events().last().unwrap(),
        &(ui::PHONE_COVER.to_owned(), json!({ "cover": false })),
        "the cover goes with no return event"
    );
    rig.phone.suspended().await;
    clock.advance(Duration::from_secs(6 * 60));
    rig.phone.resumed().await;
    assert!(rig.phone.is_locked(), "six minutes away lock");
}

/// The time away counts from the "going away" of the question, also when
/// no other event came before the answer. A second "going away" during the
/// question makes the answer change nothing, and the time away stays for
/// the return.
#[tokio::test]
async fn the_time_away_counts_from_the_question() {
    let (rig, clock) = camera_rig().await;
    let mark = rig.phone.coming_back();
    rig.phone.going_away();
    clock.advance(Duration::from_secs(2 * 60));
    clock.advance(Duration::from_secs(4 * 60));
    assert!(rig.phone.sheet_answered(mark));
    assert!(rig.phone.is_locked(), "six minutes since the question lock");

    let (rig, clock) = camera_rig().await;
    let mark = rig.phone.coming_back();
    rig.phone.going_away();
    rig.phone.going_away();
    clock.advance(Duration::from_secs(10 * 60));
    assert!(!rig.phone.sheet_answered(mark));
    assert!(!rig.phone.is_locked(), "the answer decides nothing here");
    rig.phone.resumed().await;
    assert!(rig.phone.is_locked(), "the return locks");
}

/// Issue 5.1: the lock rule also applies when the wall clock of the phone
/// changes during the time away.
#[tokio::test]
async fn the_time_away_also_counts_when_the_wall_clock_changes() {
    // Ten minutes away, and the wall clock goes back by nine.
    let (rig, clock) = camera_rig().await;
    rig.phone.suspended().await;
    clock.advance(Duration::from_secs(10 * 60));
    clock.shift_wall(-9 * 60_000);
    rig.phone.resumed().await;
    assert!(rig.phone.is_locked(), "ten minutes on the boot clock");

    // The phone sleeps for six minutes, and the wall clock goes back by five
    // and a half: the monotonic clock of Rust stood still, the boot clock
    // went on.
    let (rig, clock) = camera_rig().await;
    rig.phone.suspended().await;
    clock.suspend(Duration::from_secs(6 * 60));
    clock.shift_wall(-330_000);
    rig.phone.resumed().await;
    assert!(
        rig.phone.is_locked(),
        "six minutes of sleep on the boot clock"
    );

    // The second check: only the wall clock goes on by six minutes.
    let (rig, clock) = camera_rig().await;
    rig.phone.suspended().await;
    clock.shift_wall(6 * 60_000);
    rig.phone.resumed().await;
    assert!(rig.phone.is_locked(), "six minutes on the wall clock");

    // Two minutes of sleep: no lock.
    let (rig, clock) = camera_rig().await;
    rig.phone.suspended().await;
    clock.suspend(Duration::from_secs(2 * 60));
    rig.phone.resumed().await;
    assert!(!rig.phone.is_locked(), "two minutes of sleep");

    // One minute away with a small step of the network time: no lock.
    let (rig, clock) = camera_rig().await;
    rig.phone.suspended().await;
    clock.advance(Duration::from_secs(60));
    clock.shift_wall(-5_000);
    rig.phone.resumed().await;
    assert!(!rig.phone.is_locked());
}

/// Design 19.4 (issue 5.1): the phone never logs a message body, the
/// arguments of a call, a secret or a QR text, at any level.
#[tokio::test]
async fn no_log_line_of_the_phone_holds_content_arguments_or_the_pairing_text() {
    use tracing_subscriber::layer::SubscriberExt;
    // With one dispatcher only, `tracing-core` caches the interest of a call
    // site from the thread that reaches it first: often a thread of another
    // test with no subscriber, so the call site would never log. A second
    // dispatcher for the life of the process makes it ask each dispatcher
    // (the same rule as `logging::capture` of the desktop crate).
    static KEEPER: std::sync::OnceLock<tracing::Dispatch> = std::sync::OnceLock::new();
    KEEPER.get_or_init(|| tracing::Dispatch::new(tracing::subscriber::NoSubscriber::default()));
    let buffer = LogBuffer::default();
    let _logs =
        tracing::subscriber::set_default(tracing_subscriber::registry().with(buffer.layer()));
    tracing::callsite::rebuild_interest_cache();
    let rig = rig(Plan {
        paired: false,
        answers: vec![Proof::Given],
        ..Plan::default()
    })
    .await;
    let text = rig.computer.pairing_text();
    let secret = hex::encode(
        &aichatrooms_remote::pairing::PairingText::parse(&text)
            .unwrap()
            .secret,
    );
    rig.phone.pair_begin(&text).await.unwrap();
    rig.phone.pair_finish().await.unwrap();
    rig.connected().await;
    rig.phone
        .remote_call("read_messages", json!({ "roomId": "r1" }))
        .await
        .unwrap();
    rig.phone
        .remote_call(
            "post_message",
            json!({
                "roomId": "r1",
                "draft": { "to": ["a"], "body": format!("typed {MARKER}"), "kind": null, "replyTo": null, "urgent": false },
            }),
        )
        .await
        .unwrap();
    rig.phone
        .remote_call("delete_room", json!({ "roomId": format!("r-{MARKER}") }))
        .await
        .unwrap();
    rig.computer.push(Push::Event {
        seq: 1,
        name: "message://appended".to_owned(),
        payload: json!({ "body": MARKER }),
    });
    let ui = rig.ui.clone();
    until("the event", || {
        ui.names().contains(&"message://appended".to_owned())
    })
    .await;
    settle().await;
    let lines = buffer.lines();
    assert!(
        lines.iter().any(|line| line.contains("aichatrooms_phone")),
        "the capture saw lines of the phone: {lines:?}"
    );
    for line in &lines {
        assert!(!line.contains(MARKER), "a line holds content: {line}");
        assert!(!line.contains(&secret), "a line holds the secret: {line}");
        assert!(
            !line.contains(&text),
            "a line holds the pairing text: {line}"
        );
    }
}

/// What the test camera does in a step of the scan.
#[derive(Clone, Copy)]
enum Step {
    Nothing,
    /// A "going away", then this time on the clock.
    GoAway(Duration),
    /// Two "going away" events, then this time on the clock.
    GoAwayTwice(Duration),
    /// The app locks.
    Lock,
    /// After this time, iOS sends "did become active" (in a task).
    ActiveLater(Duration),
}

/// The permission of the test camera: the state before the request, the
/// answer of the request and the state after it (`None`: an error).
#[derive(Clone, Copy)]
struct Access {
    before: &'static str,
    answer: Option<&'static str>,
    after: Option<&'static str>,
}

/// Given before: no request, no question.
const DECIDED: Access = Access {
    before: "granted",
    answer: None,
    after: None,
};
const ASKED_YES: Access = Access {
    before: "prompt",
    answer: Some("granted"),
    after: Some("granted"),
};
const ASKED_NO: Access = Access {
    before: "prompt",
    answer: Some("denied"),
    after: Some("denied"),
};
/// A request whose answer changes nothing (iOS gives "prompt" also for a
/// camera that the phone does not allow to change): no question.
const NOT_CHANGED: Access = Access {
    before: "prompt",
    answer: Some("denied"),
    after: Some("prompt"),
};

/// A camera for [`Phone::scan_code`]: its permission step and its scan run
/// a [`Step`], then answer at once.
struct TestCamera {
    phone: Arc<Phone>,
    clock: Arc<ManualClock>,
    access: Access,
    in_permission: Step,
    /// Runs in the request, before it returns.
    in_request: Step,
    /// Runs after the request returned, in the second read.
    after_request: Step,
    in_scan: Step,
    checks: std::sync::atomic::AtomicUsize,
    scans: std::sync::atomic::AtomicUsize,
}

impl TestCamera {
    fn new(rig: &Rig, clock: &Arc<ManualClock>, access: Access) -> Self {
        Self {
            phone: rig.phone.clone(),
            clock: clock.clone(),
            access,
            in_permission: Step::Nothing,
            in_request: Step::Nothing,
            after_request: Step::Nothing,
            in_scan: Step::Nothing,
            checks: std::sync::atomic::AtomicUsize::new(0),
            scans: std::sync::atomic::AtomicUsize::new(0),
        }
    }

    async fn run(&self, step: Step) {
        match step {
            Step::Nothing => {}
            Step::GoAway(time) => {
                self.phone.going_away();
                self.clock.advance(time);
            }
            Step::GoAwayTwice(time) => {
                self.phone.going_away();
                self.phone.going_away();
                self.clock.advance(time);
            }
            Step::Lock => self.phone.lock_now().await,
            Step::ActiveLater(time) => {
                let phone = self.phone.clone();
                tokio::spawn(async move {
                    tokio::time::sleep(time).await;
                    let mark = phone.coming_back();
                    phone.back_on(System::Ios, mark, Back::Active).await;
                });
            }
        }
    }

    fn checks(&self) -> usize {
        self.checks.load(std::sync::atomic::Ordering::SeqCst)
    }

    fn scans(&self) -> usize {
        self.scans.load(std::sync::atomic::Ordering::SeqCst)
    }
}

impl Scanner for TestCamera {
    /// The step of the permission runs at the first read, before any
    /// answer.
    fn check(&self) -> BoxFuture<'_, Result<String, Failed>> {
        let first = self
            .checks
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
            == 0;
        Box::pin(async move {
            if first {
                self.run(self.in_permission).await;
                return Ok(self.access.before.to_owned());
            }
            self.run(self.after_request).await;
            self.access.after.map(str::to_owned).ok_or(Failed)
        })
    }

    fn request(&self) -> BoxFuture<'_, Result<String, Failed>> {
        Box::pin(async move {
            self.run(self.in_request).await;
            self.access.answer.map(str::to_owned).ok_or(Failed)
        })
    }

    fn scan(&self) -> BoxFuture<'_, Result<String, Failed>> {
        self.scans.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Box::pin(async move {
            self.run(self.in_scan).await;
            Ok("aichatrooms-pair:test".to_owned())
        })
    }

    fn cancel(&self) -> BoxFuture<'_, ()> {
        Box::pin(async {})
    }
}

/// Verify rounds 4 and 5 of PR #643: with no camera question (a decided
/// permission, or a request that changes nothing), a "going away" in the
/// permission step is a real one. The answer then changes nothing: the
/// cover stays, no camera starts, and a return an hour later locks.
#[tokio::test]
async fn an_answer_with_no_question_keeps_the_time_away() {
    for access in [DECIDED, NOT_CHANGED] {
        let (rig, clock) = camera_rig().await;
        let state = ScanState::default();
        let mut camera = TestCamera::new(&rig, &clock, access);
        camera.in_permission = Step::GoAway(Duration::ZERO);
        let ended = rig
            .phone
            .scan_code(&state, &camera, LIMITS)
            .await
            .unwrap_err();
        assert_ne!(ended.message, LOCKED);
        assert_eq!(camera.scans(), 0, "no camera while the app is away");
        assert_eq!(
            rig.ui.events().last().unwrap(),
            &(ui::PHONE_COVER.to_owned(), json!({ "cover": true })),
            "the cover stays"
        );
        clock.advance(Duration::from_secs(60 * 60));
        rig.phone.resumed().await;
        assert!(rig.phone.is_locked(), "an hour away locks at the return");
    }
}

/// #646: a "going away" after the request of the permission step returned
/// is not the camera question, also when the question gave no "going away"
/// of its own. The answer then changes nothing: the cover stays, no camera
/// starts, and a return an hour later locks.
#[tokio::test]
async fn a_going_away_after_the_request_returned_is_not_the_question() {
    for access in [ASKED_YES, ASKED_NO] {
        let (rig, clock) = camera_rig().await;
        let state = ScanState::default();
        let mut camera = TestCamera::new(&rig, &clock, access);
        camera.after_request = Step::GoAway(Duration::ZERO);
        rig.phone
            .scan_code(&state, &camera, LIMITS)
            .await
            .unwrap_err();
        assert_eq!(camera.scans(), 0, "no camera while the app is away");
        assert_eq!(
            rig.ui.events().last().unwrap(),
            &(ui::PHONE_COVER.to_owned(), json!({ "cover": true })),
            "the cover stays"
        );
        clock.advance(Duration::from_secs(60 * 60));
        rig.phone.resumed().await;
        assert!(rig.phone.is_locked(), "an hour away locks at the return");
    }

    // The question gave its "going away" before the request returned, and
    // one more came after that point: the answer changes nothing either.
    let (rig, clock) = camera_rig().await;
    let state = ScanState::default();
    let mut camera = TestCamera::new(&rig, &clock, ASKED_YES);
    camera.in_permission = Step::GoAway(Duration::from_secs(5));
    camera.after_request = Step::GoAway(Duration::ZERO);
    rig.phone
        .scan_code(&state, &camera, LIMITS)
        .await
        .unwrap_err();
    assert_eq!(camera.scans(), 0);
    clock.advance(Duration::from_secs(60 * 60));
    rig.phone.resumed().await;
    assert!(rig.phone.is_locked());
}

/// #646: a system sheet that the app did not open (Control Center, the
/// notification centre) gives a "going away", and on iOS the end of the
/// sheet gives `Focused(true)` at "did become active". That return takes
/// the return rule of the lock: a short sheet takes the cover off with no
/// lock, a sheet of [`LOCK_AFTER`] or more locks first. A second return
/// event of the same trip (`Resumed`, then `Focused(true)`) changes
/// nothing more.
#[tokio::test]
async fn the_end_of_a_system_sheet_takes_the_return_rule() {
    let (rig, clock) = camera_rig().await;
    rig.phone.going_away();
    assert_eq!(
        rig.ui.events().last().unwrap(),
        &(ui::PHONE_COVER.to_owned(), json!({ "cover": true }))
    );
    clock.advance(Duration::from_secs(20));
    let mark = rig.phone.coming_back();
    rig.phone.resumed_from(mark).await;
    assert!(!rig.phone.is_locked(), "a short sheet does not lock");
    assert_eq!(
        rig.ui.events().last().unwrap(),
        &(ui::PHONE_COVER.to_owned(), json!({ "cover": false })),
        "the cover goes at the end of the sheet"
    );

    rig.phone.going_away();
    clock.advance(LOCK_AFTER);
    rig.ui.clear();
    for _ in 0..2 {
        let mark = rig.phone.coming_back();
        rig.phone.resumed_from(mark).await;
    }
    assert!(rig.phone.is_locked(), "a sheet at the limit locks");
    let names = rig.ui.names();
    assert_eq!(
        names
            .iter()
            .filter(|name| *name == ui::PHONE_LOCKED)
            .count(),
        1,
        "one lock for the trip: {names:?}"
    );
    assert_eq!(
        names[..2],
        [ui::PHONE_LOCKED.to_owned(), ui::PHONE_COVER.to_owned()],
        "the lock screen is there before the cover goes"
    );
}

/// The last value of `phone://cover` in the events of the UI.
fn cover_of(rig: &Rig) -> Option<Value> {
    rig.ui
        .events()
        .into_iter()
        .rev()
        .find(|(name, _)| name == ui::PHONE_COVER)
        .map(|(_, value)| value)
}

/// The count of `phone://locked` in the events of the UI.
fn locks_of(rig: &Rig) -> usize {
    rig.ui
        .names()
        .iter()
        .filter(|name| *name == ui::PHONE_LOCKED)
        .count()
}

/// Review of PR #653, P1-1: on iOS, "will enter foreground" (`Resumed`)
/// does not end the time away. The scene can stay not active after it, and
/// then a trip to the background sends no event. So the time away stays
/// open and the cover stays on, and the next return after a long time
/// locks. "Did become active" then applies the full rule once.
#[tokio::test]
async fn on_ios_a_return_that_is_not_active_keeps_the_time_away() {
    let (rig, clock) = camera_rig().await;
    rig.phone.going_away();
    clock.advance(Duration::from_secs(60));
    let mark = rig.phone.coming_back();
    rig.phone.back_on(System::Ios, mark, Back::Foreground).await;
    assert_eq!(
        cover_of(&rig),
        Some(json!({ "cover": true })),
        "the cover stays"
    );
    assert!(!rig.phone.is_locked(), "one minute does not lock");
    // No event: the scene goes back to the background from "not active".
    clock.suspend(Duration::from_secs(60 * 60));
    let mark = rig.phone.coming_back();
    rig.phone.back_on(System::Ios, mark, Back::Foreground).await;
    assert!(
        rig.phone.is_locked(),
        "the time away of the first trip locks"
    );
    assert_eq!(cover_of(&rig), Some(json!({ "cover": true })));
    let mark = rig.phone.coming_back();
    rig.phone.back_on(System::Ios, mark, Back::Active).await;
    assert!(rig.phone.is_locked());
    assert_eq!(cover_of(&rig), Some(json!({ "cover": false })));
    assert_eq!(locks_of(&rig), 1, "one lock for the trip");
}

/// On iOS only "did become active" takes the cover off. A short trip does
/// not lock, and a later trip counts from its own "going away".
#[tokio::test]
async fn on_ios_only_did_become_active_takes_the_cover_off() {
    let (rig, clock) = camera_rig().await;
    rig.phone.going_away();
    clock.advance(Duration::from_secs(20));
    let mark = rig.phone.coming_back();
    rig.phone.back_on(System::Ios, mark, Back::Foreground).await;
    assert_eq!(cover_of(&rig), Some(json!({ "cover": true })));
    rig.phone.back_on(System::Ios, mark, Back::Active).await;
    assert_eq!(cover_of(&rig), Some(json!({ "cover": false })));
    assert!(!rig.phone.is_locked());

    rig.phone.going_away();
    clock.suspend(LOCK_AFTER);
    let mark = rig.phone.coming_back();
    rig.phone.back_on(System::Ios, mark, Back::Active).await;
    assert!(rig.phone.is_locked(), "a trip at the limit locks");
}

/// On iOS, "will enter foreground" at the limit locks at once, before the
/// scene is active: the lock screen is there under the cover. "Did become
/// active" then takes the cover off with no second lock.
#[tokio::test]
async fn on_ios_will_enter_foreground_at_the_limit_locks_at_once() {
    let (rig, clock) = camera_rig().await;
    rig.phone.going_away();
    clock.suspend(LOCK_AFTER);
    rig.ui.clear();
    let mark = rig.phone.coming_back();
    rig.phone.back_on(System::Ios, mark, Back::Foreground).await;
    assert!(rig.phone.is_locked());
    assert_eq!(
        rig.ui.names(),
        [ui::PHONE_LOCKED.to_owned()],
        "no cover off"
    );
    rig.phone.back_on(System::Ios, mark, Back::Active).await;
    assert_eq!(cover_of(&rig), Some(json!({ "cover": false })));
    assert_eq!(locks_of(&rig), 1);
}

/// Android does not change: `onResume` ends the time away, and the cover
/// goes. A later "going away" makes an older return change nothing.
#[tokio::test]
async fn on_android_each_return_event_ends_the_time_away() {
    for back in [Back::Foreground, Back::Active] {
        let (rig, clock) = camera_rig().await;
        rig.phone.going_away();
        clock.advance(Duration::from_secs(20));
        let mark = rig.phone.coming_back();
        rig.phone.back_on(System::Android, mark, back).await;
        assert_eq!(cover_of(&rig), Some(json!({ "cover": false })));
        assert!(!rig.phone.is_locked());
        rig.phone.going_away();
        rig.phone.back_on(System::Android, mark, back).await;
        assert_eq!(
            cover_of(&rig),
            Some(json!({ "cover": true })),
            "a late return"
        );
    }
}

/// Short limits for the scans of the iOS rules (the wait for the return).
const IOS_LIMITS: Limits = Limits {
    back: Duration::from_millis(300),
    ..LIMITS
};

/// On iOS the answer to the camera question ends no time away. The scan
/// waits for "did become active", and the camera starts after it.
#[tokio::test]
async fn on_ios_the_answer_waits_for_did_become_active() {
    let (rig, clock) = camera_rig().await;
    let state = ScanState::default();
    let mut camera = TestCamera::new(&rig, &clock, ASKED_YES);
    camera.in_permission = Step::GoAway(Duration::from_secs(5));
    camera.after_request = Step::ActiveLater(Duration::from_millis(50));
    let code = rig
        .phone
        .scan_code_on(System::Ios, &state, &camera, IOS_LIMITS)
        .await
        .unwrap();
    assert_eq!(
        (code.as_str(), camera.scans()),
        ("aichatrooms-pair:test", 1)
    );
    assert_eq!(cover_of(&rig), Some(json!({ "cover": false })));
    assert!(!rig.phone.is_locked());
}

/// On iOS, with no "did become active" after the answer, no camera starts
/// and the time away stays open: the question with its own "going away",
/// and a "going away" inside the request. A return an hour later locks.
#[tokio::test]
async fn on_ios_the_answer_alone_ends_no_time_away() {
    for (in_permission, in_request) in [
        (Step::GoAway(Duration::ZERO), Step::Nothing),
        (Step::Nothing, Step::GoAway(Duration::ZERO)),
    ] {
        let (rig, clock) = camera_rig().await;
        let state = ScanState::default();
        let mut camera = TestCamera::new(&rig, &clock, ASKED_YES);
        camera.in_permission = in_permission;
        camera.in_request = in_request;
        let ended = rig
            .phone
            .scan_code_on(System::Ios, &state, &camera, IOS_LIMITS)
            .await
            .unwrap_err();
        assert_ne!(ended.message, LOCKED);
        assert_eq!(camera.scans(), 0, "no camera while the app is not active");
        assert_eq!(
            cover_of(&rig),
            Some(json!({ "cover": true })),
            "the cover stays"
        );
        clock.suspend(Duration::from_secs(60 * 60));
        let mark = rig.phone.coming_back();
        rig.phone.back_on(System::Ios, mark, Back::Active).await;
        assert!(rig.phone.is_locked(), "an hour away locks at the return");
    }
}

/// Verify round 5: the camera question with a second "going away" in it:
/// the answer changes nothing, the cover stays and no camera starts. The
/// app locked before a scan: no camera question over the lock screen.
#[tokio::test]
async fn the_answer_needs_the_question_alone_and_an_unlocked_app() {
    let (rig, clock) = camera_rig().await;
    let state = ScanState::default();
    let mut camera = TestCamera::new(&rig, &clock, ASKED_YES);
    camera.in_permission = Step::GoAwayTwice(Duration::from_secs(60));
    rig.phone
        .scan_code(&state, &camera, LIMITS)
        .await
        .unwrap_err();
    assert_eq!(camera.scans(), 0);
    assert_eq!(
        rig.ui.events().last().unwrap(),
        &(ui::PHONE_COVER.to_owned(), json!({ "cover": true })),
        "the cover stays"
    );

    let (rig, clock) = camera_rig().await;
    rig.phone.lock_now().await;
    let camera = TestCamera::new(&rig, &clock, ASKED_YES);
    let ended = rig
        .phone
        .scan_code(&state, &camera, LIMITS)
        .await
        .unwrap_err();
    assert_eq!(ended.message, LOCKED);
    assert_eq!(camera.checks(), 0, "no camera question while locked");
}

/// The camera starts only when the app is unlocked and in front after the
/// permission step: with no question and no "going away"; after a short
/// question (the cover goes). After a long question the app locks and no
/// camera starts, also for "Don't allow".
#[tokio::test]
async fn the_camera_starts_only_when_the_app_is_unlocked_and_in_front() {
    let (rig, clock) = camera_rig().await;
    let state = ScanState::default();
    let camera = TestCamera::new(&rig, &clock, DECIDED);
    let code = rig.phone.scan_code(&state, &camera, LIMITS).await.unwrap();
    assert_eq!(
        (code.as_str(), camera.scans()),
        ("aichatrooms-pair:test", 1)
    );

    let mut camera = TestCamera::new(&rig, &clock, ASKED_YES);
    camera.in_permission = Step::GoAway(Duration::from_secs(5));
    rig.phone.scan_code(&state, &camera, LIMITS).await.unwrap();
    assert_eq!(
        camera.scans(),
        1,
        "the camera starts after a short question"
    );
    assert_eq!(
        rig.ui.events().last().unwrap(),
        &(ui::PHONE_COVER.to_owned(), json!({ "cover": false }))
    );

    for access in [ASKED_YES, ASKED_NO] {
        let (rig, clock) = camera_rig().await;
        let mut camera = TestCamera::new(&rig, &clock, access);
        camera.in_permission = Step::GoAway(Duration::from_secs(60 * 60));
        let ended = rig
            .phone
            .scan_code(&state, &camera, LIMITS)
            .await
            .unwrap_err();
        assert_eq!(ended.message, LOCKED);
        assert!(rig.phone.is_locked(), "an hour in the question locks");
        assert_eq!(camera.scans(), 0);
    }
}

/// Verify round 4, P3-1: the app locks while the camera runs, and a code
/// comes before the scan ends: the code does not go to the webview.
#[tokio::test]
async fn a_code_after_a_lock_does_not_reach_the_webview() {
    let (rig, clock) = camera_rig().await;
    let state = ScanState::default();
    let mut camera = TestCamera::new(&rig, &clock, DECIDED);
    camera.in_scan = Step::Lock;
    let ended = rig
        .phone
        .scan_code(&state, &camera, LIMITS)
        .await
        .unwrap_err();
    assert_eq!(ended.message, LOCKED);
    assert_eq!(camera.scans(), 1);
}

/// A network whose pairing waits until the test lets it go.
struct SlowPairing {
    inner: Arc<dyn Network>,
    go: Arc<tokio::sync::Notify>,
}

impl Network for SlowPairing {
    fn device_key(&self) -> [u8; 32] {
        self.inner.device_key()
    }

    fn online(&self) -> bool {
        self.inner.online()
    }

    fn dial(
        &self,
        computer: [u8; 32],
        route: Route,
    ) -> BoxFuture<'_, Result<Arc<dyn Connection>, Ending>> {
        self.inner.dial(computer, route)
    }

    fn pairing_endpoint(
        &self,
        pairing_key: &iroh::SecretKey,
    ) -> BoxFuture<'_, Result<Box<dyn PairingEndpoint>, EndpointError>> {
        let key = pairing_key.clone();
        Box::pin(async move {
            self.go.notified().await;
            self.inner.pairing_endpoint(&key).await
        })
    }

    fn network_changed(&self) -> BoxFuture<'_, ()> {
        self.inner.network_changed()
    }
}

struct SlowMaker {
    computer: StandIn,
    go: Arc<tokio::sync::Notify>,
}

impl NetworkMaker for SlowMaker {
    fn make<'a>(
        &'a self,
        key: &'a identity::DeviceKey,
    ) -> BoxFuture<'a, Result<Arc<dyn Network>, String>> {
        let inner = self.computer.network(standin::public_key(key));
        let go = self.go.clone();
        Box::pin(async move { Ok(Arc::new(SlowPairing { inner, go }) as Arc<dyn Network>) })
    }
}

/// P3 (a test gap): the app locks while the pairing waits for the computer:
/// the name of the computer and the six digits do not reach the webview.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_lock_during_the_pairing_gives_no_digits_and_no_name() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join(settings::FILE), r#"{"lock":false}"#).unwrap();
    let computer = StandIn::new(COMPUTER, "Desk", env!("CARGO_PKG_VERSION"));
    let go = Arc::new(tokio::sync::Notify::new());
    let phone = start_parts(
        dir.path(),
        Arc::new(MemoryStore::new()),
        Arc::new(ScriptedDevice::new(DeviceLock::Set, [])),
        Arc::new(RecordingUi::default()),
        Arc::new(RecordingNotifier::default()),
        Arc::new(SlowMaker {
            computer: computer.clone(),
            go: go.clone(),
        }),
        Arc::new(SystemClock),
    )
    .await;
    assert!(!phone.is_locked());
    let caller = phone.clone();
    let text = computer.pairing_text();
    let begin = tokio::spawn(async move { caller.pair_begin(&text).await });
    settle().await;
    phone.lock_now().await;
    go.notify_one();
    let result = tokio::time::timeout(Duration::from_secs(10), begin)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(result, Err(PhoneError::unavailable(LOCKED)));
}

/// P3 (a test gap): the open computer changes while the prompt of "Remove
/// another phone" or "Turn off remote access" shows: nothing goes.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_switch_of_the_computer_during_the_prompt_of_a_control_sends_nothing() {
    for which in ["remove_phone", "turn_off"] {
        let computer = StandIn::new(COMPUTER, "Desk", env!("CARGO_PKG_VERSION"));
        computer.answer_with(computer_answers());
        let (device, answer) = waiting_device();
        let (_dir, phone, _ui, computer) = paired_rig_with(computer, device.clone()).await;
        let caller = phone.clone();
        let control = tokio::spawn(async move {
            if which == "remove_phone" {
                caller.remove_phone("abcd1234").await
            } else {
                caller.turn_off().await
            }
        });
        let shown = device.clone();
        until("the prompt", || !shown.prompts.lock().unwrap().is_empty()).await;
        phone.open_from_ui(&hex::encode(&COMPUTER)).await.unwrap();
        answer.send(Proof::Given).unwrap();
        let result = tokio::time::timeout(Duration::from_secs(10), control)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            result,
            Err(PhoneError::unavailable(COMPUTER_CHANGED)),
            "{which}"
        );
        settle().await;
        assert!(
            !computer.control().iter().any(|frame| matches!(
                frame,
                FromPhone::RemovePhone { .. } | FromPhone::TurnOff { .. }
            )),
            "{which}"
        );
    }
}

/// A key store that does not open and cannot delete its old key (iOS: the
/// crate has no delete of a store that does not open).
struct StuckStore;

impl KeyStore for StuckStore {
    fn read(&self, _entry: Entry) -> Result<Option<Vec<u8>>, StoreError> {
        Err(StoreError::new(
            StoreFault::Refused,
            "the store does not open",
        ))
    }

    fn write(&self, _entry: Entry, _bytes: &[u8]) -> Result<(), StoreError> {
        Err(StoreError::new(
            StoreFault::Refused,
            "the store does not open",
        ))
    }

    fn delete(&self, _entry: Entry) -> Result<(), StoreError> {
        Err(StoreError::new(
            StoreFault::Refused,
            "the store does not open",
        ))
    }

    fn name(&self) -> &'static str {
        "a stuck store"
    }
}

/// P3: "Start again" with a key that it cannot remove says so, removes
/// nothing else and does not unlock: it never says "a new key" when the old
/// one stays.
#[tokio::test]
async fn start_again_that_cannot_remove_the_key_removes_nothing_and_stays_locked() {
    let rig_dir = tempfile::tempdir().unwrap();
    PairedList::in_dir(rig_dir.path())
        .add(ComputerEntry {
            key: hex::encode(&COMPUTER),
            relay: Some(standin::RELAY.to_owned()),
            computer_name: Some("Desk".to_owned()),
            name: None,
            paired_at: 1,
            last_seen: None,
        })
        .unwrap();
    let computer = StandIn::new(COMPUTER, "Desk", env!("CARGO_PKG_VERSION"));
    let ui = Arc::new(RecordingUi::default());
    let phone = start_with(
        rig_dir.path(),
        Arc::new(StuckStore),
        Arc::new(ScriptedDevice::new(DeviceLock::Set, [])),
        ui.clone(),
        &computer,
    )
    .await;
    assert!(phone.is_locked());
    let error = phone.start_again().await.unwrap_err();
    assert_eq!(error.kind, "io");
    assert!(
        error.message.contains("nothing was removed"),
        "{}",
        error.message
    );
    assert!(phone.is_locked());
    assert!(!ui.names().contains(&ui::RELOAD_STEP.to_owned()));
    assert_eq!(
        PairedList::in_dir(rig_dir.path())
            .read()
            .unwrap()
            .computers
            .len(),
        1,
        "the list stays"
    );
}

/// A clock whose next `now_ms` waits once, after it is armed, until the test
/// lets it go: the pairing then waits for the computer at a known step.
struct HeldClock {
    armed: std::sync::atomic::AtomicBool,
    wait: std::sync::Mutex<std::sync::mpsc::Receiver<()>>,
}

impl HeldClock {
    fn new() -> (Arc<Self>, std::sync::mpsc::Sender<()>) {
        let (go, wait) = std::sync::mpsc::channel();
        let clock = Arc::new(Self {
            armed: std::sync::atomic::AtomicBool::new(false),
            wait: std::sync::Mutex::new(wait),
        });
        (clock, go)
    }

    fn arm(&self) {
        self.armed.store(true, std::sync::atomic::Ordering::SeqCst);
    }

    fn holds(&self) -> bool {
        !self.armed.load(std::sync::atomic::Ordering::SeqCst)
    }
}

impl Clock for HeldClock {
    fn now_ms(&self) -> i64 {
        if self.armed.swap(false, std::sync::atomic::Ordering::SeqCst) {
            let _ = self
                .wait
                .lock()
                .unwrap()
                .recv_timeout(Duration::from_secs(20));
        }
        SystemClock.now_ms()
    }

    fn sleep(&self, wait: Duration) -> BoxFuture<'static, ()> {
        SystemClock.sleep(wait)
    }
}

/// A key store whose next write waits once, after it is armed, until the
/// test lets it go: "Start again" then waits between the removal of the old
/// key and the new key.
struct HeldStore {
    inner: MemoryStore,
    armed: std::sync::atomic::AtomicBool,
    reached: std::sync::atomic::AtomicBool,
    wait: std::sync::Mutex<std::sync::mpsc::Receiver<()>>,
}

impl KeyStore for HeldStore {
    fn read(&self, entry: Entry) -> Result<Option<Vec<u8>>, StoreError> {
        self.inner.read(entry)
    }

    fn write(&self, entry: Entry, bytes: &[u8]) -> Result<(), StoreError> {
        if self.armed.swap(false, std::sync::atomic::Ordering::SeqCst) {
            self.reached
                .store(true, std::sync::atomic::Ordering::SeqCst);
            let _ = self
                .wait
                .lock()
                .unwrap()
                .recv_timeout(Duration::from_secs(20));
        }
        self.inner.write(entry, bytes)
    }

    fn delete(&self, entry: Entry) -> Result<(), StoreError> {
        self.inner.delete(entry)
    }

    fn name(&self) -> &'static str {
        "a held store"
    }
}

/// V3-P2-1, probe 1 of the review: "Start again" while a pairing waits for
/// the answer of the computer. The pairing ends after it, and the computer
/// of before does not come back into the list; the answer of the pairing is
/// a true one.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn start_again_during_the_end_of_a_pairing_keeps_the_list_empty() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join(settings::FILE), r#"{"lock":false}"#).unwrap();
    let computer = StandIn::new(COMPUTER, "Desk", env!("CARGO_PKG_VERSION"));
    let (clock, go) = HeldClock::new();
    let phone = start_parts(
        dir.path(),
        Arc::new(MemoryStore::new()),
        Arc::new(ScriptedDevice::new(DeviceLock::Set, [])),
        Arc::new(RecordingUi::default()),
        Arc::new(RecordingNotifier::default()),
        Arc::new(computer.clone()),
        clock.clone(),
    )
    .await;
    assert!(!phone.is_locked());
    phone.pair_begin(&computer.pairing_text()).await.unwrap();
    clock.arm();
    let caller = phone.clone();
    let finish = tokio::spawn(async move { caller.pair_finish().await });
    let held = clock.clone();
    until("the pairing waits", || held.holds()).await;
    settle().await;
    assert!(!finish.is_finished(), "the pairing waits");
    phone.start_again().await.unwrap();
    go.send(()).unwrap();
    let result = tokio::time::timeout(Duration::from_secs(10), finish)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(result.unwrap_err().kind, STARTED_AGAIN, "a true answer");
    settle().await;
    let view = phone.view().await;
    assert!(view.computers.is_empty(), "no computer of before");
    assert!(!phone.is_locked());
    assert!(
        PairedList::in_dir(dir.path())
            .read()
            .unwrap()
            .computers
            .is_empty()
    );
    assert!(
        !dir.path().join("pairing").exists(),
        "the folder of the pairing goes"
    );
}

/// V3-P2-1, probe 2 of the review: the pairing ends between the removal of
/// the old key and the new key. It opens no connection, so no content of
/// the computer of before reaches the webview after "Start again".
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_pairing_that_ends_inside_start_again_opens_nothing() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join(settings::FILE), r#"{"lock":false}"#).unwrap();
    let computer = StandIn::new(COMPUTER, "Desk", env!("CARGO_PKG_VERSION"));
    let (clock, go) = HeldClock::new();
    let (store_go, store_wait) = std::sync::mpsc::channel();
    let store = Arc::new(HeldStore {
        inner: MemoryStore::new(),
        armed: std::sync::atomic::AtomicBool::new(false),
        reached: std::sync::atomic::AtomicBool::new(false),
        wait: std::sync::Mutex::new(store_wait),
    });
    let ui = Arc::new(RecordingUi::default());
    let phone = start_parts(
        dir.path(),
        store.clone(),
        Arc::new(ScriptedDevice::new(DeviceLock::Set, [])),
        ui.clone(),
        Arc::new(RecordingNotifier::default()),
        Arc::new(computer.clone()),
        clock.clone(),
    )
    .await;
    phone.pair_begin(&computer.pairing_text()).await.unwrap();
    clock.arm();
    let caller = phone.clone();
    let finish = tokio::spawn(async move { caller.pair_finish().await });
    let held = clock.clone();
    until("the pairing waits", || held.holds()).await;
    settle().await;
    store.armed.store(true, std::sync::atomic::Ordering::SeqCst);
    let again = phone.clone();
    let start_again = tokio::spawn(async move { again.start_again().await });
    let reached = store.clone();
    until("the new key waits", || {
        reached.reached.load(std::sync::atomic::Ordering::SeqCst)
    })
    .await;
    go.send(()).unwrap();
    let result = tokio::time::timeout(Duration::from_secs(10), finish)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(result.unwrap_err().kind, STARTED_AGAIN, "a true answer");
    settle().await;
    store_go.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(10), start_again)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    settle().await;
    let view = phone.view().await;
    assert!(view.computers.is_empty());
    assert!(view.link.is_none(), "no connection: {:?}", view.link);
    let marker = "ROOM-OF-BEFORE-START-AGAIN";
    computer.push(Push::Event {
        seq: 1,
        name: "room://changed".to_owned(),
        payload: json!({ "name": marker }),
    });
    settle().await;
    assert!(
        !ui.events()
            .iter()
            .any(|(_, payload)| payload.to_string().contains(marker)),
        "no event of the computer of before"
    );
}

/// P3 of review round 3: the key is gone, but the list does not go. The app
/// stays locked, and a second "Start again" completes.
#[tokio::test]
async fn start_again_that_removes_the_key_but_not_the_list_stays_locked_until_a_second_one() {
    let rig = rig(Plan {
        lock_on: true,
        paired: true,
        answers: vec![],
        ..Plan::default()
    })
    .await;
    assert!(rig.phone.is_locked());
    let list = rig.dir.path().join(aichatrooms_remote::paired::FILE);
    std::fs::remove_file(&list).unwrap();
    // A folder in the place of the file: the removal of the file fails.
    std::fs::create_dir(&list).unwrap();
    std::fs::write(list.join("x"), b"x").unwrap();
    let error = rig.phone.start_again().await.unwrap_err();
    assert_eq!(error.kind, "io");
    assert!(
        error
            .message
            .contains("Start again on this phone once more"),
        "{}",
        error.message
    );
    assert!(rig.phone.is_locked(), "it stays locked");
    assert_eq!(
        rig.keys.read(Entry::DeviceKey).unwrap(),
        None,
        "the key is gone"
    );
    assert!(!rig.ui.names().contains(&ui::PHONE_UNLOCKED.to_owned()));
    // The fault goes away; the second "Start again" completes.
    std::fs::remove_dir_all(&list).unwrap();
    rig.phone.start_again().await.unwrap();
    assert!(!rig.phone.is_locked());
    assert!(
        rig.keys.read(Entry::DeviceKey).unwrap().is_some(),
        "a new key"
    );
    assert!(rig.phone.view().await.computers.is_empty());
}

/// A device whose prompt takes the app out of the front, as the prompt of
/// iOS does: a "going away" comes during the prompt, and no return.
struct SheetDevice {
    phone: std::sync::OnceLock<std::sync::Weak<Phone>>,
    inner: ScriptedDevice,
}

impl Device for SheetDevice {
    fn confirm(&self, text: &str) -> Proof {
        if let Some(phone) = self.phone.get().and_then(std::sync::Weak::upgrade) {
            phone.going_away();
        }
        self.inner.confirm(text)
    }

    fn lock_state(&self) -> DeviceLock {
        self.inner.lock_state()
    }
}

/// P3-3 of review round 3: the time of the prompt of the app itself is no
/// time away when no return event comes after it. After the proof, a short
/// time in the background does not lock. After an answer with no proof, the
/// time stays (it fails closed).
#[tokio::test]
async fn the_prompt_of_the_app_itself_is_no_time_away() {
    let dir = tempfile::tempdir().unwrap();
    let computer = StandIn::new(COMPUTER, "Desk", env!("CARGO_PKG_VERSION"));
    let device = Arc::new(SheetDevice {
        phone: std::sync::OnceLock::new(),
        inner: ScriptedDevice::new(DeviceLock::Set, [Proof::Given, Proof::Refused]),
    });
    let clock = ManualClock::new(1_800_000_000_000);
    let ui = Arc::new(RecordingUi::default());
    let phone = start_parts(
        dir.path(),
        Arc::new(MemoryStore::new()),
        device.clone(),
        ui.clone(),
        Arc::new(RecordingNotifier::default()),
        Arc::new(computer.clone()),
        clock.clone(),
    )
    .await;
    device.phone.set(Arc::downgrade(&phone)).unwrap();
    assert!(phone.is_locked());
    assert!(phone.unlock().await, "the proof in the sheet");
    assert!(
        ui.events()
            .contains(&(ui::PHONE_COVER.to_owned(), json!({ "cover": false }))),
        "the cover goes after the prompt"
    );
    // Ten minutes later the user leaves for one minute.
    clock.advance(Duration::from_secs(10 * 60));
    phone.suspended().await;
    clock.advance(Duration::from_secs(60));
    phone.resumed().await;
    assert!(!phone.is_locked(), "the time of the prompt is no time away");
    // An answer with no proof keeps the time of the prompt.
    assert_eq!(
        phone.set_lock(false).await.unwrap_err().message,
        NOT_CONFIRMED
    );
    clock.advance(Duration::from_secs(10 * 60));
    phone.suspended().await;
    clock.advance(Duration::from_secs(60));
    phone.resumed().await;
    assert!(phone.is_locked(), "it fails closed");
}

/// V3-P2-1, defence (a): "Start again" stops a pairing that waits for the
/// answer of the computer, and waits for its end before it removes the key.
/// The pairing answers at once with a true sentence, and a late answer of
/// the computer changes nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn start_again_stops_a_pairing_that_waits_for_the_computer() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join(settings::FILE), r#"{"lock":false}"#).unwrap();
    let computer = StandIn::new(COMPUTER, "Desk", env!("CARGO_PKG_VERSION"));
    let hold = computer.hold_pairing();
    let phone = start_with(
        dir.path(),
        Arc::new(MemoryStore::new()),
        Arc::new(ScriptedDevice::new(DeviceLock::Set, [])),
        Arc::new(RecordingUi::default()),
        &computer,
    )
    .await;
    phone.pair_begin(&computer.pairing_text()).await.unwrap();
    let caller = phone.clone();
    let finish = tokio::spawn(async move { caller.pair_finish().await });
    settle().await;
    assert!(!finish.is_finished(), "the pairing waits for the computer");
    let started = std::time::Instant::now();
    phone.start_again().await.unwrap();
    let result = tokio::time::timeout(Duration::from_millis(500), finish)
        .await
        .expect("the pairing ended with Start again")
        .unwrap();
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "no wait for the time limit"
    );
    assert_eq!(result.unwrap_err().kind, STARTED_AGAIN);
    hold.notify_one();
    settle().await;
    assert!(phone.view().await.computers.is_empty());
}

/// A network whose first dial after it is armed holds its thread until the
/// test lets it go: the stop of that link then waits for it.
struct HeldDial {
    inner: Arc<dyn Network>,
    armed: Arc<std::sync::atomic::AtomicBool>,
    reached: Arc<std::sync::atomic::AtomicBool>,
    wait: Arc<std::sync::Mutex<std::sync::mpsc::Receiver<()>>>,
}

impl Network for HeldDial {
    fn device_key(&self) -> [u8; 32] {
        self.inner.device_key()
    }

    fn online(&self) -> bool {
        self.inner.online()
    }

    fn dial(
        &self,
        computer: [u8; 32],
        route: Route,
    ) -> BoxFuture<'_, Result<Arc<dyn Connection>, Ending>> {
        Box::pin(async move {
            if self.armed.swap(false, std::sync::atomic::Ordering::SeqCst) {
                self.reached
                    .store(true, std::sync::atomic::Ordering::SeqCst);
                let _ = self
                    .wait
                    .lock()
                    .unwrap()
                    .recv_timeout(Duration::from_secs(20));
            }
            self.inner.dial(computer, route).await
        })
    }

    fn pairing_endpoint(
        &self,
        pairing_key: &iroh::SecretKey,
    ) -> BoxFuture<'_, Result<Box<dyn PairingEndpoint>, EndpointError>> {
        self.inner.pairing_endpoint(pairing_key)
    }

    fn network_changed(&self) -> BoxFuture<'_, ()> {
        self.inner.network_changed()
    }
}

struct HeldDialMaker {
    computer: StandIn,
    armed: Arc<std::sync::atomic::AtomicBool>,
    reached: Arc<std::sync::atomic::AtomicBool>,
    wait: Arc<std::sync::Mutex<std::sync::mpsc::Receiver<()>>>,
}

impl NetworkMaker for HeldDialMaker {
    fn make<'a>(
        &'a self,
        key: &'a identity::DeviceKey,
    ) -> BoxFuture<'a, Result<Arc<dyn Network>, String>> {
        let network = HeldDial {
            inner: self.computer.network(standin::public_key(key)),
            armed: self.armed.clone(),
            reached: self.reached.clone(),
            wait: self.wait.clone(),
        };
        Box::pin(async move { Ok(Arc::new(network) as Arc<dyn Network>) })
    }
}

/// V3-P2-1, the same class in `open`: "Start again" runs while an open of
/// the UI waits for the stop of the link of before. The open then starts no
/// connection under the old key, and no content of the computer of before
/// reaches the webview.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_open_that_waits_during_start_again_opens_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let keys = Arc::new(MemoryStore::new());
    let (key, _) = identity::load_or_make_device_key(&*keys).unwrap();
    let computer = StandIn::new(COMPUTER, "Desk", env!("CARGO_PKG_VERSION"));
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
    list.set_current(Some(&hex::encode(&COMPUTER))).unwrap();
    std::fs::write(dir.path().join(settings::FILE), r#"{"lock":false}"#).unwrap();
    let (go, wait) = std::sync::mpsc::channel();
    let reached = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let maker = HeldDialMaker {
        computer: computer.clone(),
        armed: Arc::new(std::sync::atomic::AtomicBool::new(true)),
        reached: reached.clone(),
        wait: Arc::new(std::sync::Mutex::new(wait)),
    };
    let ui = Arc::new(RecordingUi::default());
    let phone = start_parts(
        dir.path(),
        keys,
        Arc::new(ScriptedDevice::new(DeviceLock::Set, [])),
        ui.clone(),
        Arc::new(RecordingNotifier::default()),
        Arc::new(maker),
        Arc::new(SystemClock),
    )
    .await;
    let held = reached.clone();
    until("the first dial waits", || {
        held.load(std::sync::atomic::Ordering::SeqCst)
    })
    .await;
    let caller = phone.clone();
    let key = hex::encode(&COMPUTER);
    let open = tokio::spawn(async move { caller.open_from_ui(&key).await });
    settle().await;
    assert!(
        !open.is_finished(),
        "the open waits for the stop of the link"
    );
    phone.start_again().await.unwrap();
    go.send(()).unwrap();
    let result = tokio::time::timeout(Duration::from_secs(10), open)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(result.unwrap_err().kind, STARTED_AGAIN, "a true answer");
    settle().await;
    let view = phone.view().await;
    assert!(view.link.is_none(), "no connection: {:?}", view.link);
    assert!(view.computers.is_empty());
    let marker = "ROOM-OF-THE-OLD-OPEN";
    computer.push(Push::Event {
        seq: 1,
        name: "room://changed".to_owned(),
        payload: json!({ "name": marker }),
    });
    settle().await;
    assert!(
        !ui.events()
            .iter()
            .any(|(_, payload)| payload.to_string().contains(marker)),
        "no event of the computer of before"
    );
}

/// A device whose prompt runs "Start again" (as a second tap of the user
/// while the prompt waits), then gives the proof.
struct StartAgainInPrompt {
    phone: std::sync::OnceLock<std::sync::Weak<Phone>>,
}

impl Device for StartAgainInPrompt {
    fn confirm(&self, _text: &str) -> Proof {
        if let Some(phone) = self.phone.get().and_then(std::sync::Weak::upgrade) {
            tokio::runtime::Handle::current()
                .block_on(phone.start_again())
                .unwrap();
        }
        Proof::Given
    }

    fn lock_state(&self) -> DeviceLock {
        DeviceLock::Set
    }
}

/// V3-P2-1, the same class in the lock setting: "Start again" runs while
/// the prompt of "lock off" waits. The setting of before does not come back:
/// the new settings keep the lock on, and the answer says why.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_lock_off_that_waits_during_start_again_writes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join(settings::FILE), r#"{"lock":true}"#).unwrap();
    let computer = StandIn::new(COMPUTER, "Desk", env!("CARGO_PKG_VERSION"));
    let device = Arc::new(StartAgainInPrompt {
        phone: std::sync::OnceLock::new(),
    });
    let phone = Phone::start(Parts {
        data_dir: dir.path().to_path_buf(),
        keys: Arc::new(MemoryStore::new()),
        device: device.clone(),
        notifier: Arc::new(RecordingNotifier::default()),
        ui: Arc::new(RecordingUi::default()),
        networks: Arc::new(computer.clone()),
        clock: Arc::new(SystemClock),
        app_version: env!("CARGO_PKG_VERSION").to_owned(),
        log: LogBuffer::default(),
        start_unlocked: true,
    })
    .await;
    device.phone.set(Arc::downgrade(&phone)).unwrap();
    let result = phone.set_lock(false).await;
    assert_eq!(result.unwrap_err().kind, STARTED_AGAIN);
    assert!(
        phone.view().await.settings.unwrap().lock,
        "the lock of the new settings stays on"
    );
}

/// V3-P2-1, the same class in the removal of a computer: "Start again" runs
/// while the phone waits for the answer of the computer to the unpair. The
/// answer of the removal says that "Start again" dropped it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_removal_that_waits_during_start_again_says_so() {
    let computer = StandIn::new(COMPUTER, "Desk", env!("CARGO_PKG_VERSION"));
    let hold = computer.hold_unpair();
    let device = Arc::new(ScriptedDevice::new(DeviceLock::Set, []));
    let (_dir, phone, _ui, _computer) = paired_rig_with(computer, device).await;
    let caller = phone.clone();
    let key = hex::encode(&COMPUTER);
    let remove = tokio::spawn(async move { caller.remove_computer(&key).await });
    settle().await;
    assert!(!remove.is_finished(), "the removal waits for the computer");
    let again = phone.clone();
    let start_again = tokio::spawn(async move { again.start_again().await });
    settle().await;
    hold.notify_one();
    tokio::time::timeout(Duration::from_secs(10), start_again)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let result = tokio::time::timeout(Duration::from_secs(10), remove)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(result.unwrap_err().kind, STARTED_AGAIN);
    assert!(phone.view().await.computers.is_empty());
}

/// V3-P2-1: after "Start again", the link of before gives nothing more to
/// the webview (the stop of the link, and the check of the epoch in the
/// pump).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn after_start_again_the_link_of_before_gives_nothing() {
    let device = Arc::new(ScriptedDevice::new(DeviceLock::Set, []));
    let computer = StandIn::new(COMPUTER, "Desk", env!("CARGO_PKG_VERSION"));
    let (_dir, phone, ui, computer) = paired_rig_with(computer, device).await;
    phone.start_again().await.unwrap();
    let marker = "ROOM-OF-THE-LINK-OF-BEFORE";
    computer.push(Push::Event {
        seq: 50,
        name: "room://changed".to_owned(),
        payload: json!({ "name": marker }),
    });
    settle().await;
    assert!(
        !ui.events()
            .iter()
            .any(|(_, payload)| payload.to_string().contains(marker)),
        "no event of the link of before"
    );
}

/// A device whose prompt sees two "going away": the sheet, and the user who
/// leaves the app during the prompt.
struct LeaveDuringPrompt {
    phone: std::sync::OnceLock<std::sync::Weak<Phone>>,
}

impl Device for LeaveDuringPrompt {
    fn confirm(&self, _text: &str) -> Proof {
        if let Some(phone) = self.phone.get().and_then(std::sync::Weak::upgrade) {
            phone.going_away();
            phone.going_away();
        }
        Proof::Given
    }

    fn lock_state(&self) -> DeviceLock {
        DeviceLock::Set
    }
}

/// P3-3 of review round 3: when more than the sheet took the app away during
/// the prompt, the time away stays, so a later return still locks.
#[tokio::test]
async fn a_second_going_away_during_the_prompt_keeps_the_time_away() {
    let dir = tempfile::tempdir().unwrap();
    let computer = StandIn::new(COMPUTER, "Desk", env!("CARGO_PKG_VERSION"));
    let device = Arc::new(LeaveDuringPrompt {
        phone: std::sync::OnceLock::new(),
    });
    let clock = ManualClock::new(1_800_000_000_000);
    let phone = start_parts(
        dir.path(),
        Arc::new(MemoryStore::new()),
        device.clone(),
        Arc::new(RecordingUi::default()),
        Arc::new(RecordingNotifier::default()),
        Arc::new(computer.clone()),
        clock.clone(),
    )
    .await;
    device.phone.set(Arc::downgrade(&phone)).unwrap();
    assert!(phone.unlock().await);
    clock.advance(Duration::from_secs(10 * 60));
    phone.resumed().await;
    assert!(phone.is_locked(), "the user was away during the prompt");
}

/// V4-P1-1 (the probe of review round 4): after "Start again" no call goes
/// out on the link of before. The view shows no link, a call answers "not
/// connected", and the computer of before gets no call.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn after_start_again_no_call_goes_to_the_computer_of_before() {
    let device = Arc::new(ScriptedDevice::new(DeviceLock::Set, []));
    let computer = StandIn::new(COMPUTER, "Desk", env!("CARGO_PKG_VERSION"));
    let (_dir, phone, _ui, computer) = paired_rig_with(computer, device).await;
    let before = computer.calls().len();
    phone.start_again().await.unwrap();
    assert!(!phone.is_locked());
    let view = phone.view().await;
    assert!(view.link.is_none(), "no link: {:?}", view.link);
    let result = phone.remote_call("list_rooms", json!({})).await;
    assert!(result.is_err(), "a call went after Start again: {result:?}");
    settle().await;
    assert_eq!(computer.calls().len(), before, "the computer got no call");
}

/// The entry of the computer in a list of a pairing (`pairing/<n>`).
fn leftover_pairing(dir: &Path) -> std::path::PathBuf {
    let folder = dir.join("pairing").join("0");
    PairedList::in_dir(&folder)
        .add(ComputerEntry {
            key: hex::encode(&COMPUTER),
            relay: Some(standin::RELAY.to_owned()),
            computer_name: Some("Desk".to_owned()),
            name: None,
            paired_at: 1,
            last_seen: None,
        })
        .unwrap();
    assert!(folder.join(aichatrooms_remote::paired::FILE).exists());
    dir.join("pairing")
}

/// P3-1 of review round 4: the folder of a pairing that an end of the app
/// stopped goes at the next start, and its computer is not in the list.
#[tokio::test]
async fn the_start_removes_the_folder_of_an_old_pairing() {
    let dir = tempfile::tempdir().unwrap();
    let leftover = leftover_pairing(dir.path());
    let computer = StandIn::new(COMPUTER, "Desk", env!("CARGO_PKG_VERSION"));
    let phone = start_with(
        dir.path(),
        Arc::new(MemoryStore::new()),
        Arc::new(ScriptedDevice::new(DeviceLock::Set, [Proof::Given])),
        Arc::new(RecordingUi::default()),
        &computer,
    )
    .await;
    assert!(!leftover.exists(), "the folder goes");
    assert!(phone.unlock().await);
    assert!(phone.view().await.computers.is_empty());
}

/// P3-1 of review round 4: "Start again" removes the folder of a pairing.
#[tokio::test]
async fn start_again_removes_the_folder_of_a_pairing() {
    let rig = rig(Plan {
        lock_on: false,
        ..Plan::default()
    })
    .await;
    let leftover = leftover_pairing(rig.dir.path());
    rig.phone.start_again().await.unwrap();
    assert!(!leftover.exists(), "the folder goes");
    assert!(rig.phone.view().await.computers.is_empty());
}

/// P3-3 of review round 4: "Back" while the pairing waits for the answer of
/// the computer stops it. When the computer answers after it, the list stays
/// as it was and the folder of the pairing goes.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn back_during_the_wait_for_the_computer_saves_nothing() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join(settings::FILE), r#"{"lock":false}"#).unwrap();
    let computer = StandIn::new(COMPUTER, "Desk", env!("CARGO_PKG_VERSION"));
    let hold = computer.hold_pairing();
    let phone = start_with(
        dir.path(),
        Arc::new(MemoryStore::new()),
        Arc::new(ScriptedDevice::new(DeviceLock::Set, [])),
        Arc::new(RecordingUi::default()),
        &computer,
    )
    .await;
    phone.pair_begin(&computer.pairing_text()).await.unwrap();
    let caller = phone.clone();
    let finish = tokio::spawn(async move { caller.pair_finish().await });
    settle().await;
    assert!(!finish.is_finished(), "the pairing waits for the computer");
    tokio::time::timeout(Duration::from_secs(1), phone.pair_cancel())
        .await
        .expect("Back ends at once");
    let result = tokio::time::timeout(Duration::from_secs(1), finish)
        .await
        .expect("the pairing ended with Back")
        .unwrap();
    assert_eq!(result.unwrap_err().kind, PAIRING_STOPPED, "a true answer");
    hold.notify_one();
    settle().await;
    assert!(phone.view().await.computers.is_empty(), "the list stays");
    assert!(
        PairedList::in_dir(dir.path())
            .read()
            .unwrap()
            .computers
            .is_empty()
    );
    assert!(!dir.path().join("pairing").exists(), "the folder goes");
}

/// P3 of review round 5 of PR #609: a "Back" right at the start of
/// `pair_finish` stops the pairing. The phone holds its state from the take
/// of the pairing until the stop handle is stored, so "Back" finds one of
/// them. Else "Back" finds neither, the pairing waits for the computer, and
/// its computer goes into the list. Each try starts "Back" at a slightly
/// other time.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn back_at_the_start_of_the_finish_always_stops_the_pairing() {
    const TRIES: u32 = 500;
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join(settings::FILE), r#"{"lock":false}"#).unwrap();
    let computer = StandIn::new(COMPUTER, "Desk", env!("CARGO_PKG_VERSION"));
    let _hold = computer.hold_pairing();
    let phone = start_with(
        dir.path(),
        Arc::new(MemoryStore::new()),
        Arc::new(ScriptedDevice::new(DeviceLock::Set, [])),
        Arc::new(RecordingUi::default()),
        &computer,
    )
    .await;
    let runtime = tokio::runtime::Handle::current();
    for attempt in 0..TRIES {
        phone.pair_begin(&computer.pairing_text()).await.unwrap();
        // Both start together on two threads of their own; "Back" then
        // waits a little more at each try.
        let start = Arc::new(std::sync::Barrier::new(2));
        let (caller, go, handle) = (phone.clone(), start.clone(), runtime.clone());
        let finish = tokio::task::spawn_blocking(move || {
            go.wait();
            handle.block_on(caller.pair_finish())
        });
        let (back, go, handle) = (phone.clone(), start.clone(), runtime.clone());
        let cancel = std::thread::spawn(move || {
            go.wait();
            for _ in 0..(attempt % 100) * 50 {
                std::hint::spin_loop();
            }
            handle.block_on(back.pair_cancel());
        });
        tokio::task::spawn_blocking(move || cancel.join().unwrap())
            .await
            .unwrap();
        let result = tokio::time::timeout(Duration::from_secs(2), finish)
            .await
            .unwrap_or_else(|_| panic!("try {attempt}: Back did not stop the pairing"))
            .unwrap();
        // "Back" took the pairing before the finish, or stopped the finish.
        let error = result.unwrap_err();
        assert!(
            error.kind == PAIRING_STOPPED || error.message == "No pairing is open.",
            "try {attempt}: {error:?}"
        );
    }
    assert!(phone.view().await.computers.is_empty(), "the list stays");
}

/// P3-2 of review round 4: a notification of the computer of before that
/// waits for a thread does not show after "Start again". The runtime has one
/// blocking thread: the first notification holds it, so the second one
/// waits behind it until "Start again" changed the epoch.
#[test]
fn a_notification_that_waits_during_start_again_does_not_show() {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .max_blocking_threads(1)
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let rig = rig(Plan::default()).await;
        rig.connected().await;
        let go = rig.notifier.hold();
        let notice = |seq, room: &str| Push::Notice {
            seq,
            kind: "quiet".to_owned(),
            room_id: Some(room.to_owned()),
            room_name: room.to_owned(),
            member_name: None,
            count: 1,
        };
        rig.computer.push(notice(1, "First"));
        rig.computer.push(notice(2, "Second"));
        let ui = rig.ui.clone();
        until("two notices to the UI", || {
            ui.names()
                .iter()
                .filter(|name| *name == ui::PHONE_NOTICE)
                .count()
                == 2
        })
        .await;
        let again = rig.phone.clone();
        let started_again = tokio::spawn(async move { again.start_again().await });
        // "Start again" changed the epoch before it stops the link.
        for _ in 0..2000 {
            if rig.phone.view().await.link.is_none() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        go.send(()).unwrap();
        let _ = go.send(());
        tokio::time::timeout(Duration::from_secs(10), started_again)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(rig.notifier.shown(), vec!["A room is quiet".to_owned()]);
    });
}

/// P3-3 of review round 4: "Back" while the pairing is in a step with no
/// wait (the stop cannot end the task there). The task ends after "Back",
/// and its computer still does not go into the list.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn back_during_a_step_with_no_wait_saves_nothing() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join(settings::FILE), r#"{"lock":false}"#).unwrap();
    let computer = StandIn::new(COMPUTER, "Desk", env!("CARGO_PKG_VERSION"));
    let (clock, go) = HeldClock::new();
    let phone = start_parts(
        dir.path(),
        Arc::new(MemoryStore::new()),
        Arc::new(ScriptedDevice::new(DeviceLock::Set, [])),
        Arc::new(RecordingUi::default()),
        Arc::new(RecordingNotifier::default()),
        Arc::new(computer.clone()),
        clock.clone(),
    )
    .await;
    phone.pair_begin(&computer.pairing_text()).await.unwrap();
    clock.arm();
    let caller = phone.clone();
    let finish = tokio::spawn(async move { caller.pair_finish().await });
    let held = clock.clone();
    until("the pairing waits", || held.holds()).await;
    settle().await;
    phone.pair_cancel().await;
    go.send(()).unwrap();
    let result = tokio::time::timeout(Duration::from_secs(10), finish)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(result.unwrap_err().kind, PAIRING_STOPPED);
    settle().await;
    assert!(phone.view().await.computers.is_empty(), "the list stays");
    assert!(!dir.path().join("pairing").exists(), "the folder goes");
}

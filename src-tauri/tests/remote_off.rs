//! Off means off (`docs/design-phone.md`, sections 8.2, 8.4, 9.6, 10 and
//! 21.1): no endpoint and no socket. No variable, no argument and no file of
//! a repository turns remote access on: only the user at the computer, after
//! the question of the OS. A phone can turn it off, with a valid
//! confirmation, and only a person at the computer turns it on again.
//!
//! Each endpoint binds to 127.0.0.1 with no relay and no lookup. The key
//! store is the store in memory.

use std::io;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use ai_chatrooms::error::ErrorKind;
use ai_chatrooms::events::{RecordingSink, UiEvent};
use ai_chatrooms::remote::endpoint::{Limits, NetConfig, loopback_builder};
use ai_chatrooms::remote::notices::{Answer, OsCall, ScriptedOs};
use ai_chatrooms::remote::pairing::test_phone;
use ai_chatrooms::remote::{Parts, RemoteAccess, RemoteService, RemoteSettings, settings_with};
use aichatrooms_remote::hex;
use aichatrooms_remote::identity::{Entry, MemoryStore};
use aichatrooms_remote::pairing::PairFromComputer;
use aichatrooms_remote::view::{RemoteAccessChange, RemoteState};
use aichatrooms_remote::wire::{CloseCode, Confirmation, FromPhone, new_request_id};
use iroh::{Endpoint, SecretKey};
use tokio::sync::{RwLock, RwLockReadGuard, RwLockWriteGuard};

const APP: &str = env!("CARGO_PKG_VERSION");
const WAIT: Duration = Duration::from_secs(10);

/// Issue #667: a test that binds the port of a closed endpoint again holds
/// this lock to write ([`Rig::alone`]). Each other rig holds it to read
/// while it lives. So no other test of this program binds a port while that
/// test waits for the port: the port cannot go to the socket of another
/// test. Each test that binds a socket makes its rig first, and no test
/// holds two rigs at a time.
static PORTS: RwLock<()> = RwLock::const_new(());

enum Ports {
    Shared(#[allow(dead_code, reason = "Held for its drop.")] RwLockReadGuard<'static, ()>),
    Alone(#[allow(dead_code, reason = "Held for its drop.")] RwLockWriteGuard<'static, ()>),
}

struct Rig {
    dir: tempfile::TempDir,
    store: Arc<MemoryStore>,
    os: Arc<ScriptedOs>,
    sink: Arc<RecordingSink>,
    _ports: Ports,
}

impl Rig {
    async fn new() -> Self {
        Self::with_ports(Ports::Shared(PORTS.read().await))
    }

    /// A rig while no other test of this program binds a socket.
    async fn alone() -> Self {
        Self::with_ports(Ports::Alone(PORTS.write().await))
    }

    fn with_ports(ports: Ports) -> Self {
        Self {
            dir: tempfile::tempdir().unwrap(),
            store: Arc::new(MemoryStore::new()),
            os: Arc::new(ScriptedOs::new()),
            sink: Arc::new(RecordingSink::new()),
            _ports: ports,
        }
    }

    async fn start_with_os(&self, os: Option<Arc<ScriptedOs>>) -> Arc<RemoteService> {
        let settings = settings_with(self.dir.path(), self.store.clone()).await;
        let service = RemoteService::start_with(
            Parts {
                events: self.sink.clone(),
                net: NetConfig::loopback(),
                limits: Limits::default(),
                app_version: APP.to_owned(),
                computer_name: "Desk".to_owned(),
                os: os.map(|os| os as Arc<dyn ai_chatrooms::remote::notices::RemoteOs>),
                system_warning: None,
            },
            settings,
        );
        service.settled(WAIT).await;
        service
    }

    async fn start(&self) -> Arc<RemoteService> {
        self.start_with_os(Some(self.os.clone())).await
    }
}

#[tokio::test]
async fn off_means_no_endpoint_and_no_socket() {
    let rig = Rig::alone().await;
    let service = rig.start().await;
    assert_eq!(service.state(), RemoteState::Off);
    assert!(!service.has_endpoint());
    service.change(RemoteAccessChange::TurnOn).await.unwrap();
    assert!(service.has_endpoint());
    let addr = service.endpoint_addr().unwrap();
    let sockets: Vec<_> = addr.ip_addrs().copied().collect();
    assert!(!sockets.is_empty());
    assert!(sockets.iter().all(|socket| socket.ip().is_loopback()));
    service.change(RemoteAccessChange::TurnOff).await.unwrap();
    assert_eq!(service.state(), RemoteState::Off);
    assert!(!service.has_endpoint());
    assert!(service.endpoint_addr().is_none());
    // The socket is closed: its port binds again.
    for socket in sockets {
        port_frees(socket).await;
    }
    assert!(service.view().checked);
    // The file says off, and a restart stays off.
    let service = rig.start().await;
    assert_eq!(service.state(), RemoteState::Off);
    assert!(!service.has_endpoint());
    // Issue #599: a file that this run did not check: not `checked`.
    assert!(!service.view().checked);
}

#[tokio::test]
async fn the_settings_of_the_stub_and_a_timeout_are_off() {
    let rig = Rig::new().await;
    let service = RemoteService::start_with(
        Parts {
            events: rig.sink.clone(),
            net: NetConfig::loopback(),
            limits: Limits::default(),
            app_version: APP.to_owned(),
            computer_name: "Desk".to_owned(),
            os: Some(rig.os.clone()),
            system_warning: None,
        },
        RemoteSettings::OFF,
    );
    assert_eq!(service.state(), RemoteState::Off);
    assert!(!service.has_endpoint());
    // With no data folder, "Turn on" is not available.
    let error = service
        .change(RemoteAccessChange::TurnOn)
        .await
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::Unavailable);
    assert!(!service.has_endpoint());
}

#[tokio::test]
async fn only_an_allow_in_the_question_of_the_os_turns_it_on() {
    let rig = Rig::new().await;
    rig.os.answer_turn_on(Answer::DoNotAllow);
    let service = rig.start().await;
    service.change(RemoteAccessChange::TurnOn).await.unwrap();
    assert_eq!(service.state(), RemoteState::Off);
    assert!(!service.has_endpoint());
    assert!(rig.os.calls().contains(&OsCall::AskTurnOn));
    // No key and no file: the keys are made only at the first turn on.
    assert_eq!(rig.store.get(Entry::DeviceKey), None);
    assert!(!rig.dir.path().join("remote.json").exists());
}

/// Issue #598: the view and the question "Turn on remote access?" give the
/// one warning of section 19.3 of the service (`notices::system_warning`
/// builds it, with its own tests). Issue #599: with no settings file the
/// view says `checked`, and its values are the ones in memory.
#[tokio::test]
async fn the_view_and_the_question_give_the_same_warning() {
    use ai_chatrooms::remote::notices::other_system_warning;
    let rig = Rig::new().await;
    let expected = Some(other_system_warning(&[
        "each allowed command of a test agent".to_owned(),
    ]));
    let settings = settings_with(rig.dir.path(), rig.store.clone()).await;
    let service = RemoteService::start_with(
        Parts {
            events: rig.sink.clone(),
            net: NetConfig::loopback(),
            limits: Limits::default(),
            app_version: APP.to_owned(),
            computer_name: "Desk".to_owned(),
            os: Some(rig.os.clone()),
            system_warning: expected.clone(),
        },
        settings,
    );
    service.settled(WAIT).await;
    let view = service.view();
    assert_eq!(view.system_warning, expected);
    assert!(
        view.checked,
        "no settings file: the values in memory are the stored ones"
    );
    rig.os.answer_turn_on(Answer::DoNotAllow);
    service.change(RemoteAccessChange::TurnOn).await.unwrap();
    assert_eq!(rig.os.turn_on_warnings(), [expected]);
}

#[tokio::test]
async fn with_no_os_side_the_question_cannot_show_and_it_stays_off() {
    let rig = Rig::new().await;
    let service = rig.start_with_os(None).await;
    service.change(RemoteAccessChange::TurnOn).await.unwrap();
    assert_eq!(service.state(), RemoteState::Off);
    assert!(!service.has_endpoint());
}

#[tokio::test]
async fn the_handle_gives_the_os_side_to_the_service() {
    let rig = Rig::new().await;
    let access = RemoteAccess::default();
    access.set_os(rig.os.clone());
    let service = rig.start_with_os(None).await;
    access.attach(Arc::clone(&service)).unwrap();
    access.change(RemoteAccessChange::TurnOn).await.unwrap();
    assert_eq!(access.view().state, RemoteState::On);
    access.stop().await;
    assert!(!service.has_endpoint());
}

#[tokio::test]
async fn a_file_that_says_on_with_no_valid_check_turns_nothing_on() {
    // A file that a program or a repository wrote, with "on" and a phone.
    let rig = Rig::new().await;
    let file = serde_json::json!({
        "settings": {
            "format": 1, "counter": 1, "on": true, "startAtLogin": true,
            "stayAwake": "never", "ownRelay": null,
            "phones": [{"key": "ab".repeat(32), "name": "Intruder", "pairedAt": 1, "confirmed": true}]
        },
        "mac": "00".repeat(32)
    });
    std::fs::write(rig.dir.path().join("remote.json"), file.to_string()).unwrap();
    let service = rig.start().await;
    assert!(matches!(service.state(), RemoteState::Failed { .. }));
    assert!(!service.has_endpoint());
    assert!(service.view().phones.is_empty());
}

#[test]
fn no_variable_and_no_argument_is_read_for_remote_access() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/remote");
    for entry in std::fs::read_dir(&dir).unwrap() {
        let path = entry.unwrap().path();
        let text = std::fs::read_to_string(&path).unwrap();
        for needle in ["env::var", "var_os(", "env::args", "args_os("] {
            assert!(
                !text.contains(needle),
                "{} reads `{needle}`: remote access reads no variable and no argument (section 9.6)",
                path.display()
            );
        }
    }
}

#[tokio::test]
async fn start_at_login_works_only_while_remote_access_is_on_and_turns_off_with_it() {
    let rig = Rig::new().await;
    let service = rig.start().await;
    let error = service
        .change(RemoteAccessChange::StartAtLogin { on: true })
        .await
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::Conflict);
    service.change(RemoteAccessChange::TurnOn).await.unwrap();
    let view = service
        .change(RemoteAccessChange::StartAtLogin { on: true })
        .await
        .unwrap();
    assert!(view.start_at_login);
    let view = service.change(RemoteAccessChange::TurnOff).await.unwrap();
    assert!(!view.start_at_login);
    // Each change told the window.
    assert!(
        rig.sink
            .events()
            .iter()
            .any(|event| matches!(event, UiEvent::RemoteChanged(_)))
    );
}

#[tokio::test]
async fn a_phone_turns_it_off_only_with_a_valid_confirmation() {
    let rig = Rig::new().await;
    let service = rig.start().await;
    service.change(RemoteAccessChange::TurnOn).await.unwrap();
    // The login item is on (issue #624): a valid "Turn off" of the phone
    // removes it, a refused one does not touch it.
    rig.os.set_login_item_by_hand(true);
    let device = pair(&service).await;
    let phone = loopback_builder().secret_key(device).bind().await.unwrap();
    let mut link = test_phone::connect(&phone, service.endpoint_addr().unwrap(), APP, WAIT)
        .await
        .unwrap();
    // A confirmation of another command does nothing.
    let id = new_request_id().unwrap();
    link.send(&FromPhone::TurnOff {
        confirmation: Confirmation::for_remove_phone(&id, "ffffffff"),
    })
    .await
    .unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(service.state(), RemoteState::On);
    assert!(
        rig.os.login_writes().is_empty(),
        "a refused Turn off writes nothing"
    );
    assert!(rig.os.login_item_now());
    let id = new_request_id().unwrap();
    link.send(&FromPhone::TurnOff {
        confirmation: Confirmation::for_turn_off(&id),
    })
    .await
    .unwrap();
    assert_eq!(
        link.closed_code(WAIT).await,
        Some(u64::from(CloseCode::RemoteOff.code())),
        "close reason: {:?}",
        link.connection.close_reason()
    );
    wait_until(|| !service.has_endpoint()).await;
    assert_eq!(service.state(), RemoteState::Off);
    wait_until(|| !rig.os.login_item_now()).await;
    assert_eq!(rig.os.login_writes(), [false]);
    // The endpoint stops first, then the file gets "off".
    wait_until(|| {
        matches!(
            ai_chatrooms::remote::settings::read_raw(rig.dir.path()),
            ai_chatrooms::remote::settings::Raw::File(ref raw)
                if raw.claimed.as_ref().is_some_and(|settings| !settings.on)
        )
    })
    .await;
    // The file says off: only a person at the computer turns it on again.
    let service = rig.start().await;
    assert_eq!(service.state(), RemoteState::Off);
    assert!(!service.has_endpoint());
    // The phone stays in the list of the file. The page shows the list of a
    // file only after a check (the key store), not at a start with off.
    assert!(service.view().phones.is_empty());
    let ai_chatrooms::remote::settings::Raw::File(raw) =
        ai_chatrooms::remote::settings::read_raw(rig.dir.path())
    else {
        panic!("a file");
    };
    assert_eq!(raw.claimed.unwrap().phones.len(), 1);
}

/// A removal of the login item that waits, fails or gets no answer does not
/// hold the "Turn off" of a phone: remote access goes off, and the phone
/// gets its close at once (issue #624). The item then stays, and the page
/// shows it on while remote access is off.
#[tokio::test]
async fn a_slow_or_failed_removal_does_not_hold_the_turn_off_of_a_phone() {
    for case in ["slow", "refused", "no answer"] {
        let rig = Rig::new().await;
        let service = rig.start().await;
        service.change(RemoteAccessChange::TurnOn).await.unwrap();
        rig.os.set_login_item_by_hand(true);
        match case {
            "slow" => rig.os.hold_login_writes_of(false),
            "refused" => rig.os.refuse_login_writes(true),
            _ => rig.os.login_writes_get_no_answer(true),
        }
        let device = pair(&service).await;
        let phone = loopback_builder().secret_key(device).bind().await.unwrap();
        let mut link = test_phone::connect(&phone, service.endpoint_addr().unwrap(), APP, WAIT)
            .await
            .unwrap();
        let id = new_request_id().unwrap();
        link.send(&FromPhone::TurnOff {
            confirmation: Confirmation::for_turn_off(&id),
        })
        .await
        .unwrap();
        assert_eq!(
            link.closed_code(WAIT).await,
            Some(u64::from(CloseCode::RemoteOff.code())),
            "{case}: close reason: {:?}",
            link.connection.close_reason()
        );
        assert_eq!(service.state(), RemoteState::Off, "{case}");
        wait_until(|| rig.os.login_writes() == [false]).await;
        assert!(rig.os.login_item_now(), "{case}: the item stays");
        if case != "slow" {
            let access = RemoteAccess::default();
            access.attach(Arc::clone(&service)).unwrap();
            let view = access.read_view().await;
            assert!(view.start_at_login, "{case}: {view:?}");
        }
        rig.os.release_login();
        service.stop().await;
    }
}

async fn pair(service: &RemoteService) -> SecretKey {
    let device = SecretKey::generate();
    let text = service.begin_pairing().await.unwrap().pairing.unwrap().text;
    let phone: Endpoint = loopback_builder()
        .secret_key(test_phone::pairing_key(&text).unwrap())
        .bind()
        .await
        .unwrap();
    let hello = test_phone::hello(
        &test_phone::secret_hex(&text).unwrap(),
        "Pixel",
        &hex::encode(device.public().as_bytes()),
        APP,
    );
    let frames = test_phone::pair(&phone, service.endpoint_addr().unwrap(), &hello, WAIT)
        .await
        .unwrap();
    assert!(
        matches!(frames.last(), Some(PairFromComputer::Paired { .. })),
        "{frames:?}"
    );
    phone.close().await;
    device
}

/// Waits until `socket` binds again, with the bound [`WAIT`] (issue #667).
///
/// The close of the endpoint does not close the file descriptor of its UDP
/// socket at once: `netwatch` closes it in a blocking task of tokio when the
/// last handle of the socket drops, and nothing waits for that task. So the
/// port can still be bound for a moment after `TurnOff` returns. While the
/// socket stays open, each bind fails with "address in use", and the wait
/// fails at its bound. The caller holds [`Rig::alone`], so no socket of
/// another test can take the port meanwhile.
async fn port_frees(socket: SocketAddr) {
    let start = tokio::time::Instant::now();
    loop {
        match std::net::UdpSocket::bind(socket) {
            Ok(_) => return,
            Err(error) if error.kind() == io::ErrorKind::AddrInUse && start.elapsed() < WAIT => {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            Err(error) => panic!("{socket} does not bind again after {WAIT:?}: {error}"),
        }
    }
}

async fn wait_until(mut check: impl FnMut() -> bool) {
    let start = tokio::time::Instant::now();
    while !check() {
        assert!(start.elapsed() < WAIT, "the condition did not come in time");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

//! `remote.json`, its check and the key store (`docs/design-phone.md`,
//! sections 9.1 to 9.4, 9.7 and 21.1): a changed file, an old copy, a stop
//! between the two writes, a locked store. Remote access stays off, and the
//! file stays as it was. A connection does not write the signed file. The
//! start notification names the phones of the file. The release build has
//! no file store for the key.
//!
//! The key store is the store in memory; no test touches a key store of the
//! OS. Each endpoint binds to 127.0.0.1 with no relay and no lookup.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use ai_chatrooms::events::RecordingSink;
use ai_chatrooms::remote::endpoint::{Limits, NetConfig, loopback_builder};
use ai_chatrooms::remote::identity::{self, StoreKind, fault};
use ai_chatrooms::remote::notices::{self, Answer, OsCall, ScriptedOs};
use ai_chatrooms::remote::pairing::test_phone;
use ai_chatrooms::remote::settings::{self as file, Settings};
use ai_chatrooms::remote::{Parts, RemoteService, settings_with};
use aichatrooms_remote::hex;
use aichatrooms_remote::identity::{Entry, KeyStore, MemoryStore, StoreFault, read_file_key};
use aichatrooms_remote::pairing::PairFromComputer;
use aichatrooms_remote::view::{Reason, RemoteAccessChange, RemoteState, StayAwake};
use iroh::{Endpoint, SecretKey};

const APP: &str = env!("CARGO_PKG_VERSION");
const WAIT: Duration = Duration::from_secs(10);

struct Rig {
    dir: tempfile::TempDir,
    store: Arc<MemoryStore>,
    os: Arc<ScriptedOs>,
}

impl Rig {
    fn new() -> Self {
        Self {
            dir: tempfile::tempdir().unwrap(),
            store: Arc::new(MemoryStore::new()),
            os: Arc::new(ScriptedOs::new()),
        }
    }

    async fn start(&self) -> Arc<RemoteService> {
        let settings = settings_with(self.dir.path(), self.store.clone()).await;
        let service = RemoteService::start_with(
            Parts {
                events: Arc::new(RecordingSink::new()),
                net: NetConfig::loopback(),
                limits: Limits::default(),
                app_version: APP.to_owned(),
                computer_name: "Desk".to_owned(),
                os: Some(self.os.clone()),
            },
            settings,
        );
        service.settled(WAIT).await;
        service
    }

    /// A service that turned remote access on, then stopped: the file says
    /// "on".
    async fn turned_on(&self) -> Vec<u8> {
        let service = self.start().await;
        service.change(RemoteAccessChange::TurnOn).await.unwrap();
        assert_eq!(service.state(), RemoteState::On);
        service.stop().await;
        self.bytes()
    }

    fn path(&self) -> PathBuf {
        self.dir.path().join(file::FILE)
    }

    fn bytes(&self) -> Vec<u8> {
        std::fs::read(self.path()).unwrap()
    }

    fn counter_in_store(&self) -> u64 {
        read_file_key(self.store.as_ref()).unwrap().unwrap().counter
    }

    /// Writes `settings` signed with the file key of the store.
    fn write_signed(&self, settings: &Settings) {
        let key = read_file_key(self.store.as_ref()).unwrap().unwrap();
        std::fs::write(self.path(), file::signed_bytes(settings, &key).unwrap()).unwrap();
    }

    fn settings(&self) -> Settings {
        let file::Raw::File(raw) = file::read_raw(self.dir.path()) else {
            panic!("a file");
        };
        raw.claimed.unwrap()
    }
}

/// Starts a service on the file of `rig`, and checks that remote access
/// stays off with `reason`, with no endpoint, and that the file did not
/// change.
async fn stays_off(rig: &Rig, reason: Reason) {
    let before = std::fs::read(rig.path()).ok();
    let service = rig.start().await;
    assert_eq!(
        service.state(),
        RemoteState::Failed {
            reason: reason.clone()
        }
    );
    assert_eq!(service.view().state, RemoteState::Failed { reason });
    assert!(!service.has_endpoint());
    assert!(service.view().phones.is_empty());
    assert_eq!(std::fs::read(rig.path()).ok(), before, "the file changed");
    service.stop().await;
}

#[tokio::test]
async fn a_changed_file_keeps_remote_access_off_and_the_file_stays() {
    let rig = Rig::new();
    rig.turned_on().await;
    let text = String::from_utf8(rig.bytes()).unwrap();
    let changed = text.replace("\"startAtLogin\": false", "\"startAtLogin\": true");
    assert_ne!(changed, text);
    std::fs::write(rig.path(), changed).unwrap();
    stays_off(&rig, Reason::SettingsChanged).await;
}

#[tokio::test]
async fn a_file_that_cannot_be_read_is_off_with_no_access_to_the_key_store() {
    let rig = Rig::new();
    std::fs::write(rig.path(), "not a settings file").unwrap();
    stays_off(&rig, Reason::SettingsChanged).await;
    assert_eq!(rig.store.writes(Entry::DeviceKey), 0);
    assert_eq!(rig.store.writes(Entry::FileKey), 0);
}

#[tokio::test]
async fn a_file_with_a_phone_added_outside_the_app_is_refused() {
    let rig = Rig::new();
    rig.turned_on().await;
    let mut settings = rig.settings();
    settings.phones.push(file::PhoneEntry {
        key: "ab".repeat(32),
        name: "Intruder".to_owned(),
        paired_at: 1,
        confirmed: true,
    });
    // Signed with another key: the check fails.
    let other = aichatrooms_remote::identity::FileKey::new([9; 32], settings.counter);
    std::fs::write(rig.path(), file::signed_bytes(&settings, &other).unwrap()).unwrap();
    stays_off(&rig, Reason::SettingsChanged).await;
}

#[tokio::test]
async fn an_old_copy_of_the_file_is_refused() {
    let rig = Rig::new();
    let old = rig.turned_on().await;
    let service = rig.start().await;
    assert_eq!(service.state(), RemoteState::On);
    service
        .change(RemoteAccessChange::StayAwake {
            value: StayAwake::Never,
        })
        .await
        .unwrap();
    service.stop().await;
    assert_eq!(rig.counter_in_store(), rig.settings().counter);
    std::fs::write(rig.path(), &old).unwrap();
    stays_off(&rig, Reason::SettingsChanged).await;
}

#[tokio::test]
async fn a_counter_two_ahead_of_the_store_is_refused() {
    let rig = Rig::new();
    rig.turned_on().await;
    let mut settings = rig.settings();
    settings.counter += 2;
    rig.write_signed(&settings);
    stays_off(&rig, Reason::SettingsChanged).await;
}

#[tokio::test]
async fn a_stop_between_the_two_writes_is_accepted_and_the_store_catches_up() {
    let rig = Rig::new();
    rig.turned_on().await;
    let mut settings = rig.settings();
    let store_counter = rig.counter_in_store();
    assert_eq!(settings.counter, store_counter);
    // The file got counter + 1, the key store did not.
    settings.counter += 1;
    settings.stay_awake = StayAwake::WhileRemoteAccessIsOn;
    rig.write_signed(&settings);
    let service = rig.start().await;
    assert_eq!(service.state(), RemoteState::On);
    assert_eq!(service.view().stay_awake, StayAwake::WhileRemoteAccessIsOn);
    assert_eq!(rig.counter_in_store(), store_counter + 1);
    service.stop().await;
}

#[tokio::test]
async fn each_fault_of_the_key_store_keeps_it_off_with_its_reason_and_the_file_stays() {
    let rig = Rig::new();
    rig.turned_on().await;
    for (store_fault, reason) in [
        (StoreFault::Locked, Reason::KeyStoreLocked),
        (StoreFault::Refused, Reason::KeyStoreRefused),
        (StoreFault::NoStore, Reason::NoKeyStore),
        (StoreFault::Passing, Reason::KeyStoreFailed),
    ] {
        rig.store.fail_reads(Some(fault(store_fault)));
        stays_off(&rig, reason).await;
    }
    rig.store.fail_reads(None);
    // An entry that cannot be read is never replaced.
    let device = rig.store.get(Entry::DeviceKey).unwrap();
    rig.store.put(Entry::DeviceKey, &[1, 2, 3]);
    stays_off(&rig, Reason::KeyUnreadable).await;
    assert_eq!(rig.store.get(Entry::DeviceKey).unwrap(), vec![1, 2, 3]);
    rig.store.put(Entry::DeviceKey, &device);
    // A file with no key in the store (another store, or a deleted entry).
    rig.store.delete(Entry::FileKey).unwrap();
    stays_off(&rig, Reason::SettingsChanged).await;
    assert_eq!(rig.store.get(Entry::FileKey), None);
}

#[tokio::test]
async fn a_store_that_refuses_the_first_turn_on_writes_no_file() {
    let rig = Rig::new();
    let service = rig.start().await;
    rig.store.fail_writes(Some(fault(StoreFault::Refused)));
    service.change(RemoteAccessChange::TurnOn).await.unwrap();
    assert_eq!(
        service.state(),
        RemoteState::Failed {
            reason: Reason::KeyStoreRefused
        }
    );
    assert!(!rig.path().exists());
    assert!(!service.has_endpoint());
    // "Try again" after the user allows it.
    rig.store.fail_writes(None);
    service.change(RemoteAccessChange::TurnOn).await.unwrap();
    assert_eq!(service.state(), RemoteState::On);
    service.stop().await;
}

#[tokio::test]
async fn a_connection_does_not_write_the_signed_file() {
    let rig = Rig::new();
    let service = rig.start().await;
    service.change(RemoteAccessChange::TurnOn).await.unwrap();
    let device = pair(&service, "Pixel").await;
    // The first connection writes the mark "confirmed", one time.
    let phone = endpoint(device.clone()).await;
    let link = test_phone::connect(&phone, service.endpoint_addr().unwrap(), APP, WAIT)
        .await
        .unwrap();
    wait_until(|| service.view().phones[0].confirmed).await;
    let confirmed = rig.bytes();
    let counter = rig.counter_in_store();
    link.connection.close(0u32.into(), b"");
    phone.close().await;
    wait_until(|| service.live_sessions() == 0).await;
    let phone = endpoint(device).await;
    let _link = test_phone::connect(&phone, service.endpoint_addr().unwrap(), APP, WAIT)
        .await
        .unwrap();
    wait_until(|| service.view().phones[0].connected).await;
    assert_eq!(rig.bytes(), confirmed, "a connection wrote remote.json");
    assert_eq!(rig.counter_in_store(), counter);
    // "Last seen" is in the file with no check.
    wait_until(|| rig.dir.path().join(file::SEEN_FILE).exists()).await;
    assert!(service.view().phones[0].last_seen.is_some());
    service.stop().await;
}

#[tokio::test]
async fn the_start_notification_names_the_phones_of_the_file() {
    let rig = Rig::new();
    let service = rig.start().await;
    service.change(RemoteAccessChange::TurnOn).await.unwrap();
    pair(&service, "Pixel").await;
    tokio::time::sleep(Duration::from_millis(5)).await;
    pair(&service, "Tablet").await;
    let phones = service.view().phones;
    service.stop().await;
    let newest = phones.iter().max_by_key(|phone| phone.paired_at).unwrap();
    assert_eq!(newest.name, "Tablet");
    let expected = notices::start_notice(2, Some(("Tablet", &notices::date_of(newest.paired_at))));
    assert!(!rig.os.calls().contains(&OsCall::Notify(expected.clone())));

    let service = rig.start().await;
    assert_eq!(service.state(), RemoteState::On);
    wait_until(|| rig.os.calls().contains(&OsCall::Notify(expected.clone()))).await;
    service.stop().await;
}

#[tokio::test]
async fn reset_asks_first_then_forgets_the_keys_and_the_file() {
    let rig = Rig::new();
    rig.turned_on().await;
    std::fs::write(rig.path(), "changed outside the app").unwrap();
    let service = rig.start().await;
    assert_eq!(
        service.state(),
        RemoteState::Failed {
            reason: Reason::SettingsChanged
        }
    );
    rig.os.answer_reset(Answer::DoNotAllow);
    service.change(RemoteAccessChange::Reset).await.unwrap();
    assert!(rig.path().exists());
    assert!(rig.store.get(Entry::DeviceKey).is_some());
    rig.os.answer_reset(Answer::Allow);
    service.change(RemoteAccessChange::Reset).await.unwrap();
    assert_eq!(service.state(), RemoteState::Off);
    assert!(!rig.path().exists());
    assert_eq!(rig.store.get(Entry::DeviceKey), None);
    assert_eq!(rig.store.get(Entry::FileKey), None);
    // A new key and a new file.
    service.change(RemoteAccessChange::TurnOn).await.unwrap();
    assert_eq!(service.state(), RemoteState::On);
    service.stop().await;
}

#[test]
fn the_release_build_has_no_file_store_for_the_key() {
    // This build: a test build has debug assertions.
    assert_eq!(
        identity::store_kind(),
        if cfg!(debug_assertions) {
            StoreKind::File
        } else {
            StoreKind::Os
        }
    );
    // The file store exists only with `debug_assertions`: the release build
    // does not have the code.
    let source = std::fs::read_to_string(src().join("remote/identity.rs")).unwrap();
    let code: Vec<&str> = source.lines().map(str::trim).collect();
    let before = |line: &str| {
        let at = code
            .iter()
            .position(|l| *l == line)
            .unwrap_or_else(|| panic!("identity.rs has `{line}`"));
        code[..at]
            .iter()
            .rev()
            .find(|l| l.starts_with("#["))
            .copied()
            .unwrap_or_default()
    };
    assert_eq!(before("mod file_store {"), "#[cfg(debug_assertions)]");
    assert_eq!(
        before("pub use file_store::FileStore;"),
        "#[cfg(debug_assertions)]"
    );
    assert_eq!(
        before("Arc::new(FileStore::new(data_dir.join(DEV_KEY_FILE)))"),
        "#[cfg(debug_assertions)]"
    );
    assert_eq!(
        before("Arc::new(OsStore::new(data_dir))"),
        "#[cfg(not(debug_assertions))]"
    );
    assert_eq!(
        code.iter()
            .filter(|l| l.contains("FileStore::new("))
            .count(),
        2,
        "one use and one test"
    );
}

#[test]
fn only_state_start_makes_the_key_store_of_the_app() {
    let mut makers = Vec::new();
    let mut settings_calls = Vec::new();
    for path in rust_files(&src()) {
        let text = std::fs::read_to_string(&path).unwrap();
        let name = path
            .strip_prefix(src())
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        if text.contains("app_store(") {
            makers.push(name.clone());
        }
        if text.contains("remote::settings(") || text.contains("RemoteService::start(") {
            settings_calls.push(name);
        }
    }
    makers.sort();
    settings_calls.sort();
    // `identity.rs` defines it; `remote/mod.rs` calls it in `settings` and
    // in `RemoteService::start`, which only `state.rs` calls.
    assert_eq!(makers, ["remote/identity.rs", "remote/mod.rs"]);
    assert_eq!(settings_calls, ["state.rs"]);
}

fn src() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("src")
}

fn rust_files(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            out.extend(rust_files(&path));
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            out.push(path);
        }
    }
    out
}

async fn endpoint(key: SecretKey) -> Endpoint {
    loopback_builder().secret_key(key).bind().await.unwrap()
}

async fn pair(service: &RemoteService, name: &str) -> SecretKey {
    let device = SecretKey::generate();
    let text = service.begin_pairing().await.unwrap().pairing.unwrap().text;
    let phone = endpoint(test_phone::pairing_key(&text).unwrap()).await;
    let hello = test_phone::hello(
        &test_phone::secret_hex(&text).unwrap(),
        name,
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

async fn wait_until(mut check: impl FnMut() -> bool) {
    let start = tokio::time::Instant::now();
    while !check() {
        assert!(start.elapsed() < WAIT, "the condition did not come in time");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// A file that says "on" with one phone in it, checked by the store.
async fn on_with_a_phone(rig: &Rig) -> String {
    rig.turned_on().await;
    let mut settings = rig.settings();
    let phone = hex::encode(SecretKey::generate().public().as_bytes());
    settings.phones.push(file::PhoneEntry {
        key: phone.clone(),
        name: "Lost".to_owned(),
        paired_at: 1,
        confirmed: true,
    });
    // The same counter as the store: a valid file.
    rig.write_signed(&settings);
    phone
}

/// P1 of the review of PR #584: "Turn off" after a failed check at the start
/// (each fault of the key store) holds at the next start, with a key store
/// that works again. Only a "Turn on" that checked and wrote the file ends
/// the mark "off".
#[tokio::test]
async fn turn_off_after_each_fault_of_the_key_store_holds_at_the_next_start() {
    for (store_fault, reason) in [
        (StoreFault::Locked, Reason::KeyStoreLocked),
        (StoreFault::Refused, Reason::KeyStoreRefused),
        (StoreFault::NoStore, Reason::NoKeyStore),
        (StoreFault::Passing, Reason::KeyStoreFailed),
    ] {
        let rig = Rig::new();
        on_with_a_phone(&rig).await;
        rig.store.fail_reads(Some(fault(store_fault)));
        let service = rig.start().await;
        assert_eq!(service.state(), RemoteState::Failed { reason });
        let before = rig.bytes();
        service.change(RemoteAccessChange::TurnOff).await.unwrap();
        assert_eq!(service.state(), RemoteState::Off);
        assert!(!service.has_endpoint());
        // The file was not checked, so it stays; the mark holds.
        assert_eq!(rig.bytes(), before);
        assert!(file::off_marked(rig.dir.path()));
        service.stop().await;

        // The next start, with a key store that works: off, no endpoint, so
        // no phone of the file can connect.
        rig.store.fail_reads(None);
        let settings = settings_with(rig.dir.path(), rig.store.clone()).await;
        assert!(!settings.on && !settings.start_at_login, "{settings:?}");
        let service = rig.start().await;
        assert_eq!(service.state(), RemoteState::Off, "{store_fault:?}");
        assert!(!service.has_endpoint());

        // "Turn on" checks, writes, and only then removes the mark.
        service.change(RemoteAccessChange::TurnOn).await.unwrap();
        assert_eq!(service.state(), RemoteState::On);
        assert!(!file::off_marked(rig.dir.path()));
        service.stop().await;
        let service = rig.start().await;
        assert_eq!(service.state(), RemoteState::On);
        service.stop().await;
    }
}

/// "Turn off" never answers plain success when nothing holds for the next
/// start: here the file is not checked and the mark cannot be written.
#[tokio::test]
async fn turn_off_answers_an_error_when_nothing_holds_for_the_next_start() {
    let rig = Rig::new();
    on_with_a_phone(&rig).await;
    rig.store.fail_reads(Some(fault(StoreFault::Locked)));
    let service = rig.start().await;
    // A folder in the place of the temporary file: the mark cannot be
    // written (on each OS).
    std::fs::create_dir(rig.dir.path().join(format!("{}.tmp", file::OFF_FILE))).unwrap();
    let error = service
        .change(RemoteAccessChange::TurnOff)
        .await
        .unwrap_err();
    assert_eq!(error.kind, ai_chatrooms::error::ErrorKind::Io);
    // Off for this run all the same.
    assert_eq!(service.state(), RemoteState::Off);
    assert!(!service.has_endpoint());
    service.stop().await;
}

/// "Reset" in the same failed state: the mark first, so the next start is
/// off also when a later step fails.
#[tokio::test]
async fn reset_after_a_fault_of_the_key_store_holds_at_the_next_start() {
    // The store cannot be read, but it can delete.
    let rig = Rig::new();
    on_with_a_phone(&rig).await;
    rig.store.fail_reads(Some(fault(StoreFault::Locked)));
    let service = rig.start().await;
    rig.os.answer_reset(Answer::Allow);
    service.change(RemoteAccessChange::Reset).await.unwrap();
    assert_eq!(service.state(), RemoteState::Off);
    assert!(!rig.path().exists());
    assert!(file::off_marked(rig.dir.path()));
    assert_eq!(rig.store.get(Entry::FileKey), None);
    service.stop().await;
    rig.store.fail_reads(None);
    let service = rig.start().await;
    assert_eq!(service.state(), RemoteState::Off);
    assert!(!service.has_endpoint());
    service.change(RemoteAccessChange::TurnOn).await.unwrap();
    assert_eq!(service.state(), RemoteState::On);
    service.stop().await;

    // The store can neither read nor delete: the reset fails, the file goes,
    // the mark holds.
    let rig = Rig::new();
    on_with_a_phone(&rig).await;
    rig.store.fail_reads(Some(fault(StoreFault::Locked)));
    rig.store.fail_writes(Some(fault(StoreFault::Refused)));
    let service = rig.start().await;
    rig.os.answer_reset(Answer::Allow);
    service.change(RemoteAccessChange::Reset).await.unwrap();
    assert_eq!(
        service.state(),
        RemoteState::Failed {
            reason: Reason::KeyStoreRefused
        }
    );
    assert!(file::off_marked(rig.dir.path()));
    service.stop().await;
    rig.store.fail_reads(None);
    rig.store.fail_writes(None);
    let service = rig.start().await;
    assert_eq!(service.state(), RemoteState::Off);
    assert!(!service.has_endpoint());
    service.stop().await;
}

/// P2-1: a counter that the key store does not take makes a revoke answer
/// an error (an older copy of the file would still pass), but the phone is
/// out. The next write gives the key store the counter first, and then the
/// older copy is refused.
#[tokio::test]
async fn a_revoke_whose_counter_the_key_store_does_not_take_answers_an_error() {
    let rig = Rig::new();
    let phone = on_with_a_phone(&rig).await;
    let old = rig.bytes();
    let service = rig.start().await;
    assert_eq!(service.state(), RemoteState::On);
    assert_eq!(service.view().phones.len(), 1);
    rig.store.fail_writes(Some(fault(StoreFault::Refused)));
    let error = service.revoke_phone(&phone).await.unwrap_err();
    assert_eq!(error.kind, ai_chatrooms::error::ErrorKind::Io);
    assert!(service.view().phones.is_empty());
    assert!(rig.settings().phones.is_empty());
    assert_eq!(rig.settings().counter, rig.counter_in_store() + 1);
    // A later change while the store still fails keeps the file valid
    // ("store + 1"), and answers success: the revoke already said why.
    service
        .change(RemoteAccessChange::StayAwake {
            value: StayAwake::Never,
        })
        .await
        .unwrap();
    assert_eq!(rig.settings().counter, rig.counter_in_store() + 1);
    // The store works again: the next write catches up first.
    rig.store.fail_writes(None);
    service
        .change(RemoteAccessChange::StayAwake {
            value: StayAwake::WhileRemoteAccessIsOn,
        })
        .await
        .unwrap();
    assert_eq!(rig.settings().counter, rig.counter_in_store());
    service.stop().await;
    std::fs::write(rig.path(), &old).unwrap();
    stays_off(&rig, Reason::SettingsChanged).await;
}

/// P2-2 and P3-3: "Own relay" or "Start at login" at the same time as "Turn
/// off" never leaves an endpoint, a state "on", or a file with
/// `startAtLogin` and no `on`.
#[tokio::test]
async fn a_change_at_the_same_time_as_turn_off_leaves_remote_access_off() {
    let rig = Rig::new();
    rig.turned_on().await;
    let service = rig.start().await;
    for round in 0..5 {
        assert_eq!(service.state(), RemoteState::On, "round {round}");
        let relay = format!("https://relay{round}.example.test");
        let (relay, off, login) = tokio::join!(
            service.change(RemoteAccessChange::OwnRelay { url: Some(relay) }),
            service.change(RemoteAccessChange::TurnOff),
            service.change(RemoteAccessChange::StartAtLogin { on: true }),
        );
        relay.unwrap();
        off.unwrap();
        // "Start at login" either came first (and "Turn off" cleared it)
        // or was refused.
        let _ = login;
        assert_eq!(service.state(), RemoteState::Off, "round {round}");
        assert!(!service.has_endpoint(), "round {round}");
        let settings = rig.settings();
        assert!(!settings.on, "round {round}");
        assert!(!settings.start_at_login, "round {round}");
        service.change(RemoteAccessChange::TurnOn).await.unwrap();
    }
    service.stop().await;
}

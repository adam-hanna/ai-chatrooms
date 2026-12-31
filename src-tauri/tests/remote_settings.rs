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
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use ai_chatrooms::events::RecordingSink;
use ai_chatrooms::remote::endpoint::{Limits, NetConfig, loopback_builder};
use ai_chatrooms::remote::identity::{self, StoreKind, fault};
use ai_chatrooms::remote::login::{NO_ANSWER, NOT_CHANGED};
use ai_chatrooms::remote::notices::LoginCall;
use ai_chatrooms::remote::notices::{self, Answer, OsCall, ScriptedOs};
use ai_chatrooms::remote::pairing::test_phone;
use ai_chatrooms::remote::settings::{self as file, Settings};
use ai_chatrooms::remote::{Parts, RemoteAccess, RemoteService, settings_with};
use aichatrooms_remote::hex;
use aichatrooms_remote::identity::{
    Entry, KeyStore, MemoryStore, StoreError, StoreFault, read_file_key,
};
use aichatrooms_remote::pairing::PairFromComputer;
use aichatrooms_remote::view::{Reason, RemoteAccessChange, RemoteState, StayAwake};
use aichatrooms_remote::wire::{Confirmation, FromPhone, new_request_id};
use iroh::{Endpoint, SecretKey};

const APP: &str = env!("CARGO_PKG_VERSION");
const WAIT: Duration = Duration::from_secs(10);
/// The most time that "Turn off" or a stop may take while another change
/// waits. The other change waits until the test lets it go, so a call that
/// waits for it never ends in this time.
const AT_ONCE: Duration = Duration::from_secs(2);

/// The most time that a held read or write waits. A test that fails while
/// a read waits drops its [`Rig`], which lets each wait go at once; this is
/// the bound when nothing lets it go.
const HOLD_LIMIT: Duration = Duration::from_secs(10);

/// The store in memory, whose reads or writes can wait until the test lets
/// them go, as a keychain panel does.
struct Held {
    inner: Arc<MemoryStore>,
    reads: AtomicBool,
    writes: AtomicBool,
    open: Mutex<bool>,
    wake: Condvar,
    waiting: AtomicUsize,
}

impl Held {
    fn new(inner: Arc<MemoryStore>) -> Self {
        Self {
            inner,
            reads: AtomicBool::new(false),
            writes: AtomicBool::new(false),
            open: Mutex::new(true),
            wake: Condvar::new(),
            waiting: AtomicUsize::new(0),
        }
    }

    /// The next reads wait until [`Held::release`].
    fn hold_reads(&self) {
        *self.open.lock().unwrap() = false;
        self.reads.swap(true, Ordering::SeqCst);
    }

    /// The next writes wait until [`Held::release`].
    fn hold_writes(&self) {
        *self.open.lock().unwrap() = false;
        self.writes.swap(true, Ordering::SeqCst);
    }

    fn release(&self) {
        self.reads.swap(false, Ordering::SeqCst);
        self.writes.swap(false, Ordering::SeqCst);
        *self.open.lock().unwrap() = true;
        self.wake.notify_all();
    }

    fn wait_if(&self, held: &AtomicBool) {
        if !held.load(Ordering::SeqCst) {
            return;
        }
        self.waiting.fetch_add(1, Ordering::SeqCst);
        let open = self.open.lock().unwrap();
        // Never longer than a test: a lost release fails the test, not CI.
        let _ = self
            .wake
            .wait_timeout_while(open, HOLD_LIMIT, |open| !*open)
            .unwrap();
        self.waiting.fetch_sub(1, Ordering::SeqCst);
    }

    /// Waits until a read or a write waits.
    async fn until_waiting(&self) {
        wait_until(|| self.waiting.load(Ordering::SeqCst) > 0).await;
    }
}

impl KeyStore for Held {
    fn read(&self, entry: Entry) -> Result<Option<Vec<u8>>, StoreError> {
        self.wait_if(&self.reads);
        self.inner.read(entry)
    }

    fn write(&self, entry: Entry, bytes: &[u8]) -> Result<(), StoreError> {
        self.wait_if(&self.writes);
        self.inner.write(entry, bytes)
    }

    fn delete(&self, entry: Entry) -> Result<(), StoreError> {
        self.inner.delete(entry)
    }

    fn name(&self) -> &'static str {
        "a store in memory that can wait"
    }
}

struct Rig {
    dir: tempfile::TempDir,
    store: Arc<MemoryStore>,
    held: Arc<Held>,
    os: Arc<ScriptedOs>,
}

/// A test that fails drops its rig first: each held read, write and
/// question goes at once, so no blocking thread keeps the test process.
impl Drop for Rig {
    fn drop(&mut self) {
        self.held.release();
        self.os.release(Answer::DoNotAllow);
    }
}

impl Rig {
    fn new() -> Self {
        let store = Arc::new(MemoryStore::new());
        Self {
            dir: tempfile::tempdir().unwrap(),
            held: Arc::new(Held::new(Arc::clone(&store))),
            store,
            os: Arc::new(ScriptedOs::new()),
        }
    }

    async fn start(&self) -> Arc<RemoteService> {
        let service = self.start_unsettled().await;
        service.settled(WAIT).await;
        service
    }

    /// A service whose start can still run.
    async fn start_unsettled(&self) -> Arc<RemoteService> {
        let settings = settings_with(self.dir.path(), self.held.clone()).await;
        RemoteService::start_with(
            Parts {
                events: Arc::new(RecordingSink::new()),
                net: NetConfig::loopback(),
                limits: Limits::default(),
                app_version: APP.to_owned(),
                computer_name: "Desk".to_owned(),
                os: Some(self.os.clone()),
                system_warning: None,
            },
            settings,
        )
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
/// off" never leaves an endpoint, a state "on", a file with `startAtLogin`
/// and no `on`, or a login item (issue #624; the exact order is in
/// `a_turn_off_during_the_write_on_leaves_no_item`).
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
        // "Turn off" does not wait for the other changes: when one of them
        // held the lock, the mark holds at once and the file follows.
        assert!(file::off_marked(rig.dir.path()), "round {round}");
        assert!(service.idle(WAIT).await, "round {round}");
        wait_until(|| {
            let settings = rig.settings();
            !settings.on && !settings.start_at_login
        })
        .await;
        // The switch turns off with remote access: no login item stays
        // (review of PR #630, P2-2).
        wait_until(|| !rig.os.login_item_now()).await;
        service.change(RemoteAccessChange::TurnOn).await.unwrap();
    }
    service.stop().await;
}

// ---------------------------------------------------------------------------
// "Turn off" acts at once (R2-P2-1 and R2-P2-2 of the review of PR #584;
// `docs/design-phone.md`, section 9.4)

/// Lets the held store go, then waits until the change that waited ended:
/// no read or write waits, and no change holds the lock.
async fn release_and_settle(rig: &Rig, service: &RemoteService) {
    rig.held.release();
    wait_until(|| rig.held.waiting.load(Ordering::SeqCst) == 0).await;
    // The change that waited takes the lock again after its read.
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(service.idle(WAIT).await, "a change still holds the lock");
}

/// Remote access is off, with no endpoint, and stays off at the next start.
async fn off_now_and_at_the_next_start(rig: &Rig, service: &RemoteService) {
    assert_eq!(service.state(), RemoteState::Off);
    assert!(!service.has_endpoint());
    assert!(file::off_marked(rig.dir.path()));
    service.stop().await;
    let service = rig.start().await;
    assert_eq!(service.state(), RemoteState::Off);
    assert!(!service.has_endpoint());
    service.stop().await;
}

/// "Turn off" while the start of the app waits for the key store: it
/// answers at once, and the start that ends later binds no endpoint. Its
/// result does not go into the state (section 9.1): the page shows no
/// phone of a check that the "Turn off" overtook.
#[tokio::test]
async fn turn_off_while_the_start_reads_the_key_store_holds() {
    let rig = Rig::new();
    on_with_a_phone(&rig).await;
    rig.held.hold_reads();
    let service = rig.start_unsettled().await;
    rig.held.until_waiting().await;
    assert_eq!(service.state(), RemoteState::Starting);
    tokio::time::timeout(AT_ONCE, service.change(RemoteAccessChange::TurnOff))
        .await
        .expect("Turn off waited for the start")
        .unwrap();
    assert_eq!(service.state(), RemoteState::Off);
    release_and_settle(&rig, &service).await;
    assert!(service.view().phones.is_empty(), "{:?}", service.view());
    off_now_and_at_the_next_start(&rig, &service).await;
}

/// "Reset" while the start of the app waits for the key store: the start
/// that ends later neither binds an endpoint nor brings back the keys or
/// the phones of the file that "Reset" deleted.
#[tokio::test]
async fn reset_while_the_start_reads_the_key_store_holds() {
    let rig = Rig::new();
    on_with_a_phone(&rig).await;
    rig.held.hold_reads();
    let service = rig.start_unsettled().await;
    rig.held.until_waiting().await;
    rig.os.answer_reset(Answer::Allow);
    tokio::time::timeout(AT_ONCE, service.change(RemoteAccessChange::Reset))
        .await
        .expect("Reset waited for the start")
        .unwrap();
    assert_eq!(service.state(), RemoteState::Off);
    release_and_settle(&rig, &service).await;
    assert!(service.view().phones.is_empty(), "{:?}", service.view());
    assert!(!rig.path().exists());
    off_now_and_at_the_next_start(&rig, &service).await;
}

/// "Turn off" while the start of the app gives the key store the counter of
/// the file (a stop between the two writes): the check of the state before
/// the endpoint goes live keeps it off.
#[tokio::test]
async fn turn_off_while_the_start_repairs_the_counter_holds() {
    let rig = Rig::new();
    rig.turned_on().await;
    let mut settings = rig.settings();
    settings.counter += 1;
    rig.write_signed(&settings);
    rig.held.hold_writes();
    let service = rig.start_unsettled().await;
    rig.held.until_waiting().await;
    tokio::time::timeout(AT_ONCE, service.change(RemoteAccessChange::TurnOff))
        .await
        .expect("Turn off waited for the start")
        .unwrap();
    release_and_settle(&rig, &service).await;
    // The "Turn off" wrote the file when it got the lock.
    wait_until(|| !rig.settings().on).await;
    off_now_and_at_the_next_start(&rig, &service).await;
}

/// "Turn off" while a "Turn on" waits for the key store: "Turn off"
/// answers at once, the "Turn on" answers `conflict` when its read ends, and
/// it writes nothing.
#[tokio::test]
async fn turn_off_while_turn_on_waits_for_the_key_store_wins() {
    let rig = Rig::new();
    rig.turned_on().await;
    let service = rig.start().await;
    service.change(RemoteAccessChange::TurnOff).await.unwrap();
    let counter = rig.counter_in_store();
    let before = rig.bytes();
    rig.held.hold_reads();
    let on = {
        let service = Arc::clone(&service);
        tokio::spawn(async move { service.change(RemoteAccessChange::TurnOn).await })
    };
    rig.held.until_waiting().await;
    assert_eq!(service.state(), RemoteState::Starting);
    tokio::time::timeout(AT_ONCE, service.change(RemoteAccessChange::TurnOff))
        .await
        .expect("Turn off waited for Turn on")
        .unwrap();
    assert_eq!(service.state(), RemoteState::Off);
    release_and_settle(&rig, &service).await;
    let error = on.await.unwrap().unwrap_err();
    assert_eq!(error.kind, ai_chatrooms::error::ErrorKind::Conflict);
    // The "Turn on" that waited wrote nothing: no "on" in the file, and no
    // new counter.
    assert_eq!(rig.bytes(), before);
    assert_eq!(rig.counter_in_store(), counter);
    off_now_and_at_the_next_start(&rig, &service).await;
}

/// "Turn off" while the counter write of another change waits for a panel
/// of the key store, with remote access on: it answers at once, and the
/// file says off when the other change ends.
#[tokio::test]
async fn turn_off_while_a_counter_write_waits_acts_at_once() {
    let rig = Rig::new();
    rig.turned_on().await;
    let service = rig.start().await;
    assert_eq!(service.state(), RemoteState::On);
    rig.held.hold_writes();
    let change = {
        let service = Arc::clone(&service);
        tokio::spawn(async move {
            service
                .change(RemoteAccessChange::StayAwake {
                    value: StayAwake::Never,
                })
                .await
        })
    };
    rig.held.until_waiting().await;
    tokio::time::timeout(AT_ONCE, service.change(RemoteAccessChange::TurnOff))
        .await
        .expect("Turn off waited for the counter write")
        .unwrap();
    assert_eq!(service.state(), RemoteState::Off);
    assert!(!service.has_endpoint());
    release_and_settle(&rig, &service).await;
    change.await.unwrap().unwrap();
    wait_until(|| {
        let settings = rig.settings();
        !settings.on && !settings.start_at_login
    })
    .await;
    off_now_and_at_the_next_start(&rig, &service).await;
}

/// "Turn off" while the panel of "Reset" is open: it answers at once.
#[tokio::test]
async fn turn_off_while_the_reset_panel_is_open_acts_at_once() {
    let rig = Rig::new();
    rig.turned_on().await;
    let service = rig.start().await;
    rig.os.hold_reset();
    let reset = {
        let service = Arc::clone(&service);
        tokio::spawn(async move { service.change(RemoteAccessChange::Reset).await })
    };
    wait_until(|| rig.os.calls().contains(&OsCall::AskReset)).await;
    tokio::time::timeout(AT_ONCE, service.change(RemoteAccessChange::TurnOff))
        .await
        .expect("Turn off waited for the panel")
        .unwrap();
    assert_eq!(service.state(), RemoteState::Off);
    assert!(!service.has_endpoint());
    rig.os.release(Answer::DoNotAllow);
    reset.await.unwrap().unwrap();
    assert!(service.idle(WAIT).await);
    wait_until(|| !rig.settings().on).await;
    off_now_and_at_the_next_start(&rig, &service).await;
}

/// The stop of the app does not wait for a change that waits for the key
/// store or for a panel.
#[tokio::test]
async fn the_stop_does_not_wait_for_a_change_that_waits() {
    // A "Turn on" that waits for the key store.
    let rig = Rig::new();
    let service = rig.start().await;
    rig.held.hold_reads();
    let on = {
        let service = Arc::clone(&service);
        tokio::spawn(async move { service.change(RemoteAccessChange::TurnOn).await })
    };
    rig.held.until_waiting().await;
    assert!(
        tokio::time::timeout(AT_ONCE, ai_chatrooms::remote::stop_service(&service))
            .await
            .expect("the stop waited for Turn on")
    );
    rig.held.release();
    let _ = on.await.unwrap();
    assert!(!service.has_endpoint());

    // The panel of "Reset".
    let rig = Rig::new();
    rig.turned_on().await;
    let service = rig.start().await;
    rig.os.hold_reset();
    let reset = {
        let service = Arc::clone(&service);
        tokio::spawn(async move { service.change(RemoteAccessChange::Reset).await })
    };
    wait_until(|| rig.os.calls().contains(&OsCall::AskReset)).await;
    assert!(
        tokio::time::timeout(AT_ONCE, ai_chatrooms::remote::stop_service(&service))
            .await
            .expect("the stop waited for the panel")
    );
    assert!(!service.has_endpoint());
    rig.os.release(Answer::DoNotAllow);
    reset.await.unwrap().unwrap();
}

// ---------------------------------------------------------------------------
// The mark "off" and the counter (R2-P3-1 and R2-P3-2)

/// A mark that cannot be removed (here a folder with a file in it, made by
/// another program): "Turn on" answers an error that names the file and
/// what to do, and remote access does not turn on.
#[tokio::test]
async fn turn_on_with_a_mark_that_cannot_be_removed_says_why() {
    let rig = Rig::new();
    let mark = rig.dir.path().join(file::OFF_FILE);
    std::fs::create_dir(&mark).unwrap();
    std::fs::write(mark.join("x"), b"x").unwrap();
    let service = rig.start().await;
    assert_eq!(service.state(), RemoteState::Off);
    let error = service
        .change(RemoteAccessChange::TurnOn)
        .await
        .unwrap_err();
    assert_eq!(error.kind, ai_chatrooms::error::ErrorKind::Io);
    assert!(error.message.contains(file::OFF_FILE), "{}", error.message);
    assert!(error.message.contains("Remove"), "{}", error.message);
    assert_eq!(
        service.state(),
        RemoteState::Failed {
            reason: Reason::EndpointFailed
        }
    );
    assert!(!service.has_endpoint());
    // The mark stays, so the "off" before the "Turn on" holds: the next
    // write says off.
    service
        .change(RemoteAccessChange::StayAwake {
            value: StayAwake::Never,
        })
        .await
        .unwrap();
    assert!(!rig.settings().on);
    service.stop().await;
}

/// "Turn off" while a "Turn on" binds its endpoint: no endpoint, the "Turn
/// on" answers `conflict`, and the mark holds.
#[tokio::test]
async fn turn_off_during_the_bind_of_turn_on_leaves_no_endpoint() {
    let rig = Rig::new();
    rig.turned_on().await;
    let service = rig.start().await;
    service.change(RemoteAccessChange::TurnOff).await.unwrap();
    let hold = service.hold_bind().unwrap();
    let on = {
        let service = Arc::clone(&service);
        tokio::spawn(async move { service.change(RemoteAccessChange::TurnOn).await })
    };
    wait_until(|| service.binds_waiting() > 0).await;
    assert_eq!(service.state(), RemoteState::Starting);
    tokio::time::timeout(AT_ONCE, service.change(RemoteAccessChange::TurnOff))
        .await
        .expect("Turn off waited for the bind")
        .unwrap();
    drop(hold);
    let error = tokio::time::timeout(WAIT, on)
        .await
        .unwrap()
        .unwrap()
        .unwrap_err();
    assert_eq!(error.kind, ai_chatrooms::error::ErrorKind::Conflict);
    assert!(service.idle(WAIT).await);
    wait_until(|| !rig.settings().on).await;
    off_now_and_at_the_next_start(&rig, &service).await;
}

/// "Turn on" removes the mark only after its check of the file passed: a
/// check that fails leaves the mark.
#[tokio::test]
async fn turn_on_keeps_the_mark_until_its_check_passes() {
    let rig = Rig::new();
    rig.turned_on().await;
    let service = rig.start().await;
    service.change(RemoteAccessChange::TurnOff).await.unwrap();
    service.stop().await;
    assert!(file::off_marked(rig.dir.path()));
    rig.store.fail_reads(Some(fault(StoreFault::Locked)));
    let service = rig.start().await;
    assert_eq!(service.state(), RemoteState::Off);
    service.change(RemoteAccessChange::TurnOn).await.unwrap();
    assert_eq!(
        service.state(),
        RemoteState::Failed {
            reason: Reason::KeyStoreLocked
        }
    );
    assert!(file::off_marked(rig.dir.path()));
    service.stop().await;
}

/// After a counter that the key store did not take, the next write first
/// gives the store the counter of the file. So the copy of the file between
/// the two changes does not pass the check after the second change.
#[tokio::test]
async fn the_write_after_a_store_that_is_behind_catches_up_first() {
    let rig = Rig::new();
    let phone = on_with_a_phone(&rig).await;
    let service = rig.start().await;
    rig.store.fail_writes(Some(fault(StoreFault::Refused)));
    service.revoke_phone(&phone).await.unwrap_err();
    let between = rig.bytes();
    rig.store.fail_writes(None);
    service
        .change(RemoteAccessChange::StayAwake {
            value: StayAwake::Never,
        })
        .await
        .unwrap();
    service.stop().await;
    std::fs::write(rig.path(), &between).unwrap();
    stays_off(&rig, Reason::SettingsChanged).await;
}

/// A confirmed phone gets its `Welcome` while another change holds the lock
/// (here a counter write that waits for a panel of the key store).
#[tokio::test]
async fn a_confirmed_phone_does_not_wait_for_the_lock() {
    let rig = Rig::new();
    rig.turned_on().await;
    let device = SecretKey::generate();
    let mut settings = rig.settings();
    settings.phones.push(file::PhoneEntry {
        key: hex::encode(device.public().as_bytes()),
        name: "Known".to_owned(),
        paired_at: 1,
        confirmed: true,
    });
    rig.write_signed(&settings);
    let service = rig.start().await;
    assert_eq!(service.state(), RemoteState::On);
    rig.held.hold_writes();
    let change = {
        let service = Arc::clone(&service);
        tokio::spawn(async move {
            service
                .change(RemoteAccessChange::StayAwake {
                    value: StayAwake::Never,
                })
                .await
        })
    };
    rig.held.until_waiting().await;
    let phone = endpoint(device).await;
    let link = test_phone::connect(
        &phone,
        service.endpoint_addr().unwrap(),
        APP,
        Duration::from_secs(3),
    )
    .await;
    rig.held.release();
    let link = link.expect("the phone waited for the lock");
    assert!(
        matches!(
            link.welcome,
            aichatrooms_remote::wire::FromComputer::Welcome { .. }
        ),
        "{:?}",
        link.welcome
    );
    change.await.unwrap().unwrap();
    phone.close().await;
    service.stop().await;
}

// ---------------------------------------------------------------------------
// A change of a phone session is whole (P2-1 of the review of PR #595)

/// The rig of a test of a session change: remote access on, and `phones`
/// in the file with their device keys.
async fn on_with_phones(rig: &Rig, phones: &[(&SecretKey, &str, bool)]) -> Arc<RemoteService> {
    rig.turned_on().await;
    let mut settings = rig.settings();
    for (device, name, confirmed) in phones {
        settings.phones.push(file::PhoneEntry {
            key: hex::encode(device.public().as_bytes()),
            name: (*name).to_owned(),
            paired_at: now_ms(),
            confirmed: *confirmed,
        });
    }
    rig.write_signed(&settings);
    let service = rig.start().await;
    assert_eq!(service.state(), RemoteState::On);
    service
}

fn now_ms() -> i64 {
    i64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis(),
    )
    .unwrap()
}

/// "Turn off" while the write of a session change waits in the key store
/// (`cut` is the file of that write). After the release: the change ran to
/// its end, then the file says off; the file, the counter of the store and
/// the page agree; and the file of the cut write and the last file do not
/// have the same counter.
async fn turn_off_during_a_session_write(rig: &Rig, service: &RemoteService) -> Settings {
    rig.held.until_waiting().await;
    let cut = rig.settings();
    assert_eq!(cut.counter, rig.counter_in_store() + 1);
    tokio::time::timeout(AT_ONCE, service.change(RemoteAccessChange::TurnOff))
        .await
        .expect("Turn off waited for the session change")
        .unwrap();
    assert_eq!(service.state(), RemoteState::Off);
    assert!(!service.has_endpoint());
    release_and_settle(rig, service).await;
    wait_until(|| !rig.settings().on).await;
    assert!(service.idle(WAIT).await);
    let last = rig.settings();
    assert_eq!(
        last.counter,
        rig.counter_in_store(),
        "the store and the file"
    );
    assert_ne!(last.counter, cut.counter, "two files with one counter");
    let page: Vec<(String, bool)> = service
        .view()
        .phones
        .iter()
        .map(|phone| (phone.key.clone(), phone.confirmed))
        .collect();
    let in_file: Vec<(String, bool)> = last
        .phones
        .iter()
        .map(|phone| (phone.key[..8].to_owned(), phone.confirmed))
        .collect();
    assert_eq!(page, in_file, "the page and the file");
    last
}

/// "Turn off" while the confirm of the first connection of a phone writes:
/// the phone stays confirmed.
#[tokio::test]
async fn turn_off_during_the_confirm_of_a_first_connection_keeps_it() {
    let rig = Rig::new();
    let device = SecretKey::generate();
    let service = on_with_phones(&rig, &[(&device, "New", false)]).await;
    rig.held.hold_writes();
    let phone = endpoint(device.clone()).await;
    let addr = service.endpoint_addr().unwrap();
    let link = tokio::spawn(async move {
        let _ = test_phone::connect(&phone, addr, APP, WAIT).await;
        phone.close().await;
    });
    let last = turn_off_during_a_session_write(&rig, &service).await;
    let key = hex::encode(device.public().as_bytes());
    assert!(
        last.phones
            .iter()
            .any(|entry| entry.key == key && entry.confirmed),
        "{:?}",
        last.phones
    );
    link.await.unwrap();
    service.stop().await;
}

/// "Turn off" while the `Unpair` of a phone writes: the phone stays out.
#[tokio::test]
async fn turn_off_during_an_unpair_keeps_the_phone_out() {
    let rig = Rig::new();
    let device = SecretKey::generate();
    let service = on_with_phones(&rig, &[(&device, "Known", true)]).await;
    let phone = endpoint(device.clone()).await;
    let mut link = test_phone::connect(&phone, service.endpoint_addr().unwrap(), APP, WAIT)
        .await
        .unwrap();
    rig.held.hold_writes();
    link.send(&FromPhone::Unpair).await.unwrap();
    let last = turn_off_during_a_session_write(&rig, &service).await;
    assert!(last.phones.is_empty(), "{:?}", last.phones);
    phone.close().await;
    service.stop().await;
}

/// "Turn off" while a `RemovePhone` of a phone writes: the removed phone
/// stays out, and the phone that sent it stays in.
#[tokio::test]
async fn turn_off_during_a_remove_phone_keeps_the_phone_out() {
    let rig = Rig::new();
    let sender = SecretKey::generate();
    let lost = SecretKey::generate();
    let service = on_with_phones(&rig, &[(&sender, "Mine", true), (&lost, "Lost", true)]).await;
    let phone = endpoint(sender.clone()).await;
    let mut link = test_phone::connect(&phone, service.endpoint_addr().unwrap(), APP, WAIT)
        .await
        .unwrap();
    rig.held.hold_writes();
    let lost_short = hex::encode(lost.public().as_bytes())[..8].to_owned();
    let id = new_request_id().unwrap();
    link.send(&FromPhone::RemovePhone {
        phone: lost_short.clone(),
        confirmation: Confirmation::for_remove_phone(&id, &lost_short),
    })
    .await
    .unwrap();
    let last = turn_off_during_a_session_write(&rig, &service).await;
    let names: Vec<&str> = last
        .phones
        .iter()
        .map(|entry| entry.name.as_str())
        .collect();
    assert_eq!(names, ["Mine"]);
    phone.close().await;
    service.stop().await;
}

/// "Turn off" while the "Allow" of a pairing writes the new phone: the file,
/// the store and the page agree.
#[tokio::test]
async fn turn_off_during_the_write_of_a_new_phone_keeps_the_file_whole() {
    let rig = Rig::new();
    rig.turned_on().await;
    let service = rig.start().await;
    let device = SecretKey::generate();
    let text = service.begin_pairing().await.unwrap().pairing.unwrap().text;
    let phone = endpoint(test_phone::pairing_key(&text).unwrap()).await;
    let hello = test_phone::hello(
        &test_phone::secret_hex(&text).unwrap(),
        "New",
        &hex::encode(device.public().as_bytes()),
        APP,
    );
    rig.held.hold_writes();
    let addr = service.endpoint_addr().unwrap();
    let pairing = tokio::spawn(async move {
        let _ = test_phone::pair(&phone, addr, &hello, WAIT).await;
        phone.close().await;
    });
    let last = turn_off_during_a_session_write(&rig, &service).await;
    let names: Vec<&str> = last
        .phones
        .iter()
        .map(|entry| entry.name.as_str())
        .collect();
    assert_eq!(names, ["New"]);
    pairing.await.unwrap();
    service.stop().await;
}

// ---------------------------------------------------------------------------
// "Turn on" and the later write of "Turn off" (P3-1, P3-2 and P3-4)

/// The order "Turn on", "Turn off", "Turn on", "Turn off", with held
/// writes, so that the second "Turn on" still waits for the lock at the
/// second "Turn off". A "Turn off" wins over each "Turn on" that was called
/// before it: both "Turn on" answer `conflict`, the second asks no
/// question, and the end is off, with the mark, now and at the next start.
/// The same for each answer that the question would get.
#[tokio::test]
async fn turn_on_turn_off_turn_on_turn_off_ends_off() {
    for answer in [Answer::Allow, Answer::DoNotAllow] {
        let rig = Rig::new();
        rig.turned_on().await;
        let service = rig.start().await;
        service.change(RemoteAccessChange::TurnOff).await.unwrap();
        rig.held.hold_writes();
        let first = {
            let service = Arc::clone(&service);
            tokio::spawn(async move { service.change(RemoteAccessChange::TurnOn).await })
        };
        rig.held.until_waiting().await;
        // The answer that a question of the second "Turn on" would get.
        rig.os.answer_turn_on(answer);
        tokio::time::timeout(AT_ONCE, service.change(RemoteAccessChange::TurnOff))
            .await
            .expect("the first Turn off waited")
            .unwrap();
        let second = {
            let service = Arc::clone(&service);
            tokio::spawn(async move { service.change(RemoteAccessChange::TurnOn).await })
        };
        // The second "Turn on" waits for the lock.
        tokio::time::sleep(Duration::from_millis(200)).await;
        tokio::time::timeout(AT_ONCE, service.change(RemoteAccessChange::TurnOff))
            .await
            .expect("the second Turn off waited")
            .unwrap();
        release_and_settle(&rig, &service).await;
        for (name, on) in [("first", first), ("second", second)] {
            let error = on.await.unwrap().unwrap_err();
            assert_eq!(
                error.kind,
                ai_chatrooms::error::ErrorKind::Conflict,
                "{name} {answer:?}"
            );
        }
        let questions = rig
            .os
            .calls()
            .iter()
            .filter(|call| **call == OsCall::AskTurnOn)
            .count();
        // One question for the start of the rig, one for the first "Turn on".
        assert_eq!(questions, 2, "{answer:?}");
        assert!(service.idle(WAIT).await);
        wait_until(|| !rig.settings().on).await;
        off_now_and_at_the_next_start(&rig, &service).await;
    }
}

/// "Turn off" while a "Turn on" binds an endpoint that then fails: the
/// state stays `off`, not `failed`.
#[tokio::test]
async fn a_bind_that_fails_after_turn_off_leaves_the_state_off() {
    let rig = Rig::new();
    rig.turned_on().await;
    let fail = Arc::new(AtomicBool::new(false));
    let failing = Arc::clone(&fail);
    let net = NetConfig::custom(Arc::new(move |_| {
        if failing.load(Ordering::SeqCst) {
            // A documentation address that no interface has: the bind fails
            // before any packet goes out.
            if let Ok(builder) = iroh::Endpoint::builder(iroh::endpoint::presets::Minimal)
                .clear_address_lookup()
                .relay_mode(iroh::RelayMode::Disabled)
                .clear_ip_transports()
                .bind_addr((std::net::Ipv4Addr::new(192, 0, 2, 1), 0))
            {
                return builder;
            }
        }
        loopback_builder()
    }));
    let settings = settings_with(rig.dir.path(), rig.held.clone()).await;
    let service = RemoteService::start_with(
        Parts {
            events: Arc::new(RecordingSink::new()),
            net,
            limits: Limits::default(),
            app_version: APP.to_owned(),
            computer_name: "Desk".to_owned(),
            os: Some(rig.os.clone()),
            system_warning: None,
        },
        settings,
    );
    assert_eq!(service.settled(WAIT).await, RemoteState::On);
    service.change(RemoteAccessChange::TurnOff).await.unwrap();
    fail.swap(true, Ordering::SeqCst);
    let hold = service.hold_bind().unwrap();
    let on = {
        let service = Arc::clone(&service);
        tokio::spawn(async move { service.change(RemoteAccessChange::TurnOn).await })
    };
    wait_until(|| service.binds_waiting() > 0).await;
    tokio::time::timeout(AT_ONCE, service.change(RemoteAccessChange::TurnOff))
        .await
        .expect("Turn off waited for the bind")
        .unwrap();
    drop(hold);
    let error = tokio::time::timeout(WAIT, on)
        .await
        .unwrap()
        .unwrap()
        .unwrap_err();
    assert_eq!(error.kind, ai_chatrooms::error::ErrorKind::Conflict);
    assert!(service.idle(WAIT).await);
    assert_eq!(service.state(), RemoteState::Off);
    assert!(!service.has_endpoint());
    assert!(file::off_marked(rig.dir.path()));
    service.stop().await;
}

/// A caller that drops its call of `change` during the write (a time limit
/// drops the future): the change still runs to its end. The file, the
/// store and the page agree, and the next write gets a new counter.
#[tokio::test]
async fn a_change_whose_caller_stops_waiting_still_ends() {
    let rig = Rig::new();
    rig.turned_on().await;
    let service = rig.start().await;
    let before = rig.settings().counter;
    rig.held.hold_writes();
    let dropped = tokio::time::timeout(
        Duration::from_millis(300),
        service.change(RemoteAccessChange::StayAwake {
            value: StayAwake::Never,
        }),
    )
    .await;
    assert!(dropped.is_err(), "the change did not wait");
    release_and_settle(&rig, &service).await;
    let cut = rig.settings();
    assert_eq!(cut.counter, before + 1);
    assert_eq!(cut.stay_awake, StayAwake::Never);
    assert_eq!(rig.counter_in_store(), cut.counter);
    assert_eq!(service.view().stay_awake, StayAwake::Never);
    service
        .change(RemoteAccessChange::StayAwake {
            value: StayAwake::WhileRemoteAccessIsOn,
        })
        .await
        .unwrap();
    assert_eq!(rig.settings().counter, before + 2);
    assert_eq!(rig.counter_in_store(), before + 2);
    service.stop().await;
}

/// After a "Turn off" with a file that was not checked, "Turn on" does not
/// bring back "Start at login" of the old file.
#[tokio::test]
async fn turn_on_after_an_unchecked_turn_off_has_no_start_at_login() {
    let rig = Rig::new();
    rig.turned_on().await;
    let service = rig.start().await;
    service
        .change(RemoteAccessChange::StartAtLogin { on: true })
        .await
        .unwrap();
    service.stop().await;
    rig.store.fail_reads(Some(fault(StoreFault::Locked)));
    let service = rig.start().await;
    service.change(RemoteAccessChange::TurnOff).await.unwrap();
    rig.store.fail_reads(None);
    service.change(RemoteAccessChange::TurnOn).await.unwrap();
    assert_eq!(service.state(), RemoteState::On);
    assert!(!service.view().start_at_login);
    assert!(!rig.settings().start_at_login);
    service.stop().await;
}

/// A "Turn off" overtakes a "Turn on" in its read of the key store: the
/// page never shows "Start at login" of the file while off. And when the
/// write of a "Turn on" fails, the "off" before it still holds for each
/// later write.
#[tokio::test]
async fn the_page_and_the_writes_stay_off_after_an_overtaken_or_failed_turn_on() {
    let rig = Rig::new();
    rig.turned_on().await;
    let service = rig.start().await;
    service
        .change(RemoteAccessChange::StartAtLogin { on: true })
        .await
        .unwrap();
    service.stop().await;
    rig.store.fail_reads(Some(fault(StoreFault::Locked)));
    let service = rig.start().await;
    service.change(RemoteAccessChange::TurnOff).await.unwrap();
    rig.store.fail_reads(None);
    rig.held.hold_reads();
    let on = {
        let service = Arc::clone(&service);
        tokio::spawn(async move { service.change(RemoteAccessChange::TurnOn).await })
    };
    rig.held.until_waiting().await;
    tokio::time::timeout(AT_ONCE, service.change(RemoteAccessChange::TurnOff))
        .await
        .expect("Turn off waited")
        .unwrap();
    release_and_settle(&rig, &service).await;
    on.await.unwrap().unwrap_err();
    assert_eq!(service.state(), RemoteState::Off);
    assert!(!service.view().start_at_login, "{:?}", service.view());

    // A "Turn on" whose write fails (a folder in the place of the
    // temporary file), then a change that writes: the file says off.
    let temp = rig.dir.path().join(format!("{}.tmp", file::FILE));
    std::fs::create_dir(&temp).unwrap();
    service
        .change(RemoteAccessChange::TurnOn)
        .await
        .unwrap_err();
    assert!(!service.view().start_at_login);
    std::fs::remove_dir(&temp).unwrap();
    service
        .change(RemoteAccessChange::StayAwake {
            value: StayAwake::Never,
        })
        .await
        .unwrap();
    let settings = rig.settings();
    assert!(!settings.on && !settings.start_at_login, "{settings:?}");
    assert!(file::off_marked(rig.dir.path()));
    service.stop().await;
}

/// "Turn off" while the question of "Turn on" is open: the "Turn on"
/// answers `conflict`, the state is `off` (never stays `starting`), and a
/// later "Turn on" works with no restart. The same with a key store that
/// fails after the question.
#[tokio::test]
async fn turn_off_during_the_turn_on_question_wins_and_turn_on_works_again() {
    for store_fails in [false, true] {
        let rig = Rig::new();
        let service = rig.start().await;
        rig.os.hold_turn_on();
        let on = {
            let service = Arc::clone(&service);
            tokio::spawn(async move { service.change(RemoteAccessChange::TurnOn).await })
        };
        wait_until(|| rig.os.calls().contains(&OsCall::AskTurnOn)).await;
        tokio::time::timeout(AT_ONCE, service.change(RemoteAccessChange::TurnOff))
            .await
            .expect("Turn off waited for the question")
            .unwrap();
        if store_fails {
            rig.store.fail_reads(Some(fault(StoreFault::Locked)));
        }
        rig.os.release(Answer::Allow);
        let error = on.await.unwrap().unwrap_err();
        assert_eq!(error.kind, ai_chatrooms::error::ErrorKind::Conflict);
        assert_eq!(
            service.state(),
            RemoteState::Off,
            "store fails {store_fails}"
        );
        assert!(!service.has_endpoint());
        rig.store.fail_reads(None);
        service.change(RemoteAccessChange::TurnOn).await.unwrap();
        assert_eq!(service.state(), RemoteState::On);
        service.stop().await;
    }
}

/// "Turn off" while the write of "Turn on" waits for the key store: the
/// "Turn on" answers `conflict`, the mark stays, and the file says off.
#[tokio::test]
async fn turn_off_during_the_write_of_turn_on_keeps_the_mark() {
    let rig = Rig::new();
    rig.turned_on().await;
    let service = rig.start().await;
    service.change(RemoteAccessChange::TurnOff).await.unwrap();
    rig.held.hold_writes();
    let on = {
        let service = Arc::clone(&service);
        tokio::spawn(async move { service.change(RemoteAccessChange::TurnOn).await })
    };
    rig.held.until_waiting().await;
    tokio::time::timeout(AT_ONCE, service.change(RemoteAccessChange::TurnOff))
        .await
        .expect("Turn off waited for the write of Turn on")
        .unwrap();
    release_and_settle(&rig, &service).await;
    let error = on.await.unwrap().unwrap_err();
    assert_eq!(error.kind, ai_chatrooms::error::ErrorKind::Conflict);
    wait_until(|| !rig.settings().on).await;
    off_now_and_at_the_next_start(&rig, &service).await;
}

// ---------------------------------------------------------------------------
// Start at login: the OS is the record (section 13.2; issue #624). The login
// item is the one of `ScriptedOs`: no test touches a login item of the
// machine.

/// The handle of the page for `service`: its read of the view reads the OS.
fn page(service: &Arc<RemoteService>) -> RemoteAccess {
    let access = RemoteAccess::default();
    access.attach(Arc::clone(service)).unwrap();
    access
}

/// A service that is on, with the switch "Start at login" turned on by the
/// user: the one write of the login item.
async fn on_with_start_at_login(rig: &Rig) -> Arc<RemoteService> {
    rig.turned_on().await;
    let service = rig.start().await;
    assert_eq!(service.state(), RemoteState::On);
    let view = service
        .change(RemoteAccessChange::StartAtLogin { on: true })
        .await
        .unwrap();
    assert!(view.start_at_login && !view.start_at_login_unknown);
    assert!(rig.os.login_item_now());
    assert_eq!(rig.os.login_writes(), [true]);
    service
}

/// The user removed the login item in the settings of the OS: the page shows
/// it off, the settings of the app follow, and the app does not add it
/// again (not at a read, not at a change of another setting).
#[tokio::test]
async fn the_os_says_off_while_the_record_says_on() {
    let rig = Rig::new();
    let service = on_with_start_at_login(&rig).await;
    rig.os.set_login_item_by_hand(false);
    let view = page(&service).read_view().await;
    assert!(
        !view.start_at_login && !view.start_at_login_unknown,
        "{view:?}"
    );
    service
        .change(RemoteAccessChange::StayAwake {
            value: StayAwake::Never,
        })
        .await
        .unwrap();
    assert!(!rig.settings().start_at_login, "the file follows the OS");
    assert!(!page(&service).read_view().await.start_at_login);
    assert_eq!(rig.os.login_writes(), [true], "no write but the switch");
    assert!(!rig.os.login_item_now());
    service.stop().await;
}

/// The OS has the login item while the settings of the app say off: the
/// page shows it on, and the settings follow. Nothing is written.
#[tokio::test]
async fn the_os_says_on_while_the_record_says_off() {
    let rig = Rig::new();
    rig.turned_on().await;
    let service = rig.start().await;
    assert!(!service.view().start_at_login);
    rig.os.set_login_item_by_hand(true);
    let view = page(&service).read_view().await;
    assert!(
        view.start_at_login && !view.start_at_login_unknown,
        "{view:?}"
    );
    service
        .change(RemoteAccessChange::StayAwake {
            value: StayAwake::Never,
        })
        .await
        .unwrap();
    assert!(rig.settings().start_at_login, "the file follows the OS");
    assert!(rig.os.login_writes().is_empty());
    service.stop().await;
}

/// The OS does not answer: the page says so and shows the last value that
/// the app knows; nothing is written for it; the switch still works.
#[tokio::test]
async fn the_os_cannot_answer() {
    let rig = Rig::new();
    let service = on_with_start_at_login(&rig).await;
    rig.os.fail_login_item(true);
    let view = page(&service).read_view().await;
    assert!(
        view.start_at_login && view.start_at_login_unknown,
        "{view:?}"
    );
    assert_eq!(
        rig.os.login_writes(),
        [true],
        "a failed read writes nothing"
    );
    let view = service
        .change(RemoteAccessChange::StartAtLogin { on: false })
        .await
        .unwrap();
    assert!(!view.start_at_login, "{view:?}");
    assert!(view.start_at_login_unknown, "{view:?}");
    assert_eq!(rig.os.login_writes(), [true, false]);
    assert!(!rig.os.login_item_now());
    rig.os.fail_login_item(false);
    let view = page(&service).read_view().await;
    assert!(
        !view.start_at_login && !view.start_at_login_unknown,
        "{view:?}"
    );
    service.stop().await;
}

/// A start of the app and a "Turn on" write nothing to the OS, also when
/// the file says "start at login" and the user removed the item.
#[tokio::test]
async fn a_start_and_a_turn_on_write_nothing() {
    let rig = Rig::new();
    let service = on_with_start_at_login(&rig).await;
    service.stop().await;
    rig.os.set_login_item_by_hand(false);
    assert!(rig.settings().start_at_login && rig.settings().on);

    // A start with remote access on.
    let service = rig.start().await;
    assert_eq!(service.state(), RemoteState::On);
    assert!(!page(&service).read_view().await.start_at_login);
    service.stop().await;

    // A start with remote access off, then "Turn on", with a file that
    // still says "start at login".
    let mut settings = rig.settings();
    settings.on = false;
    settings.start_at_login = true;
    rig.write_signed(&settings);
    let service = rig.start().await;
    assert_eq!(service.state(), RemoteState::Off);
    service.change(RemoteAccessChange::TurnOn).await.unwrap();
    assert_eq!(service.state(), RemoteState::On);
    assert!(!page(&service).read_view().await.start_at_login);
    assert_eq!(rig.os.login_writes(), [true], "only the switch wrote");
    assert!(!rig.os.login_item_now());
    service.stop().await;
}

/// Only a change of the user writes: the switch, and "Turn off" at the
/// computer, which turns the switch off with remote access. A refused write
/// answers an error, and the settings do not change.
#[tokio::test]
async fn only_a_change_of_the_user_writes() {
    let rig = Rig::new();
    let service = on_with_start_at_login(&rig).await;
    rig.os.refuse_login_writes(true);
    let error = service
        .change(RemoteAccessChange::StartAtLogin { on: false })
        .await
        .unwrap_err();
    assert_eq!(error.kind, ai_chatrooms::error::ErrorKind::Io);
    assert_eq!(error.message, NOT_CHANGED);
    assert!(rig.settings().start_at_login, "the settings did not change");
    let view = page(&service).read_view().await;
    assert!(
        view.start_at_login && !view.start_at_login_unknown,
        "{view:?}"
    );
    rig.os.refuse_login_writes(false);
    service.change(RemoteAccessChange::TurnOff).await.unwrap();
    wait_until(|| !rig.os.login_item_now()).await;
    wait_until(|| !service.view().start_at_login).await;
    assert_eq!(rig.os.login_writes(), [true, false, false]);
    service.stop().await;
}

/// Before the check of the file (a key store that does not answer), the
/// page still shows what the OS says, and the start writes nothing.
#[tokio::test]
async fn the_os_answers_before_the_check_of_the_file() {
    let rig = Rig::new();
    rig.turned_on().await;
    rig.os.set_login_item_by_hand(true);
    rig.store.fail_reads(Some(fault(StoreFault::Locked)));
    let service = rig.start().await;
    let view = page(&service).read_view().await;
    assert!(!view.checked, "{view:?}");
    assert!(
        view.start_at_login && !view.start_at_login_unknown,
        "{view:?}"
    );
    assert!(rig.os.login_writes().is_empty());
    rig.store.fail_reads(None);
    service.stop().await;
}

/// "Reset" removes the login item: the switch turns off with remote access
/// (review of PR #630, P2-3).
#[tokio::test]
async fn reset_removes_the_login_item() {
    let rig = Rig::new();
    let service = on_with_start_at_login(&rig).await;
    service.change(RemoteAccessChange::Reset).await.unwrap();
    assert_eq!(service.state(), RemoteState::Off);
    wait_until(|| !rig.os.login_item_now()).await;
    assert_eq!(rig.os.login_writes(), [true, false]);
    service.stop().await;
}

/// While remote access is off and the OS still has the item (a removal that
/// failed), the switch "off" works and removes it; "on" gives `conflict`
/// (review of PR #630, P2-3).
#[tokio::test]
async fn the_switch_off_works_while_remote_access_is_off() {
    let rig = Rig::new();
    let service = on_with_start_at_login(&rig).await;
    rig.os.refuse_login_writes(true);
    service.change(RemoteAccessChange::TurnOff).await.unwrap();
    wait_until(|| rig.os.login_writes().len() == 2).await;
    rig.os.refuse_login_writes(false);
    let view = page(&service).read_view().await;
    assert_eq!(view.state, RemoteState::Off);
    assert!(view.start_at_login, "on while off: {view:?}");
    let error = service
        .change(RemoteAccessChange::StartAtLogin { on: true })
        .await
        .unwrap_err();
    assert_eq!(error.kind, ai_chatrooms::error::ErrorKind::Conflict);
    let view = service
        .change(RemoteAccessChange::StartAtLogin { on: false })
        .await
        .unwrap();
    assert!(!view.start_at_login, "{view:?}");
    assert!(!rig.os.login_item_now());
    assert_eq!(rig.os.login_writes(), [true, false, false]);
    service.stop().await;
}

/// The switch "on" while a "Turn off" comes: the removal of the "Turn off"
/// reaches the OS first, then the write "on" ends. The switch writes "off"
/// again, so the item never stays on while remote access is off (review of
/// PR #630, P2-2). The fake holds the write "on" to make this order.
#[tokio::test]
async fn a_turn_off_during_the_write_on_leaves_no_item() {
    let rig = Rig::new();
    rig.turned_on().await;
    let service = rig.start().await;
    rig.os.hold_login_writes_of(true);
    let switch = {
        let service = Arc::clone(&service);
        tokio::spawn(async move {
            service
                .change(RemoteAccessChange::StartAtLogin { on: true })
                .await
        })
    };
    wait_until(|| rig.os.login_writes() == [true]).await;
    tokio::time::timeout(AT_ONCE, service.change(RemoteAccessChange::TurnOff))
        .await
        .expect("Turn off waited for the switch")
        .unwrap();
    // The removal of the "Turn off" reaches the OS while the write "on"
    // still waits.
    wait_until(|| rig.os.login_writes() == [true, false]).await;
    rig.os.release_login();
    switch.await.unwrap().unwrap();
    assert_eq!(service.state(), RemoteState::Off);
    assert_eq!(rig.os.login_writes(), [true, false, false]);
    assert!(!rig.os.login_item_now(), "the item stays off");
    assert!(!page(&service).read_view().await.start_at_login);
    service.stop().await;
}

/// A read that began before a change of the user keeps nothing: its old
/// answer does not replace the answer after the change (review of PR #630,
/// P3-1).
#[tokio::test]
async fn an_old_read_does_not_replace_the_answer_after_a_change() {
    let rig = Rig::new();
    rig.turned_on().await;
    let service = rig.start().await;
    rig.os.hold_next_login_read();
    let old = {
        let access = page(&service);
        tokio::spawn(async move { access.read_view().await })
    };
    wait_until(|| rig.os.login_calls() == [LoginCall::Read]).await;
    let view = service
        .change(RemoteAccessChange::StartAtLogin { on: true })
        .await
        .unwrap();
    assert!(view.start_at_login, "{view:?}");
    rig.os.release_login();
    let _ = old.await.unwrap();
    assert!(service.view().start_at_login, "{:?}", service.view());
    service.stop().await;
}

/// A refused write reads the OS again, so the view shows what the OS says
/// with no other read of the page (review of PR #630, P3-1).
#[tokio::test]
async fn a_refused_write_shows_what_the_os_says() {
    let rig = Rig::new();
    let service = on_with_start_at_login(&rig).await;
    rig.os.set_login_item_by_hand(false);
    rig.os.refuse_login_writes(true);
    let error = service
        .change(RemoteAccessChange::StartAtLogin { on: true })
        .await
        .unwrap_err();
    assert_eq!(error.message, NOT_CHANGED);
    assert!(!service.view().start_at_login, "{:?}", service.view());
    service.stop().await;
}

/// A write with no answer in time says so: the change can still happen
/// (review of PR #630, P3-2).
#[tokio::test]
async fn a_write_with_no_answer_says_that_it_can_still_happen() {
    let rig = Rig::new();
    rig.turned_on().await;
    let service = rig.start().await;
    rig.os.login_writes_get_no_answer(true);
    let error = service
        .change(RemoteAccessChange::StartAtLogin { on: true })
        .await
        .unwrap_err();
    assert_eq!(error.kind, ai_chatrooms::error::ErrorKind::Io);
    assert_eq!(error.message, NO_ANSWER);
    assert!(
        !rig.settings().start_at_login,
        "the settings did not change"
    );
    service.stop().await;
}

/// The OS took the change and only remote.json was not written: the answer
/// is success, and the page shows the OS (review of PR #630, P3-5).
#[tokio::test]
async fn a_failed_write_of_the_settings_after_the_os_write_is_no_error() {
    let rig = Rig::new();
    rig.turned_on().await;
    let service = rig.start().await;
    let temp = rig.dir.path().join(format!("{}.tmp", file::FILE));
    std::fs::create_dir(&temp).unwrap();
    let view = service
        .change(RemoteAccessChange::StartAtLogin { on: true })
        .await
        .unwrap();
    std::fs::remove_dir(&temp).unwrap();
    assert!(view.start_at_login, "{view:?}");
    assert!(rig.os.login_item_now());
    assert!(!rig.settings().start_at_login, "the file was not written");
    service.stop().await;
}

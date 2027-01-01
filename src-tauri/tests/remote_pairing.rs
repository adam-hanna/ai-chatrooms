//! The pairing of a phone with the computer (`docs/design-phone.md`,
//! sections 8.1 to 8.5 and 21.1): each step, each wrong order, each time
//! limit, two phones at the same time, the lost last answer, the device that
//! loses the race, a name with format and direction characters, and the
//! session of a paired phone up to its `Welcome`.
//!
//! Each endpoint binds to 127.0.0.1 with no relay and no lookup. The phone
//! side is raw frames (`remote::pairing::test_phone`). The OS side is the
//! stand-in `ScriptedOs`: no test opens a real panel. The key store is the
//! store in memory. The time limits are short `Limits`, so no test waits
//! 10 s or 5 minutes.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use ai_chatrooms::events::RecordingSink;
use ai_chatrooms::remote::endpoint::{Limits, NetConfig, loopback_builder};
use ai_chatrooms::remote::notices::{Answer, LATE_ALLOW, OsCall, ScriptedOs};
use ai_chatrooms::remote::pairing::test_phone::{self, PhoneLink};
use ai_chatrooms::remote::{Parts, RemoteService, settings_with};
use aichatrooms_remote::hex;
use aichatrooms_remote::identity::{Entry, MemoryStore};
use aichatrooms_remote::pairing::{PairFromComputer, PairRefusal, read_nonce, six_digits};
use aichatrooms_remote::view::{PairingStep, Reason, RemoteAccessChange, RemoteState, UpdateSide};
use aichatrooms_remote::wire::{CloseCode, Confirmation, FromComputer, FromPhone, new_request_id};
use iroh::{Endpoint, SecretKey};

const APP: &str = env!("CARGO_PKG_VERSION");
const WAIT: Duration = Duration::from_secs(10);
/// The time in which a connection that must stay open must not close.
const LIVES_ON: Duration = Duration::from_millis(500);

struct Rig {
    dir: tempfile::TempDir,
    store: Arc<MemoryStore>,
    os: Arc<ScriptedOs>,
    service: Arc<RemoteService>,
}

fn short_limits() -> Limits {
    Limits {
        handshake: Duration::from_secs(2),
        code_life: Duration::from_secs(30),
        unconfirmed_life: Duration::from_secs(30),
        hello: Duration::from_secs(5),
    }
}

async fn rig_with(limits: Limits) -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(MemoryStore::new());
    let os = Arc::new(ScriptedOs::new());
    let service = start(dir.path(), &store, &os, limits).await;
    service.change(RemoteAccessChange::TurnOn).await.unwrap();
    assert_eq!(service.state(), RemoteState::On);
    Rig {
        dir,
        store,
        os,
        service,
    }
}

async fn rig() -> Rig {
    rig_with(short_limits()).await
}

async fn start(
    dir: &Path,
    store: &Arc<MemoryStore>,
    os: &Arc<ScriptedOs>,
    limits: Limits,
) -> Arc<RemoteService> {
    let settings = settings_with(dir, store.clone()).await;
    RemoteService::start_with(
        Parts {
            events: Arc::new(RecordingSink::new()),
            net: NetConfig::loopback(),
            limits,
            app_version: APP.to_owned(),
            computer_name: "Desk".to_owned(),
            os: Some(os.clone()),
            system_warning: None,
        },
        settings,
    )
}

async fn endpoint(key: SecretKey) -> Endpoint {
    loopback_builder().secret_key(key).bind().await.unwrap()
}

impl Rig {
    async fn code(&self) -> String {
        let view = self.service.begin_pairing().await.unwrap();
        view.pairing.unwrap().text
    }

    /// One pairing session with `hello` from an endpoint of the pairing key.
    async fn pair_with(
        &self,
        text: &str,
        hello: &aichatrooms_remote::pairing::PairFromPhone,
    ) -> Vec<PairFromComputer> {
        let phone = endpoint(test_phone::pairing_key(text).unwrap()).await;
        let frames = test_phone::pair(&phone, self.service.endpoint_addr().unwrap(), hello, WAIT)
            .await
            .unwrap();
        phone.close().await;
        frames
    }

    /// One pairing session with `hello` from an endpoint of `key` that the
    /// computer must refuse with no frame. Section 7.4: a pairing
    /// connection has no close code, so the computer closes it with the
    /// code 0 (issue 5.1).
    async fn refused_with_no_frame(
        &self,
        key: SecretKey,
        hello: &aichatrooms_remote::pairing::PairFromPhone,
    ) {
        let phone = endpoint(key).await;
        let outcome =
            test_phone::pair_outcome(&phone, self.service.endpoint_addr().unwrap(), hello, WAIT)
                .await
                .unwrap();
        phone.close().await;
        assert!(outcome.frames.is_empty(), "{outcome:?}");
        assert_eq!(
            outcome.close_code,
            Some(0),
            "a refused pairing connection closes with the code 0: {outcome:?}"
        );
    }

    /// A whole pairing of a new phone: its device key.
    async fn pair_phone(&self, name: &str) -> SecretKey {
        let device = SecretKey::generate();
        let text = self.code().await;
        let hello = test_phone::hello(
            &test_phone::secret_hex(&text).unwrap(),
            name,
            &hex::encode(device.public().as_bytes()),
            APP,
        );
        let frames = self.pair_with(&text, &hello).await;
        assert!(
            matches!(frames.last(), Some(PairFromComputer::Paired { .. })),
            "{frames:?}"
        );
        device
    }

    async fn connect(&self, device: &SecretKey) -> (Endpoint, PhoneLink) {
        let phone = endpoint(device.clone()).await;
        let link = test_phone::connect(&phone, self.service.endpoint_addr().unwrap(), APP, WAIT)
            .await
            .unwrap();
        (phone, link)
    }

    fn step(&self) -> Option<PairingStep> {
        self.service.view().pairing.map(|pairing| pairing.step)
    }
}

fn hello_for(
    text: &str,
    device: &SecretKey,
    name: &str,
) -> aichatrooms_remote::pairing::PairFromPhone {
    test_phone::hello(
        &test_phone::secret_hex(text).unwrap(),
        name,
        &hex::encode(device.public().as_bytes()),
        APP,
    )
}

#[tokio::test]
async fn a_phone_pairs_and_its_first_connection_confirms_it() {
    let rig = rig().await;
    let device = SecretKey::generate();
    let text = rig.code().await;
    assert_eq!(rig.step(), Some(PairingStep::ShowCode));
    let frames = rig
        .pair_with(&text, &hello_for(&text, &device, "Pixel"))
        .await;
    let [
        PairFromComputer::Challenge { nonce },
        PairFromComputer::Paired { computer_name },
    ] = frames.as_slice()
    else {
        panic!("{frames:?}");
    };
    assert_eq!(computer_name, "Desk");
    // The panel showed the same six digits as the phone computes.
    let computer = rig.service.endpoint_id().unwrap();
    let digits = six_digits(
        computer.as_bytes(),
        device.public().as_bytes(),
        &read_nonce(nonce).unwrap(),
    );
    assert!(rig.os.calls().contains(&OsCall::AskPairing {
        phone_name: "Pixel".to_owned(),
        digits,
    }));
    assert_eq!(
        rig.step(),
        Some(PairingStep::Paired {
            phone_name: "Pixel".to_owned()
        })
    );
    // The answer ends the pairing window: the text is gone.
    assert!(rig.service.view().pairing.unwrap().text.is_empty());
    let phones = rig.service.view().phones;
    assert_eq!(phones.len(), 1);
    assert!(!phones[0].confirmed);
    assert_eq!(phones[0].key, hex::encode(&device.public().as_bytes()[..4]));

    let (_phone, link) = rig.connect(&device).await;
    let FromComputer::Welcome {
        computer_name,
        app_version,
        boot_id,
        ..
    } = &link.welcome
    else {
        panic!("{:?}", link.welcome);
    };
    assert_eq!(computer_name, "Desk");
    assert_eq!(app_version, APP);
    assert_eq!(boot_id, rig.service.boot_id());
    let phones = rig.service.view().phones;
    assert!(phones[0].confirmed);
    assert!(phones[0].connected);
    // The notification runs in a blocking task of its own.
    let notice = OsCall::Notify("Pixel connected for the first time.".to_owned());
    wait_until(|| rig.os.calls().contains(&notice)).await;
}

#[tokio::test]
async fn a_wrong_secret_uses_the_code_and_each_later_session_gets_already_used() {
    let rig = rig().await;
    let text = rig.code().await;
    let device = SecretKey::generate();
    let mut wrong = hello_for(&text, &device, "Pixel");
    let aichatrooms_remote::pairing::PairFromPhone::Hello { secret, .. } = &mut wrong;
    *secret = "00".repeat(32);
    assert_eq!(
        rig.pair_with(&text, &wrong).await,
        vec![PairFromComputer::Refused {
            reason: PairRefusal::WrongCode
        }]
    );
    assert_eq!(
        rig.step(),
        Some(PairingStep::Ended {
            reason: Reason::WrongCode
        })
    );
    // The right secret now gets "already used": one try for each code.
    assert_eq!(
        rig.pair_with(&text, &hello_for(&text, &device, "Pixel"))
            .await,
        vec![PairFromComputer::Refused {
            reason: PairRefusal::CodeUsed
        }]
    );
    assert!(rig.service.view().phones.is_empty());
    assert!(
        !rig.os
            .calls()
            .iter()
            .any(|call| matches!(call, OsCall::AskPairing { .. }))
    );
}

#[tokio::test]
async fn do_not_allow_declines_and_writes_no_phone() {
    let rig = rig().await;
    rig.os.answer_pairing(Answer::DoNotAllow);
    let text = rig.code().await;
    let frames = rig
        .pair_with(&text, &hello_for(&text, &SecretKey::generate(), "Pixel"))
        .await;
    assert!(
        matches!(frames.last(), Some(PairFromComputer::Declined)),
        "{frames:?}"
    );
    assert!(rig.service.view().phones.is_empty());
    assert_eq!(
        rig.step(),
        Some(PairingStep::Ended {
            reason: Reason::Declined
        })
    );
}

#[tokio::test]
async fn a_device_key_equal_to_the_pairing_key_or_to_the_key_of_the_computer_is_refused() {
    let rig = rig().await;
    let text = rig.code().await;
    let pairing = test_phone::pairing_key(&text).unwrap();
    let frames = rig
        .pair_with(&text, &hello_for(&text, &pairing, "Pixel"))
        .await;
    assert_eq!(
        frames,
        vec![PairFromComputer::Refused {
            reason: PairRefusal::BadDeviceKey
        }]
    );

    let text = rig.code().await;
    let computer = rig.service.endpoint_id().unwrap();
    let hello = test_phone::hello(
        &test_phone::secret_hex(&text).unwrap(),
        "Pixel",
        &hex::encode(computer.as_bytes()),
        APP,
    );
    assert_eq!(
        rig.pair_with(&text, &hello).await,
        vec![PairFromComputer::Refused {
            reason: PairRefusal::BadDeviceKey
        }]
    );
    // A device key that is not 32 bytes of hex.
    let text = rig.code().await;
    let hello = test_phone::hello(&test_phone::secret_hex(&text).unwrap(), "Pixel", "abc", APP);
    assert_eq!(
        rig.pair_with(&text, &hello).await,
        vec![PairFromComputer::Refused {
            reason: PairRefusal::BadDeviceKey
        }]
    );
    assert!(rig.service.view().phones.is_empty());
}

#[tokio::test]
async fn the_pairing_key_works_only_in_its_pairing_window() {
    let rig = rig().await;
    let text = rig.code().await;
    let hello = hello_for(&text, &SecretKey::generate(), "Pixel");
    // "Cancel" ends the window: the old pairing key gets no frame.
    rig.service.cancel_pairing();
    let old_key = || test_phone::pairing_key(&text).unwrap();
    rig.refused_with_no_frame(old_key(), &hello).await;
    // A new code replaces the old one: the old key gets no frame either.
    let new_text = rig.code().await;
    assert_ne!(new_text, text);
    rig.refused_with_no_frame(old_key(), &hello).await;
    assert!(rig.service.view().phones.is_empty());
}

#[tokio::test]
async fn the_code_ends_after_its_life() {
    let rig = rig_with(Limits {
        code_life: Duration::from_millis(300),
        ..short_limits()
    })
    .await;
    let text = rig.code().await;
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert_eq!(
        rig.step(),
        Some(PairingStep::Ended {
            reason: Reason::NoCode
        })
    );
    assert!(rig.service.pairing_public_key().is_none());
    rig.refused_with_no_frame(
        test_phone::pairing_key(&text).unwrap(),
        &hello_for(&text, &SecretKey::generate(), "Pixel"),
    )
    .await;
}

#[tokio::test]
async fn a_pairing_session_whose_handshake_proves_another_key_is_refused() {
    let rig = rig().await;
    let text = rig.code().await;
    let hello = hello_for(&text, &SecretKey::generate(), "Pixel");
    rig.refused_with_no_frame(SecretKey::generate(), &hello)
        .await;
    // The code is not used: the real phone still pairs.
    assert_eq!(rig.step(), Some(PairingStep::ShowCode));
    let frames = rig.pair_with(&text, &hello).await;
    assert!(
        matches!(frames.last(), Some(PairFromComputer::Paired { .. })),
        "{frames:?}"
    );
}

#[tokio::test]
async fn the_phone_goes_away_while_the_panel_is_open_and_a_late_allow_pairs_nothing() {
    let rig = rig().await;
    rig.os.hold_pairing();
    let text = rig.code().await;
    let phone = endpoint(test_phone::pairing_key(&text).unwrap()).await;
    let mut link = test_phone::open_pair(
        &phone,
        rig.service.endpoint_addr().unwrap(),
        &hello_for(&text, &SecretKey::generate(), "Pixel"),
        WAIT,
    )
    .await
    .unwrap();
    assert!(matches!(
        link.next(WAIT).await,
        Some(PairFromComputer::Challenge { .. })
    ));
    wait_until(|| matches!(rig.step(), Some(PairingStep::Asking { .. }))).await;
    link.close();
    phone.close().await;
    // The session sees the close; the panel is still open.
    tokio::time::sleep(Duration::from_millis(300)).await;
    rig.os.release(Answer::Allow);
    wait_until(|| {
        rig.os
            .calls()
            .contains(&OsCall::Tell(LATE_ALLOW.to_owned()))
    })
    .await;
    assert!(rig.service.view().phones.is_empty());
    // The late task tells first and ends the window after that, so the end
    // can come a little after the tell (it failed at times under load).
    wait_until(|| rig.service.pairing_public_key().is_none()).await;
    assert!(rig.service.view().phones.is_empty());
}

#[tokio::test]
async fn the_device_that_loses_the_race_gets_already_used() {
    let rig = rig().await;
    rig.os.hold_pairing();
    let text = rig.code().await;
    let first = endpoint(test_phone::pairing_key(&text).unwrap()).await;
    let device = SecretKey::generate();
    let mut link = test_phone::open_pair(
        &first,
        rig.service.endpoint_addr().unwrap(),
        &hello_for(&text, &device, "Pixel"),
        WAIT,
    )
    .await
    .unwrap();
    assert!(matches!(
        link.next(WAIT).await,
        Some(PairFromComputer::Challenge { .. })
    ));
    // A second device with the same code, while the panel is open.
    let frames = rig
        .pair_with(&text, &hello_for(&text, &SecretKey::generate(), "Other"))
        .await;
    assert_eq!(
        frames,
        vec![PairFromComputer::Refused {
            reason: PairRefusal::CodeUsed
        }]
    );
    rig.os.release(Answer::Allow);
    assert!(matches!(
        link.next(WAIT).await,
        Some(PairFromComputer::Paired { .. })
    ));
    let phones = rig.service.view().phones;
    assert_eq!(phones.len(), 1);
    assert_eq!(phones[0].name, "Pixel");
}

#[tokio::test]
async fn a_name_with_format_and_direction_characters_is_cleaned() {
    let rig = rig().await;
    let text = rig.code().await;
    let name = "\u{202E}Pi\u{200B}xel\u{0007}\u{2028} ";
    let frames = rig
        .pair_with(&text, &hello_for(&text, &SecretKey::generate(), name))
        .await;
    assert!(matches!(
        frames.last(),
        Some(PairFromComputer::Paired { .. })
    ));
    assert_eq!(rig.service.view().phones[0].name, "Pixel");
    assert!(rig.os.calls().iter().any(|call| matches!(
        call,
        OsCall::AskPairing { phone_name, .. } if phone_name == "Pixel"
    )));
    // An empty name after the clean-up gets the name "Phone".
    let text = rig.code().await;
    let frames = rig
        .pair_with(
            &text,
            &hello_for(&text, &SecretKey::generate(), "\u{200B}\u{202E}"),
        )
        .await;
    assert!(matches!(
        frames.last(),
        Some(PairFromComputer::Paired { .. })
    ));
    assert!(
        rig.service
            .view()
            .phones
            .iter()
            .any(|phone| phone.name == "Phone")
    );
}

#[tokio::test]
async fn the_lost_last_answer_leaves_an_entry_that_ends_unconfirmed() {
    let rig = rig_with(Limits {
        unconfirmed_life: Duration::from_millis(400),
        ..short_limits()
    })
    .await;
    rig.pair_phone("Pixel").await;
    assert_eq!(rig.service.view().phones.len(), 1);
    wait_until(|| rig.service.view().phones.is_empty()).await;
}

#[tokio::test]
async fn a_phone_of_the_list_pairs_again_and_its_new_entry_replaces_the_old_one() {
    let rig = rig().await;
    let device = rig.pair_phone("Pixel").await;
    let (_phone, _link) = rig.connect(&device).await;
    assert!(rig.service.view().phones[0].confirmed);
    let text = rig.code().await;
    let frames = rig
        .pair_with(&text, &hello_for(&text, &device, "Pixel 2"))
        .await;
    assert!(matches!(
        frames.last(),
        Some(PairFromComputer::Paired { .. })
    ));
    let phones = rig.service.view().phones;
    assert_eq!(phones.len(), 1);
    assert_eq!(phones[0].name, "Pixel 2");
    assert!(!phones[0].confirmed);
}

/// A rig with `count` phones in the file. (Pairings from 127.0.0.1 would
/// pass the limit of 5 tries in a minute from one source address, section
/// 8.5.)
async fn rig_with_phones(count: usize) -> Rig {
    let rig = rig().await;
    rig.service.stop().await;
    let ai_chatrooms::remote::settings::Raw::File(raw) =
        ai_chatrooms::remote::settings::read_raw(rig.dir.path())
    else {
        panic!("a file");
    };
    let mut settings = raw.claimed.unwrap();
    for n in 0..count {
        settings
            .phones
            .push(ai_chatrooms::remote::settings::PhoneEntry {
                key: hex::encode(SecretKey::generate().public().as_bytes()),
                name: format!("Phone {n}"),
                paired_at: 1,
                confirmed: true,
            });
    }
    let key = aichatrooms_remote::identity::read_file_key(rig.store.as_ref())
        .unwrap()
        .unwrap();
    std::fs::write(
        rig.dir.path().join("remote.json"),
        ai_chatrooms::remote::settings::signed_bytes(&settings, &key).unwrap(),
    )
    .unwrap();
    let service = start(rig.dir.path(), &rig.store, &rig.os, short_limits()).await;
    assert_eq!(service.settled(WAIT).await, RemoteState::On);
    let rig = Rig { service, ..rig };
    assert_eq!(rig.service.view().phones.len(), count);
    rig
}

/// The count of 8 phones also holds at the write, under `op`: a phone that
/// another way added while the panel was open makes the "Allow" fail.
#[tokio::test]
async fn the_count_of_eight_phones_holds_when_a_phone_comes_while_the_panel_is_open() {
    let max = aichatrooms_remote::pairing::MAX_PHONES;
    let rig = rig_with_phones(max - 1).await;
    rig.os.hold_pairing();
    let text = rig.code().await;
    let phone = endpoint(test_phone::pairing_key(&text).unwrap()).await;
    let mut link = test_phone::open_pair(
        &phone,
        rig.service.endpoint_addr().unwrap(),
        &hello_for(&text, &SecretKey::generate(), "Late"),
        WAIT,
    )
    .await
    .unwrap();
    assert!(matches!(
        link.next(WAIT).await,
        Some(PairFromComputer::Challenge { .. })
    ));
    wait_until(|| matches!(rig.step(), Some(PairingStep::Asking { .. }))).await;
    // The early count passed (7 phones). Now the eighth phone comes.
    rig.service
        .add_phone_for_test(SecretKey::generate().public().as_bytes(), "Eighth")
        .await
        .unwrap();
    rig.os.release(Answer::Allow);
    assert_eq!(link.next(WAIT).await, Some(PairFromComputer::Declined));
    wait_until(|| {
        rig.step()
            == Some(PairingStep::Ended {
                reason: Reason::TooManyPhones,
            })
    })
    .await;
    assert_eq!(rig.service.view().phones.len(), max);
}

/// A direct connection with an address that is not validated gets a Retry
/// first (section 8.5); only the second `Incoming` is accepted.
#[tokio::test]
async fn a_direct_connection_is_retried_before_it_is_accepted() {
    let rig = rig().await;
    let device = rig.pair_phone("Pixel").await;
    let before = rig.service.gate_counts().unwrap();
    assert!(before.retried >= 1, "{before:?}");
    let (_phone, _link) = rig.connect(&device).await;
    let after = rig.service.gate_counts().unwrap();
    // At least one Retry (a lost or repeated first packet can give more).
    assert!(after.retried > before.retried, "{after:?}");
    assert_eq!(after.accepted, before.accepted + 1, "{after:?}");
    assert_eq!(after.ignored, before.ignored, "{after:?}");
}

/// Issue #599: a phone whose short key (the first 8 hex characters of its
/// key) another paired phone has is refused with `BadDeviceKey`, at the
/// pairing and at the write, so that the page and a phone can name each
/// phone by its short key. The same phone pairs again as before.
#[tokio::test]
async fn a_phone_with_the_short_key_of_another_phone_is_refused() {
    let rig = rig().await;
    let phone = SecretKey::generate();
    let mut twin = *phone.public().as_bytes();
    for byte in &mut twin[4..] {
        *byte ^= 0xff;
    }
    rig.service.add_phone_for_test(&twin, "Twin").await.unwrap();
    // At the pairing: refused before the question of the computer.
    let text = rig.code().await;
    assert_eq!(
        rig.pair_with(&text, &hello_for(&text, &phone, "Same short key"))
            .await,
        vec![PairFromComputer::Refused {
            reason: PairRefusal::BadDeviceKey
        }]
    );
    assert!(
        !rig.os
            .calls()
            .iter()
            .any(|call| matches!(call, OsCall::AskPairing { .. }))
    );
    // At the write too.
    assert_eq!(
        rig.service
            .add_phone_for_test(phone.public().as_bytes(), "Same short key")
            .await,
        Err(Reason::BadDeviceKey)
    );
    // The phone with the same full key replaces its own entry.
    rig.service
        .add_phone_for_test(&twin, "Twin again")
        .await
        .unwrap();
    let names: Vec<String> = rig
        .service
        .view()
        .phones
        .into_iter()
        .map(|p| p.name)
        .collect();
    assert_eq!(names, ["Twin again"]);
}

#[tokio::test]
async fn a_ninth_phone_is_refused() {
    let rig = rig_with_phones(aichatrooms_remote::pairing::MAX_PHONES).await;
    let text = rig.code().await;
    assert_eq!(
        rig.pair_with(&text, &hello_for(&text, &SecretKey::generate(), "Ninth"))
            .await,
        vec![PairFromComputer::Refused {
            reason: PairRefusal::TooManyPhones
        }]
    );
    assert_eq!(
        rig.service.view().phones.len(),
        aichatrooms_remote::pairing::MAX_PHONES
    );
}

#[tokio::test]
async fn a_phone_of_another_minor_version_is_refused_at_the_pairing_and_at_the_connection() {
    let rig = rig().await;
    let text = rig.code().await;
    let device = SecretKey::generate();
    let mut hello = hello_for(&text, &device, "Pixel");
    let aichatrooms_remote::pairing::PairFromPhone::Hello { app_version, .. } = &mut hello;
    *app_version = "0.0.1".to_owned();
    assert_eq!(
        rig.pair_with(&text, &hello).await,
        vec![PairFromComputer::Refused {
            reason: PairRefusal::Version {
                side: UpdateSide::Phone
            }
        }]
    );
    let device = rig.pair_phone("Pixel").await;
    let phone = endpoint(device).await;
    let error = test_phone::connect(&phone, rig.service.endpoint_addr().unwrap(), "0.0.1", WAIT)
        .await
        .err()
        .unwrap();
    assert!(error.contains("no Welcome"), "{error}");
}

#[tokio::test]
async fn an_unknown_key_on_the_remote_protocol_gets_no_welcome() {
    let rig = rig().await;
    let stranger = endpoint(SecretKey::generate()).await;
    assert!(
        test_phone::connect(&stranger, rig.service.endpoint_addr().unwrap(), APP, WAIT)
            .await
            .is_err()
    );
    assert_eq!(rig.service.live_sessions(), 0);
}

#[tokio::test]
async fn a_new_connection_of_a_phone_replaces_the_old_one() {
    let rig = rig().await;
    let device = rig.pair_phone("Pixel").await;
    let (_a, first) = rig.connect(&device).await;
    let (_b, _second) = rig.connect(&device).await;
    assert_eq!(
        first.closed_code(WAIT).await,
        Some(u64::from(CloseCode::Replaced.code())),
        "close reason: {:?}",
        first.connection.close_reason()
    );
    assert_eq!(rig.service.live_sessions(), 1);
}

#[tokio::test]
async fn a_phone_with_no_free_slot_takes_over_the_slots_of_its_key() {
    // Issue #638: both slots of the key are in use, by handshakes through
    // the relay that did not end (section 8.5: at most 2 for each key).
    let rig = rig().await;
    let device = rig.pair_phone("Pixel").await;
    let held = rig.service.hold_key_slots(&device.public(), 2).unwrap();
    assert_eq!(held.len(), 2);
    // The key check proves the key: the new connection takes over both
    // slots and gets its Welcome, where it got the code 0 before.
    let (_phone, _link) = rig.connect(&device).await;
    assert!(held.iter().all(|slot| slot.is_taken_over()));
    assert_eq!(rig.service.live_sessions(), 1);
    let short = aichatrooms_remote::pairing::short_key(device.public().as_bytes());
    assert_eq!(
        rig.service.gate_counts().unwrap().key_slots,
        vec![(short.clone(), 1)],
        "the take-over adds no slot"
    );
    // A slot that was taken over frees nothing when it ends.
    drop(held);
    assert_eq!(
        rig.service.gate_counts().unwrap().key_slots,
        vec![(short, 1)]
    );
}

#[tokio::test]
async fn a_phone_with_no_free_slot_takes_over_its_old_session() {
    // The old session holds one slot, which the computer does not see as
    // lost yet; a dropped handshake holds the other one.
    let rig = rig().await;
    let device = rig.pair_phone("Pixel").await;
    let (_a, first) = rig.connect(&device).await;
    let held = rig.service.hold_key_slots(&device.public(), 2).unwrap();
    assert_eq!(held.len(), 1);
    let (_b, _second) = rig.connect(&device).await;
    // The old session closes with `Replaced`: a second device with the same
    // key stops there and does not push the new one out in a loop.
    assert_eq!(
        first.closed_code(WAIT).await,
        Some(u64::from(CloseCode::Replaced.code())),
        "close reason: {:?}",
        first.connection.close_reason()
    );
    assert!(held[0].is_taken_over());
    assert_eq!(rig.service.live_sessions(), 1);
}

#[tokio::test]
async fn the_take_over_closes_the_old_session_before_the_hello() {
    // The new connection sends no Hello: the replace of section 10 never
    // runs, and the old session must still end, so that the key never has
    // more connections than slots.
    let rig = rig().await;
    let device = rig.pair_phone("Pixel").await;
    let (_a, first) = rig.connect(&device).await;
    let held = rig.service.hold_key_slots(&device.public(), 2).unwrap();
    assert_eq!(held.len(), 1);
    let phone = endpoint(device.clone()).await;
    let _silent = tokio::time::timeout(
        WAIT,
        phone.connect(
            rig.service.endpoint_addr().unwrap(),
            aichatrooms_remote::wire::REMOTE_ALPN,
        ),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(
        first.closed_code(WAIT).await,
        Some(u64::from(CloseCode::Replaced.code())),
        "close reason: {:?}",
        first.connection.close_reason()
    );
    assert!(held[0].is_taken_over());
}

#[tokio::test]
async fn a_session_that_was_taken_over_after_its_hello_does_not_replace_the_newer_one() {
    // Review of PR #642: the old connection read its Hello before a newer
    // connection of the same key took over its slot. The hold keeps the old
    // session between its Hello and its entry in the live list, so the
    // order is forced: the newer session enters first, then the old one
    // goes on. It must not close the newer one.
    let rig = rig().await;
    let device = rig.pair_phone("Pixel").await;
    let hold = rig.service.hold_next_hello().unwrap();
    let old_phone = endpoint(device.clone()).await;
    let addr = rig.service.endpoint_addr().unwrap();
    let old = tokio::spawn(async move {
        let result = test_phone::connect(&old_phone, addr, APP, WAIT).await;
        (old_phone, result.err())
    });
    wait_until(|| rig.service.hellos_waiting() == 1).await;
    // The old session holds one slot of the key; the test holds the other.
    let held = rig.service.hold_key_slots(&device.public(), 2).unwrap();
    assert_eq!(held.len(), 1);
    let (_new_phone, newer) = rig.connect(&device).await;
    assert!(held[0].is_taken_over());
    assert_eq!(rig.service.hellos_passed(), 1, "the newer session entered");
    drop(hold);
    wait_until(|| rig.service.hellos_passed() == 2).await;
    let (_old_phone, refused) = tokio::time::timeout(WAIT, old).await.unwrap().unwrap();
    assert!(refused.is_some(), "the old session gets no Welcome");
    // Issue #650: a wrong close of the newer connection comes from the
    // computer at about the same time as the refusal of the old session.
    // Under load it can reach the phone a little later, so wait for it a
    // short, bounded time: the time must end with no close.
    let late = tokio::time::timeout(LIVES_ON, newer.connection.closed()).await;
    assert!(late.is_err(), "the newer session lives on: {late:?}");
    assert_eq!(rig.service.live_sessions(), 1);
}

#[tokio::test]
async fn a_removed_phone_takes_over_no_slot() {
    // The key check refuses a key that is not in the list before any
    // take-over: the slots of the paired phone stay.
    let rig = rig().await;
    let device = rig.pair_phone("Pixel").await;
    let (_a, first) = rig.connect(&device).await;
    let stranger = endpoint(SecretKey::generate()).await;
    let held = rig.service.hold_key_slots(&stranger.id(), 2).unwrap();
    assert_eq!(held.len(), 2, "the test gate lists each key");
    assert!(
        test_phone::connect(&stranger, rig.service.endpoint_addr().unwrap(), APP, WAIT)
            .await
            .is_err()
    );
    assert!(held.iter().all(|slot| !slot.is_taken_over()));
    assert_eq!(rig.service.live_sessions(), 1);
    assert_eq!(
        first.closed_code(Duration::from_millis(200)).await,
        None,
        "close reason: {:?}",
        first.connection.close_reason()
    );
}

#[tokio::test]
async fn turn_off_closes_each_phone_connection_with_remote_off() {
    let rig = rig().await;
    let first = rig.pair_phone("Pixel").await;
    let second = rig.pair_phone("Tablet").await;
    let (_a, link_a) = rig.connect(&first).await;
    let (_b, link_b) = rig.connect(&second).await;
    assert_eq!(rig.service.live_sessions(), 2);
    rig.service
        .change(RemoteAccessChange::TurnOff)
        .await
        .unwrap();
    assert!(!rig.service.has_endpoint());
    for link in [&link_a, &link_b] {
        assert_eq!(
            link.closed_code(WAIT).await,
            Some(u64::from(CloseCode::RemoteOff.code())),
            "close reason: {:?}",
            link.connection.close_reason()
        );
    }
}

#[tokio::test]
async fn revoke_writes_the_file_then_closes_the_connection_with_not_paired() {
    let rig = rig().await;
    let device = rig.pair_phone("Pixel").await;
    let (_phone, link) = rig.connect(&device).await;
    let short = rig.service.view().phones[0].key.clone();
    let error = rig.service.revoke_phone("00000000").await.unwrap_err();
    assert_eq!(error.kind, ai_chatrooms::error::ErrorKind::Invalid);
    rig.service.revoke_phone(&short).await.unwrap();
    assert!(rig.service.view().phones.is_empty());
    assert_eq!(
        link.closed_code(WAIT).await,
        Some(u64::from(CloseCode::NotPaired.code())),
        "close reason: {:?}",
        link.connection.close_reason()
    );
    // The file holds no phone.
    let text = std::fs::read_to_string(rig.dir.path().join("remote.json")).unwrap();
    assert!(!text.contains(&hex::encode(device.public().as_bytes())));
}

#[tokio::test]
async fn unpair_from_the_phone_removes_it() {
    let rig = rig().await;
    let device = rig.pair_phone("Pixel").await;
    let (_phone, mut link) = rig.connect(&device).await;
    link.send(&FromPhone::Unpair).await.unwrap();
    let frame = tokio::time::timeout(
        WAIT,
        aichatrooms_remote::wire::read_frame::<FromComputer, _>(&mut link.recv, 65536),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(frame, FromComputer::Unpaired);
    wait_until(|| rig.service.view().phones.is_empty()).await;
}

#[tokio::test]
async fn a_phone_removes_another_phone_only_with_a_valid_confirmation() {
    let rig = rig().await;
    let first = rig.pair_phone("First").await;
    let lost = rig.pair_phone("Lost").await;
    let (_a, mut link) = rig.connect(&first).await;
    let (_b, lost_link) = rig.connect(&lost).await;
    let lost_short = hex::encode(&lost.public().as_bytes()[..4]);
    // A confirmation for another phone does nothing.
    let id = new_request_id().unwrap();
    link.send(&FromPhone::RemovePhone {
        phone: lost_short.clone(),
        confirmation: Confirmation::for_remove_phone(&id, "ffffffff"),
    })
    .await
    .unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(rig.service.view().phones.len(), 2);
    let id = new_request_id().unwrap();
    let confirmation = Confirmation::for_remove_phone(&id, &lost_short);
    link.send(&FromPhone::RemovePhone {
        phone: lost_short.clone(),
        confirmation: confirmation.clone(),
    })
    .await
    .unwrap();
    assert_eq!(
        lost_link.closed_code(WAIT).await,
        Some(u64::from(CloseCode::NotPaired.code())),
        "close reason: {:?}",
        lost_link.connection.close_reason()
    );
    assert_eq!(rig.service.view().phones.len(), 1);
    // The same request ID again is refused in this boot.
    assert!(!rig.service.claim_request_id(first.public().as_bytes(), &id));
}

#[tokio::test]
async fn no_file_key_store_entry_or_log_line_holds_the_secret_or_the_pairing_key() {
    let logs = ai_chatrooms::logging::capture(tracing::Level::TRACE);
    let rig = rig().await;
    let text = rig.code().await;
    let secret = test_phone::secret_hex(&text).unwrap();
    let pairing = test_phone::pairing_key(&text).unwrap();
    let pairing_public = hex::encode(pairing.public().as_bytes());
    let pairing_seed = hex::encode(&pairing.to_bytes());
    assert_eq!(
        rig.service
            .pairing_public_key()
            .map(|key| hex::encode(key.as_bytes())),
        Some(pairing_public.clone())
    );
    let device = SecretKey::generate();
    let frames = rig
        .pair_with(&text, &hello_for(&text, &device, "Pixel"))
        .await;
    assert!(matches!(
        frames.last(),
        Some(PairFromComputer::Paired { .. })
    ));
    let (_phone, _link) = rig.connect(&device).await;

    let secrets = [
        secret.as_str(),
        pairing_public.as_str(),
        pairing_seed.as_str(),
        text.as_str(),
    ];
    // Each file of the data folder.
    for entry in walk(rig.dir.path()) {
        let bytes = std::fs::read(&entry).unwrap();
        let content = String::from_utf8_lossy(&bytes).to_lowercase();
        for value in secrets {
            assert!(
                !content.contains(value),
                "{} holds a secret",
                entry.display()
            );
        }
    }
    // Each entry of the key store.
    for entry in [Entry::DeviceKey, Entry::FileKey] {
        let bytes = rig.store.get(entry).unwrap();
        let content = hex::encode(&bytes);
        for value in [
            secret.as_str(),
            pairing_public.as_str(),
            pairing_seed.as_str(),
        ] {
            assert!(!content.contains(value));
        }
    }
    // Each log line: the capture saw the pairing, and no secret.
    let text_of_logs = logs.text().to_lowercase();
    assert!(
        text_of_logs.contains("a phone was paired"),
        "the capture saw no line"
    );
    // The lines of the app at each level, and each line at the level of the
    // default filter of the app (`info`) or more severe. Below `info`,
    // `iroh` itself logs endpoint IDs in full (at debug the ID of its own
    // endpoint, also of the pairing endpoint of the phone; at trace each key
    // that it maps): the app does not show these lines unless `RUST_LOG`
    // asks for them.
    let shown = |line: &&str| {
        let level = line.split_whitespace().nth(1).unwrap_or_default();
        line.contains("ai_chatrooms::") || matches!(level, "error" | "warn" | "info")
    };
    assert!(
        text_of_logs
            .lines()
            .filter(shown)
            .any(|line| line.contains("ai_chatrooms::remote"))
    );
    for value in secrets {
        let value = value.to_lowercase();
        let line = text_of_logs
            .lines()
            .filter(shown)
            .find(|line| line.contains(&value));
        assert!(line.is_none(), "a log line holds a secret: {line:?}");
    }
}

fn walk(dir: &Path) -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            out.extend(walk(&path));
        } else {
            out.push(path);
        }
    }
    out
}

async fn wait_until(mut check: impl FnMut() -> bool) {
    let start = tokio::time::Instant::now();
    while !check() {
        assert!(start.elapsed() < WAIT, "the condition did not come in time");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

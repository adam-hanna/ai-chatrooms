//! The phone part of a pairing, with a stand-in computer (issue 1.2;
//! `docs/design-phone.md`, sections 8.1 and 8.3). No socket, no relay, no
//! lookup and no real seconds.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "A test fails with a panic; the lints of the crate are for its code."
)]

mod common;

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use aichatrooms_remote::client::testing::ManualClock;
use aichatrooms_remote::client::{
    CODE_USED, Challenged, Link, LinkConfig, PairError, Route, begin_pairing,
};
use aichatrooms_remote::hex;
use aichatrooms_remote::identity::{Entry, MemoryStore};
use aichatrooms_remote::paired::PairedList;
use aichatrooms_remote::pairing::{
    self, PairFromComputer, PairFromPhone, PairRefusal, PairingText, PairingTextError,
};
use aichatrooms_remote::view::Reason;
use aichatrooms_remote::wire::{self, PAIR_FRAME_MAX, PROTOCOL};
use common::{
    Accepted, COMPUTER, ComputerConn, PHONE_APP, Plan, RELAY, StandIn, device_key, guard, read,
    write,
};
use tokio::io::DuplexStream;

/// The test vector of design section 8.1 (a made-up secret).
const SECRET: &str = "000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f";
const SEED: &str = "1c477c982cb6387710881f721e73f4021490ad253416d429a672127fe38edba5";
const PAIRING_PUBLIC: &str = "5f8ca3678e97347c43e9182e2f80c02e7562f3d67718a27347d4da0f9a3c8776";
const NONCE: [u8; 16] = [3; 16];

fn qr_text(secret: [u8; 32]) -> String {
    PairingText {
        computer: COMPUTER,
        secret,
        relay: Some(RELAY.to_owned()),
        computer_name: Some("Desk".to_owned()),
    }
    .to_text()
}

fn vector_secret() -> [u8; 32] {
    hex::decode(SECRET).unwrap()
}

struct Rig {
    store: MemoryStore,
    device: [u8; 32],
    net: StandIn,
    accepted: Accepted,
    clock: Arc<ManualClock>,
    dir: tempfile::TempDir,
    list: PairedList,
}

fn rig() -> Rig {
    let (store, device) = device_key();
    let (net, accepted) = StandIn::new(device);
    let dir = tempfile::tempdir().unwrap();
    let list = PairedList::in_dir(dir.path());
    Rig {
        store,
        device,
        net,
        accepted,
        clock: ManualClock::new(1_800_000_000_000),
        dir,
        list,
    }
}

/// The computer accepts the pairing connection and reads the `Hello`.
async fn computer_hello(accepted: &mut Accepted) -> (ComputerConn, DuplexStream, PairFromPhone) {
    let mut computer = accepted.next().await;
    assert_eq!(computer.conn.alpn, wire::PAIR_ALPN);
    let mut stream = computer.accept_bi().await;
    let hello: PairFromPhone = read(&mut stream, PAIR_FRAME_MAX).await;
    (computer, stream, hello)
}

impl Rig {
    /// The phone pairs until the six digits; the computer answers the
    /// `Hello` with `first`.
    async fn challenge(
        &mut self,
        secret: [u8; 32],
        first: PairFromComputer,
    ) -> (
        Result<Challenged, PairError>,
        ComputerConn,
        DuplexStream,
        PairFromPhone,
    ) {
        self.net.plan([Plan::Accept]);
        let text = qr_text(secret);
        let phone = begin_pairing(
            &self.net,
            &*self.clock,
            &self.list,
            &text,
            "Pixel\u{202e}",
            PHONE_APP,
        );
        let accepted = &mut self.accepted;
        let computer = async move {
            let (computer, mut stream, hello) = computer_hello(accepted).await;
            write(&mut stream, &first, PAIR_FRAME_MAX).await;
            (computer, stream, hello)
        };
        let (result, (computer, stream, hello)) =
            guard("the challenge", async { tokio::join!(phone, computer) }).await;
        (result, computer, stream, hello)
    }
}

fn challenge() -> PairFromComputer {
    PairFromComputer::Challenge {
        nonce: hex::encode(&NONCE),
    }
}

/// Each file under `dir`, with its bytes.
fn files(dir: &Path) -> Vec<(String, Vec<u8>)> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            out.extend(files(&path));
        } else {
            out.push((path.display().to_string(), std::fs::read(&path).unwrap()));
        }
    }
    out
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window == needle)
}

#[tokio::test]
async fn a_pairing_uses_the_pairing_key_of_the_test_vector_and_a_device_key_that_is_not_it() {
    let mut rig = rig();
    let (result, computer, mut stream, hello) = rig.challenge(vector_secret(), challenge()).await;
    let challenged = result.unwrap();

    // The pairing endpoint has the pairing key of the test vector, and the
    // connection used it.
    let pairings = rig.net.pairings();
    assert_eq!(pairings.len(), 1);
    assert_eq!(hex::encode(&pairings[0].public_key), PAIRING_PUBLIC);
    assert_eq!(hex::encode(&computer.conn.phone_key), PAIRING_PUBLIC);
    // The function of `pairing.rs` gives the same key.
    let text = PairingText::parse(&qr_text(vector_secret())).unwrap();
    assert_eq!(
        hex::encode(pairing::pairing_key_seed(&text.secret).unwrap().bytes()),
        SEED
    );
    // The first dial uses the relay of the pairing text.
    assert_eq!(rig.net.routes(), [Route::Relay(RELAY.to_owned())]);

    // The Hello: the secret, a clean name, and the device key, which is not
    // the pairing key.
    let PairFromPhone::Hello {
        secret,
        phone_name,
        device_key,
        protocol,
        app_version,
    } = hello;
    assert_eq!(secret, SECRET);
    assert_eq!(phone_name, "Pixel");
    assert_eq!(device_key, hex::encode(&rig.device));
    assert_ne!(device_key, PAIRING_PUBLIC);
    assert_eq!((protocol, app_version.as_str()), (PROTOCOL, PHONE_APP));
    // The device key is the one of the key store, made apart from the code.
    let stored = rig.store.get(Entry::DeviceKey).unwrap();
    assert_ne!(hex::encode(&stored), SEED);
    assert_ne!(hex::encode(&stored), SECRET);

    // Both screens show the same six digits.
    assert_eq!(
        challenged.digits(),
        pairing::six_digits(&COMPUTER, &rig.device, &NONCE)
    );
    assert!(!pairings[0].shut.load(Ordering::SeqCst));

    // "Allow".
    write(
        &mut stream,
        &PairFromComputer::Paired {
            computer_name: "Desk".into(),
        },
        PAIR_FRAME_MAX,
    )
    .await;
    let entry = challenged.finish(&rig.list, &*rig.clock).await.unwrap();
    assert_eq!(entry.key, hex::encode(&COMPUTER));
    assert_eq!(entry.relay.as_deref(), Some(RELAY));
    assert_eq!(entry.computer_name.as_deref(), Some("Desk"));
    assert_eq!(
        rig.list.read().unwrap().computers,
        std::slice::from_ref(&entry)
    );
    // The pairing endpoint is closed, and so is its connection.
    assert!(pairings[0].shut.load(Ordering::SeqCst));
    assert!(computer.conn.ending().is_some());
    drop(computer);
    assert_eq!(rig.net.live_connections(), 0);

    // The first connection on `aichatrooms/remote/1` uses the device key, so
    // it confirms the entry at the computer (section 8.3).
    rig.net.plan([Plan::Accept]);
    let (link, _events) = Link::start(
        LinkConfig::for_entry(&entry, PHONE_APP).unwrap(),
        Arc::new(rig.net.clone()),
        rig.clock.clone(),
    );
    let remote = rig.accepted.next().await;
    assert_eq!(remote.conn.alpn, wire::REMOTE_ALPN);
    assert_eq!(remote.conn.phone_key, rig.device);
    assert_ne!(hex::encode(&remote.conn.phone_key), PAIRING_PUBLIC);
    assert_eq!(
        rig.net.routes().last(),
        Some(&Route::Relay(RELAY.to_owned()))
    );
    assert_eq!(rig.net.pairings().len(), 1, "no second pairing endpoint");
    link.stop().await;
}

#[tokio::test]
async fn after_a_pairing_no_file_of_the_phone_holds_the_secret_or_the_pairing_key() {
    let mut rig = rig();
    let (result, computer, mut stream, _hello) = rig.challenge(vector_secret(), challenge()).await;
    write(
        &mut stream,
        &PairFromComputer::Paired {
            computer_name: "Desk".into(),
        },
        PAIR_FRAME_MAX,
    )
    .await;
    result
        .unwrap()
        .finish(&rig.list, &*rig.clock)
        .await
        .unwrap();
    drop(computer);

    let secret = vector_secret();
    let seed: [u8; 32] = hex::decode(SEED).unwrap();
    let public: [u8; 32] = hex::decode(PAIRING_PUBLIC).unwrap();
    let mut needles: Vec<Vec<u8>> = Vec::new();
    for bytes in [secret, seed, public] {
        needles.push(bytes.to_vec());
        needles.push(hex::encode(&bytes).into_bytes());
        needles.push(hex::encode(&bytes).to_uppercase().into_bytes());
    }
    let stored = files(rig.dir.path());
    assert!(!stored.is_empty(), "the list is a file");
    for (file, bytes) in &stored {
        for needle in &needles {
            assert!(
                !contains(bytes, needle),
                "{file} holds the secret, the pairing key or the public pairing key"
            );
        }
    }
    // The key store holds only the device key, and it is none of them.
    let device = rig.store.get(Entry::DeviceKey).unwrap();
    for needle in &needles {
        assert_ne!(&device, needle);
    }
    assert_eq!(rig.store.get(Entry::FileKey), None);
    assert!(rig.net.pairings()[0].shut.load(Ordering::SeqCst));
}

#[tokio::test]
async fn a_pairing_text_whose_secret_is_not_32_bytes_is_refused_before_any_dial() {
    let rig = rig();
    let good = qr_text(vector_secret());
    for secret in [
        "00".repeat(31),
        "00".repeat(33),
        "0".repeat(63),
        "zz".repeat(32),
        String::new(),
    ] {
        let text = good.replace(SECRET, &secret);
        let result =
            begin_pairing(&rig.net, &*rig.clock, &rig.list, &text, "Phone", PHONE_APP).await;
        assert_eq!(
            result.unwrap_err(),
            PairError::Text(PairingTextError::Malformed("s")),
            "{} hex characters",
            secret.len()
        );
    }
    // Nothing was derived into an endpoint and nothing was dialled.
    assert!(rig.net.pairings().is_empty());
    assert!(rig.net.routes().is_empty());
}

#[tokio::test]
async fn a_pairing_with_a_lost_last_answer_leaves_nothing_and_the_phone_pairs_again() {
    let mut rig = rig();
    let (result, computer, _stream, _hello) = rig.challenge(vector_secret(), challenge()).await;
    let challenged = result.unwrap();
    // The computer got the "Allow", and the answer is lost on the way.
    computer.lose();
    let error = challenged.finish(&rig.list, &*rig.clock).await.unwrap_err();
    assert_eq!(error, PairError::Reason(Reason::Unreachable));
    assert!(rig.list.read().unwrap().computers.is_empty());
    assert!(rig.net.pairings()[0].shut.load(Ordering::SeqCst));
    drop(computer);

    // A new code: the phone pairs again, and the new entry replaces the old
    // one at the computer (section 8.3).
    let (result, computer, mut stream, hello) = rig.challenge([9; 32], challenge()).await;
    let PairFromPhone::Hello { device_key, .. } = hello;
    assert_eq!(device_key, hex::encode(&rig.device), "the same device key");
    write(
        &mut stream,
        &PairFromComputer::Paired {
            computer_name: "Desk".into(),
        },
        PAIR_FRAME_MAX,
    )
    .await;
    result
        .unwrap()
        .finish(&rig.list, &*rig.clock)
        .await
        .unwrap();
    assert_eq!(rig.list.read().unwrap().computers.len(), 1);
    let pairings = rig.net.pairings();
    assert_eq!(pairings.len(), 2);
    assert_ne!(pairings[0].public_key, pairings[1].public_key);
    assert!(
        pairings
            .iter()
            .all(|record| record.shut.load(Ordering::SeqCst))
    );
    drop(computer);
    assert_eq!(rig.net.live_connections(), 0);
}

#[tokio::test]
async fn the_device_that_loses_the_race_says_another_device_used_this_code() {
    let mut rig = rig();
    let (result, _computer, _stream, _hello) = rig
        .challenge(
            vector_secret(),
            PairFromComputer::Refused {
                reason: PairRefusal::CodeUsed,
            },
        )
        .await;
    assert_eq!(result.unwrap_err(), PairError::Reason(Reason::CodeUsed));
    assert_eq!(
        CODE_USED,
        "Another device used this code. Choose 'Do not allow' at the computer."
    );
    assert!(rig.net.pairings()[0].shut.load(Ordering::SeqCst));
    assert!(rig.list.read().unwrap().computers.is_empty());
}

#[tokio::test]
async fn each_answer_of_the_computer_gives_its_reason() {
    for (first, reason) in [
        (
            PairFromComputer::Refused {
                reason: PairRefusal::WrongCode,
            },
            Reason::WrongCode,
        ),
        (
            PairFromComputer::Refused {
                reason: PairRefusal::NoCode,
            },
            Reason::NoCode,
        ),
        (
            PairFromComputer::Refused {
                reason: PairRefusal::TooManyPhones,
            },
            Reason::TooManyPhones,
        ),
        (
            PairFromComputer::Refused {
                reason: PairRefusal::BadDeviceKey,
            },
            Reason::BadDeviceKey,
        ),
        (PairFromComputer::Declined, Reason::Declined),
    ] {
        let mut rig = rig();
        let (result, _computer, _stream, _hello) = rig.challenge(vector_secret(), first).await;
        assert_eq!(result.unwrap_err(), PairError::Reason(reason));
        assert!(rig.net.pairings()[0].shut.load(Ordering::SeqCst));
    }
    // "Do not allow" after the six digits.
    let mut rig = rig();
    let (result, _computer, mut stream, _hello) = rig.challenge(vector_secret(), challenge()).await;
    write(&mut stream, &PairFromComputer::Declined, PAIR_FRAME_MAX).await;
    let error = result
        .unwrap()
        .finish(&rig.list, &*rig.clock)
        .await
        .unwrap_err();
    assert_eq!(error, PairError::Reason(Reason::Declined));
    assert!(rig.list.read().unwrap().computers.is_empty());
    assert!(rig.net.pairings()[0].shut.load(Ordering::SeqCst));
}

#[tokio::test]
async fn a_device_key_equal_to_the_pairing_key_never_leaves_the_phone() {
    let public: [u8; 32] = hex::decode(PAIRING_PUBLIC).unwrap();
    let (net, _accepted) = StandIn::new(public);
    let dir = tempfile::tempdir().unwrap();
    let list = PairedList::in_dir(dir.path());
    let clock = ManualClock::new(0);
    let text = qr_text(vector_secret());
    let result = guard(
        "the refusal of the device key",
        begin_pairing(&net, &*clock, &list, &text, "Phone", PHONE_APP),
    )
    .await;
    assert_eq!(result.unwrap_err(), PairError::Reason(Reason::BadDeviceKey));
    assert!(net.pairings().is_empty());
    assert!(net.routes().is_empty());
}

#[tokio::test]
async fn a_list_that_cannot_be_read_stops_the_pairing_before_the_code_is_used() {
    let rig = rig();
    std::fs::write(
        rig.dir.path().join(aichatrooms_remote::paired::FILE),
        "not json",
    )
    .unwrap();
    let result = begin_pairing(
        &rig.net,
        &*rig.clock,
        &rig.list,
        &qr_text(vector_secret()),
        "Phone",
        PHONE_APP,
    )
    .await;
    assert!(matches!(result, Err(PairError::List(_))));
    assert!(rig.net.pairings().is_empty());
}

#[tokio::test]
async fn a_pairing_connection_that_proves_another_key_is_closed_before_the_hello() {
    let mut rig = rig();
    rig.net.plan([Plan::AcceptAs([9; 32])]);
    let text = qr_text(vector_secret());
    let result = guard(
        "the pairing",
        begin_pairing(&rig.net, &*rig.clock, &rig.list, &text, "Phone", PHONE_APP),
    )
    .await;
    assert_eq!(result.unwrap_err(), PairError::Reason(Reason::BadFrame));
    let mut computer = rig.accepted.next().await;
    assert_eq!(
        computer.conn.phone_code(),
        Some(wire::CloseCode::BadFrame.code())
    );
    // The secret never went to it.
    assert!(computer.try_accept_bi().is_none());
    assert!(rig.net.pairings()[0].shut.load(Ordering::SeqCst));
}

#[tokio::test]
async fn the_first_answer_of_a_pairing_has_the_limit_of_a_welcome() {
    let mut rig = rig();
    rig.net.plan([Plan::Accept]);
    let text = qr_text(vector_secret());
    let phone = begin_pairing(&rig.net, &*rig.clock, &rig.list, &text, "Phone", PHONE_APP);
    let clock = rig.clock.clone();
    let accepted = &mut rig.accepted;
    let computer = async move {
        let (computer, stream, _hello) = computer_hello(accepted).await;
        // The limit of the whole pairing and the limit of the first answer.
        assert!(clock.until_sleepers(2).await);
        assert!(clock.waits().contains(&wire::HELLO_TO_WELCOME));
        clock.advance(wire::HELLO_TO_WELCOME - std::time::Duration::from_millis(1));
        tokio::task::yield_now().await;
        assert_eq!(clock.sleepers(), 2, "the phone gave up early");
        clock.advance(std::time::Duration::from_millis(1));
        (computer, stream)
    };
    let (result, (computer, _stream)) =
        guard("the pairing", async { tokio::join!(phone, computer) }).await;
    assert_eq!(result.unwrap_err(), PairError::Reason(Reason::Unreachable));
    assert!(computer.conn.ending().is_some());
    assert!(rig.net.pairings()[0].shut.load(Ordering::SeqCst));
}

#[tokio::test]
async fn a_pairing_stream_that_ends_before_the_first_answer_is_unreachable() {
    let mut rig = rig();
    rig.net.plan([Plan::Accept]);
    let text = qr_text(vector_secret());
    let phone = begin_pairing(&rig.net, &*rig.clock, &rig.list, &text, "Phone", PHONE_APP);
    let accepted = &mut rig.accepted;
    let computer = async move {
        let (computer, stream, _hello) = computer_hello(accepted).await;
        // The stream ends with no answer; the connection lives on.
        drop(stream);
        computer
    };
    let (result, computer) = guard("the pairing", async { tokio::join!(phone, computer) }).await;
    assert_eq!(result.unwrap_err(), PairError::Reason(Reason::Unreachable));
    assert_eq!(computer.conn.phone_code(), Some(0));
    assert!(rig.net.pairings()[0].shut.load(Ordering::SeqCst));
}

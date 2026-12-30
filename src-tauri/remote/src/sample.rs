//! A sample of the protocol for the snapshot of `docs/design-phone.md`,
//! section 7.5: the JSON of one value of each frame and of each variant of a
//! frame, and each constant that both sides must agree on (the ALPNs, the
//! close codes, the limits, the time limits, the pairing values and the rules
//! of the hashes).
//!
//! `tests/remote_surface.rs` writes [`protocol_sample`] into
//! `remote/surface.snapshot.txt`, one line for each entry. So a renamed
//! field, a removed variant or a changed limit fails the test until the
//! author decides on the version (section 7.5).
//!
//! Each enum has a function with an exhaustive `match` that names each
//! variant. A new variant thus does not compile until it has a name here, and
//! the test `each_variant_has_a_sample` fails until it has a sample.

use std::collections::BTreeMap;
use std::time::Duration;

use serde::Serialize;
use serde_json::json;

use crate::pairing::{
    self, CODE_DOMAIN, CODE_LIFE, KEY_BYTES, MAX_PHONES, NAME_MAX, NONCE_BYTES, PAIR_KEY_INFO,
    PAIR_KEY_SALT, PAIR_KEY_SEED_BYTES, PairFromComputer, PairFromPhone, PairRefusal, PairingText,
    SCHEME, SECRET_BYTES, TEXT_VERSION, UNCONFIRMED_LIFE,
};
use crate::view::UpdateSide;
use crate::wire::{
    self, ANSWER_TOO_LARGE, CALL_ARGS_MAX, CALL_FRAME_MAX, CONTROL_FRAME_MAX, Call, CloseCode,
    ComputerVersion, Confirmation, DESKTOP_ONLY, DIAL_WITH_LOOKUP, DIAL_WITH_RELAY, ENVELOPE_MAX,
    EVENT_PAYLOAD_MAX, FromComputer, FromPhone, HELLO_TO_WELCOME, IDLE_END, KEEP_ALIVE,
    LENGTH_BYTES, MAX_BIDI_STREAMS, MAX_CALLS, NEEDS_NEWER_COMPUTER, PAIR_ALPN, PAIR_FRAME_MAX,
    PUSH_FRAME_MAX, Push, READ_WITH_NO_ANSWER, REMOTE_ALPN, REMOVE_PHONE_COMMAND, REPLY_FRAME_MAX,
    REPLY_VALUE_MAX, REQUEST_ID_MAX, RETRY_FIRST, RETRY_MAX, Reply, STOPPING_FOR_UPDATE,
    TURN_OFF_COMMAND,
};

// ---------------------------------------------------------------------------
// The name of each variant: one exhaustive `match` for each enum

fn from_phone(frame: &FromPhone) -> &'static str {
    match frame {
        FromPhone::Hello { .. } => "hello",
        FromPhone::Interest { .. } => "interest",
        FromPhone::Ack { .. } => "ack",
        FromPhone::Unpair => "unpair",
        FromPhone::RemovePhone { .. } => "removePhone",
        FromPhone::TurnOff { .. } => "turnOff",
    }
}

fn from_computer(frame: &FromComputer) -> &'static str {
    match frame {
        FromComputer::Welcome { .. } => "welcome",
        FromComputer::Unpaired => "unpaired",
    }
}

fn reply(frame: &Reply) -> &'static str {
    match frame {
        Reply::Done { .. } => "done",
        Reply::Failed { .. } => "failed",
    }
}

fn push(frame: &Push) -> &'static str {
    match frame {
        Push::Event { .. } => "event",
        Push::Notice { .. } => "notice",
    }
}

fn pair_from_phone(frame: &PairFromPhone) -> &'static str {
    match frame {
        PairFromPhone::Hello { .. } => "hello",
    }
}

fn pair_from_computer(frame: &PairFromComputer) -> &'static str {
    match frame {
        PairFromComputer::Challenge { .. } => "challenge",
        PairFromComputer::Paired { .. } => "paired",
        PairFromComputer::Declined => "declined",
        PairFromComputer::Refused { .. } => "refused",
    }
}

fn pair_refusal(reason: &PairRefusal) -> &'static str {
    match reason {
        PairRefusal::WrongCode => "wrongCode",
        PairRefusal::CodeUsed => "codeUsed",
        PairRefusal::NoCode => "noCode",
        PairRefusal::Version { .. } => "version",
        PairRefusal::TooManyPhones => "tooManyPhones",
        PairRefusal::BadDeviceKey => "badDeviceKey",
    }
}

fn close_code(code: CloseCode) -> &'static str {
    match code {
        CloseCode::NotPaired => "notPaired",
        CloseCode::Version => "version",
        CloseCode::RemoteOff => "remoteOff",
        CloseCode::Replaced => "replaced",
        CloseCode::Stopping => "stopping",
        CloseCode::BadFrame => "badFrame",
    }
}

/// The names of the variants of each enum, as the `match` functions give
/// them. A new variant goes into its `match` and into this list.
pub const VARIANTS: &[(&str, &[&str])] = &[
    (
        "FromPhone",
        &[
            "ack",
            "hello",
            "interest",
            "removePhone",
            "turnOff",
            "unpair",
        ],
    ),
    ("FromComputer", &["unpaired", "welcome"]),
    ("Reply", &["done", "failed"]),
    ("Push", &["event", "notice"]),
    ("PairFromPhone", &["hello"]),
    (
        "PairFromComputer",
        &["challenge", "declined", "paired", "refused"],
    ),
    (
        "PairRefusal",
        &[
            "badDeviceKey",
            "codeUsed",
            "noCode",
            "tooManyPhones",
            "version",
            "wrongCode",
        ],
    ),
    (
        "CloseCode",
        &[
            "badFrame",
            "notPaired",
            "remoteOff",
            "replaced",
            "stopping",
            "version",
        ],
    ),
];

// ---------------------------------------------------------------------------
// The samples: fixed made-up values, never a real key or secret

const SAMPLE_KEY: [u8; KEY_BYTES] = [0x11; KEY_BYTES];
const SAMPLE_PHONE: [u8; KEY_BYTES] = [0x22; KEY_BYTES];
const SAMPLE_REQUEST: &str = "0123456789abcdef0123456789abcdef";

fn counting<const N: usize>() -> [u8; N] {
    let mut bytes = [0u8; N];
    for (byte, value) in bytes.iter_mut().zip(0u8..) {
        *byte = value;
    }
    bytes
}

fn from_phone_samples() -> Vec<FromPhone> {
    vec![
        FromPhone::Hello {
            protocol: wire::PROTOCOL,
            app_version: "0.2.0".into(),
        },
        FromPhone::Interest {
            room: Some("r".into()),
            front: true,
        },
        FromPhone::Ack { seq: 7 },
        FromPhone::Unpair,
        FromPhone::RemovePhone {
            phone: "22222222".into(),
            confirmation: Confirmation::for_remove_phone(SAMPLE_REQUEST, "22222222"),
        },
        FromPhone::TurnOff {
            confirmation: Confirmation::for_turn_off(SAMPLE_REQUEST),
        },
    ]
}

fn from_computer_samples() -> Vec<FromComputer> {
    vec![
        FromComputer::Welcome {
            protocol: wire::PROTOCOL,
            app_version: "0.2.0".into(),
            computer_name: "Desk".into(),
            boot_id: "b".into(),
        },
        FromComputer::Unpaired,
    ]
}

fn reply_samples() -> Vec<Reply> {
    vec![
        Reply::Done {
            value: json!({ "ok": true }),
        },
        Reply::Failed {
            kind: "invalid".into(),
            message: "m".into(),
        },
    ]
}

fn push_samples() -> Vec<Push> {
    vec![
        Push::Event {
            seq: 1,
            name: "room://changed".into(),
            payload: json!({ "id": "r" }),
        },
        Push::Notice {
            seq: 2,
            kind: "approval".into(),
            room_name: "Room".into(),
            member_name: Some("Agent".into()),
            count: 1,
        },
    ]
}

fn pair_from_phone_samples() -> Vec<PairFromPhone> {
    vec![PairFromPhone::Hello {
        secret: crate::hex::encode(&counting::<SECRET_BYTES>()),
        phone_name: "Phone".into(),
        device_key: crate::hex::encode(&SAMPLE_PHONE),
        protocol: wire::PROTOCOL,
        app_version: "0.2.0".into(),
    }]
}

fn pair_refusal_samples() -> Vec<PairRefusal> {
    vec![
        PairRefusal::WrongCode,
        PairRefusal::CodeUsed,
        PairRefusal::NoCode,
        PairRefusal::Version {
            side: UpdateSide::Phone,
        },
        PairRefusal::TooManyPhones,
        PairRefusal::BadDeviceKey,
    ]
}

fn pair_from_computer_samples() -> Vec<PairFromComputer> {
    vec![
        PairFromComputer::Challenge {
            nonce: crate::hex::encode(&counting::<NONCE_BYTES>()),
        },
        PairFromComputer::Paired {
            computer_name: "Desk".into(),
        },
        PairFromComputer::Declined,
        PairFromComputer::Refused {
            reason: PairRefusal::WrongCode,
        },
    ]
}

// ---------------------------------------------------------------------------
// The sample

fn json_text<T: Serialize>(value: &T) -> String {
    serde_json::to_value(value)
        .map(|value| wire::canonical_json(&value))
        .unwrap_or_else(|error| format!("<not JSON: {error}>"))
}

fn add_frames<T: Serialize>(
    out: &mut BTreeMap<String, String>,
    kind: &str,
    samples: &[T],
    name: fn(&T) -> &'static str,
) {
    for sample in samples {
        out.insert(format!("frame.{kind}.{}", name(sample)), json_text(sample));
    }
}

fn seconds(duration: Duration) -> String {
    duration.as_secs().to_string()
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// The sample of the protocol: one entry for each frame variant and each
/// constant, as `key -> text`. The keys have no white space; each value is
/// one line.
pub fn protocol_sample() -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();

    // The frames.
    add_frames(&mut out, "FromPhone", &from_phone_samples(), from_phone);
    add_frames(
        &mut out,
        "FromComputer",
        &from_computer_samples(),
        from_computer,
    );
    add_frames(&mut out, "Reply", &reply_samples(), reply);
    add_frames(&mut out, "Push", &push_samples(), push);
    add_frames(
        &mut out,
        "PairFromPhone",
        &pair_from_phone_samples(),
        pair_from_phone,
    );
    add_frames(
        &mut out,
        "PairFromComputer",
        &pair_from_computer_samples(),
        pair_from_computer,
    );
    add_frames(
        &mut out,
        "PairRefusal",
        &pair_refusal_samples(),
        pair_refusal,
    );
    let call = Call {
        command: "post_message".into(),
        args: json!({ "roomId": "r" }),
        request_id: Some(SAMPLE_REQUEST.into()),
        confirmation: Some(Confirmation::for_call(
            SAMPLE_REQUEST,
            "post_message",
            &json!({ "roomId": "r" }),
        )),
    };
    out.insert("frame.Call.full".into(), json_text(&call));
    let read = Call {
        command: "list_rooms".into(),
        args: json!({}),
        request_id: None,
        confirmation: None,
    };
    out.insert("frame.Call.read".into(), json_text(&read));
    out.insert(
        "frame.ComputerVersion".into(),
        json_text(&ComputerVersion::of_this_build("0.2.0")),
    );

    // The close codes.
    for code in CloseCode::ALL {
        out.insert(
            format!("close.{}", close_code(code)),
            format!("{} tries_again={}", code.code(), code.tries_again()),
        );
    }
    out.insert("close.stoppingForUpdate".into(), text(STOPPING_FOR_UPDATE));

    // The ALPNs, the limits and the time limits.
    out.insert("alpn.pair".into(), text(PAIR_ALPN));
    out.insert("alpn.remote".into(), text(REMOTE_ALPN));
    for (name, value) in [
        ("lengthBytes", LENGTH_BYTES),
        ("controlFrameMax", CONTROL_FRAME_MAX),
        ("pairFrameMax", PAIR_FRAME_MAX),
        ("callArgsMax", CALL_ARGS_MAX),
        ("replyValueMax", REPLY_VALUE_MAX),
        ("eventPayloadMax", EVENT_PAYLOAD_MAX),
        ("envelopeMax", ENVELOPE_MAX),
        ("callFrameMax", CALL_FRAME_MAX),
        ("replyFrameMax", REPLY_FRAME_MAX),
        ("pushFrameMax", PUSH_FRAME_MAX),
        ("requestIdMax", REQUEST_ID_MAX),
    ] {
        out.insert(format!("limit.{name}"), value.to_string());
    }
    out.insert("limit.maxCalls".into(), MAX_CALLS.to_string());
    out.insert("limit.maxBidiStreams".into(), MAX_BIDI_STREAMS.to_string());
    for (name, value) in [
        ("dialWithRelay", DIAL_WITH_RELAY),
        ("dialWithLookup", DIAL_WITH_LOOKUP),
        ("helloToWelcome", HELLO_TO_WELCOME),
        ("readWithNoAnswer", READ_WITH_NO_ANSWER),
        ("keepAlive", KEEP_ALIVE),
        ("idleEnd", IDLE_END),
        ("retryFirst", RETRY_FIRST),
        ("retryMax", RETRY_MAX),
    ] {
        out.insert(format!("time.{name}"), seconds(value));
    }

    // The texts of the bridge and the names of the control confirmations.
    out.insert("text.desktopOnly".into(), DESKTOP_ONLY.into());
    out.insert("text.answerTooLarge".into(), ANSWER_TOO_LARGE.into());
    out.insert(
        "text.needsNewerComputer".into(),
        NEEDS_NEWER_COMPUTER.into(),
    );
    out.insert("confirm.removePhone".into(), REMOVE_PHONE_COMMAND.into());
    out.insert("confirm.turnOff".into(), TURN_OFF_COMMAND.into());

    // The hashes: the rule of `canonical_json` and of `args_hash`.
    let mixed = json!({ "b": [1, "x", null], "a": { "d": true, "c": 1.5 } });
    out.insert("hash.canonicalJson".into(), wire::canonical_json(&mixed));
    out.insert("hash.argsHash".into(), wire::args_hash(&mixed));

    // Pairing.
    out.insert("pair.scheme".into(), SCHEME.into());
    out.insert("pair.textVersion".into(), TEXT_VERSION.into());
    out.insert("pair.codeDomain".into(), text(CODE_DOMAIN));
    out.insert("pair.keyInfo".into(), text(PAIR_KEY_INFO));
    out.insert(
        "pair.keySalt".into(),
        PAIR_KEY_SALT.map_or_else(|| "none".to_owned(), crate::hex::encode),
    );
    for (name, value) in [
        ("keySeedBytes", PAIR_KEY_SEED_BYTES),
        ("secretBytes", SECRET_BYTES),
        ("nonceBytes", NONCE_BYTES),
        ("keyBytes", KEY_BYTES),
        ("nameMax", NAME_MAX),
        ("maxPhones", MAX_PHONES),
    ] {
        out.insert(format!("pair.{name}"), value.to_string());
    }
    out.insert("pair.codeLife".into(), seconds(CODE_LIFE));
    out.insert("pair.unconfirmedLife".into(), seconds(UNCONFIRMED_LIFE));
    let qr = PairingText {
        computer: SAMPLE_KEY,
        secret: counting(),
        relay: Some("https://relay.example".into()),
        computer_name: Some("Desk".into()),
    };
    out.insert("pair.text".into(), qr.to_text());
    out.insert(
        "pair.sixDigits".into(),
        pairing::six_digits(&SAMPLE_KEY, &SAMPLE_PHONE, &counting()),
    );
    out.insert(
        "pair.keySeed".into(),
        pairing::pairing_key_seed(&counting())
            .map(|seed| crate::hex::encode(seed.bytes()))
            .unwrap_or_else(|error| error.to_string()),
    );
    out.insert("pair.shortKey".into(), pairing::short_key(&SAMPLE_PHONE));
    out
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use serde_json::Value;

    use super::*;

    fn names<T>(samples: &[T], name: fn(&T) -> &'static str) -> BTreeSet<&'static str> {
        samples.iter().map(name).collect()
    }

    #[test]
    fn each_variant_has_a_sample() {
        let found: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::from([
            ("FromPhone", names(&from_phone_samples(), from_phone)),
            (
                "FromComputer",
                names(&from_computer_samples(), from_computer),
            ),
            ("Reply", names(&reply_samples(), reply)),
            ("Push", names(&push_samples(), push)),
            (
                "PairFromPhone",
                names(&pair_from_phone_samples(), pair_from_phone),
            ),
            (
                "PairFromComputer",
                names(&pair_from_computer_samples(), pair_from_computer),
            ),
            ("PairRefusal", names(&pair_refusal_samples(), pair_refusal)),
            (
                "CloseCode",
                CloseCode::ALL.into_iter().map(close_code).collect(),
            ),
        ]);
        for (kind, listed) in VARIANTS {
            let listed: BTreeSet<&str> = listed.iter().copied().collect();
            assert_eq!(
                found.get(kind),
                Some(&listed),
                "{kind}: each variant of its match needs a name in VARIANTS and a sample"
            );
        }
        assert_eq!(found.len(), VARIANTS.len());
    }

    #[test]
    fn each_entry_is_one_line_with_a_key_of_no_white_space() {
        let sample = protocol_sample();
        assert!(sample.len() > 60, "{}", sample.len());
        for (key, value) in &sample {
            assert!(!key.contains(char::is_whitespace), "{key}");
            assert!(!value.contains('\n'), "{key}");
            assert!(!value.starts_with("<not JSON"), "{key}: {value}");
        }
        assert_eq!(
            sample["pair.keySeed"],
            "1c477c982cb6387710881f721e73f4021490ad253416d429a672127fe38edba5"
        );
        assert_eq!(
            sample["frame.FromComputer.welcome"],
            r#"{"appVersion":"0.2.0","bootId":"b","computerName":"Desk","protocol":1,"type":"welcome"}"#
        );
    }

    #[test]
    fn a_renamed_field_or_a_new_limit_changes_the_sample() {
        // The sample is a function of the serde shape: a frame written with
        // another field name gives another text.
        let renamed = json!({ "app_version": "0.2.0", "boot_id": "b",
                              "computer_name": "Desk", "protocol": 1, "type": "welcome" });
        assert_ne!(
            protocol_sample()["frame.FromComputer.welcome"],
            wire::canonical_json(&renamed)
        );
        assert_eq!(protocol_sample()["limit.pairFrameMax"], "4096");
        let value: Value = serde_json::from_str(&protocol_sample()["frame.Call.read"]).unwrap();
        assert!(value.get("requestId").is_none(), "{value}");
    }
}

//! A sample of the protocol for the snapshot of `docs/design-phone.md`,
//! section 7.5: the JSON of each variant of each frame, the list of the
//! variants of each enum of the wire, each constant that both sides must
//! agree on (the ALPNs, the close codes, the limits, the time limits, the
//! pairing values and the rules of the hashes), and fixed cases of the rules
//! that are code (the `Confirm::When` functions, the version rules and the
//! form of a request ID).
//!
//! `tests/remote_surface.rs` writes [`protocol_sample`] into
//! `remote/surface.snapshot.txt`, one line for each entry. So a renamed
//! field, a new or removed variant, a changed limit or a wider rule fails the
//! test until the author decides on the version (section 7.5). The test also
//! decodes each old frame sample of the file with the new type
//! ([`decode_frame`]): a new field with no serde default is breaking.
//! The `nullable.*` lines hold the fields that a reader accepts as `null`,
//! found from the type, so a required field that becomes optional shows. A
//! test decodes each sample with one more field in each JSON object, so a
//! reader that refuses an unknown field fails.
//!
//! The list of the variants of each enum comes from serde itself
//! ([`variant_names`]), not from a list that a person writes. A new variant
//! thus changes its `variants.*` line, and the test `each_variant_has_a_sample`
//! fails until it has a sample.

use std::collections::BTreeMap;
use std::time::Duration;

use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value, json};

use crate::pairing::{
    self, CODE_DOMAIN, CODE_LIFE, KEY_BYTES, MAX_PHONES, NAME_MAX, NONCE_BYTES, PAIR_KEY_INFO,
    PAIR_KEY_SALT, PAIR_KEY_SEED_BYTES, PairFromComputer, PairFromPhone, PairRefusal, PairingText,
    SCHEME, SECRET_BYTES, TEXT_VERSION, UNCONFIRMED_LIFE,
};
use crate::surface::{COMMANDS, Confirm};
use crate::view::UpdateSide;
use crate::wire::{
    self, ANSWER_TOO_LARGE, CALL_ARGS_MAX, CALL_FRAME_MAX, CONTROL_FRAME_MAX, Call, CloseCode,
    ComputerVersion, Confirmation, DESKTOP_ONLY, DIAL_WITH_LOOKUP, DIAL_WITH_RELAY, ENVELOPE_MAX,
    EVENT_PAYLOAD_MAX, FromComputer, FromPhone, HELLO_TO_WELCOME, IDLE_END, KEEP_ALIVE,
    LENGTH_BYTES, MAX_BIDI_STREAMS, MAX_CALLS, NEEDS_NEWER_COMPUTER, OLDEST_PROTOCOL, PAIR_ALPN,
    PAIR_FRAME_MAX, PROTOCOL, PUSH_FRAME_MAX, Push, READ_WITH_NO_ANSWER, REMOTE_ALPN,
    REMOVE_PHONE_COMMAND, REPLY_FRAME_MAX, REPLY_VALUE_MAX, REQUEST_ID_MAX, RETRY_FIRST, RETRY_MAX,
    Reply, STOPPING_FOR_UPDATE, TURN_OFF_COMMAND,
};

// ---------------------------------------------------------------------------
// The variants of each enum, from serde

/// The names of the variants of the enum `T` as serde reads them, in the
/// order of the declaration. `probe` makes a JSON value that holds the name
/// of a variant where serde reads it (`{"type": name}` for a tagged frame, a
/// bare string for a unit enum). The function gives serde a name that no
/// variant has: serde then refuses it and lists each variant that it knows.
/// An empty list means that the probe or the text of serde changed: the
/// tests fail on it.
///
/// serde also lists each alias (`#[serde(alias = "...")]`) as a name. The
/// wire allows no alias on a variant (`docs/design-phone.md`, section 7.5):
/// an alias would have no sample, so `each_variant_has_a_sample` fails.
pub fn variant_names<T: DeserializeOwned>(probe: impl Fn(&str) -> Value) -> Vec<String> {
    let Err(error) = serde_json::from_value::<T>(probe("\u{1}")) else {
        return Vec::new();
    };
    let message = error.to_string();
    let Some((_, expected)) = message.split_once("expected") else {
        return Vec::new();
    };
    expected
        .split('`')
        .skip(1)
        .step_by(2)
        .map(str::to_owned)
        .collect()
}

/// A probe for [`variant_names`]: `{"<field>": name}`.
fn tagged(field: &'static str) -> impl Fn(&str) -> Value {
    move |name| Value::Object(Map::from_iter([(field.to_owned(), Value::from(name))]))
}

/// A probe for [`variant_names`]: the bare name.
fn bare(name: &str) -> Value {
    Value::from(name)
}

/// The tag field of each frame enum, and `None` for a frame that is a struct.
const FRAMES: &[(&str, Option<&str>)] = &[
    ("Call", None),
    ("ComputerVersion", None),
    ("FromComputer", Some("type")),
    ("FromPhone", Some("type")),
    ("PairFromComputer", Some("type")),
    ("PairFromPhone", Some("type")),
    ("PairRefusal", Some("kind")),
    ("Push", Some("type")),
    ("Reply", Some("type")),
];

/// The variants of each enum of the wire, from the type: each frame enum,
/// and each enum inside a frame ([`UpdateSide`] in `PairRefusal::Version`),
/// and [`CloseCode`].
pub fn wire_variants() -> BTreeMap<&'static str, Vec<String>> {
    BTreeMap::from([
        ("CloseCode", variant_names::<CloseCode>(bare)),
        (
            "FromComputer",
            variant_names::<FromComputer>(tagged("type")),
        ),
        ("FromPhone", variant_names::<FromPhone>(tagged("type"))),
        (
            "PairFromComputer",
            variant_names::<PairFromComputer>(tagged("type")),
        ),
        (
            "PairFromPhone",
            variant_names::<PairFromPhone>(tagged("type")),
        ),
        ("PairRefusal", variant_names::<PairRefusal>(tagged("kind"))),
        ("Push", variant_names::<Push>(tagged("type"))),
        ("Reply", variant_names::<Reply>(tagged("type"))),
        ("UpdateSide", variant_names::<UpdateSide>(bare)),
    ])
}

/// Decodes the JSON of a frame sample with the type `kind` of this build.
/// The snapshot test decodes each old sample of the file with it: an error
/// means that a reader of this build refuses the frame of an older writer
/// (a new field with no serde default, a removed variant, a changed type).
///
/// # Errors
///
/// Returns the text of the serde error, or a text for a kind that this build
/// does not have.
pub fn decode_frame(kind: &str, json: &str) -> Result<(), String> {
    fn read<T: DeserializeOwned>(json: &str) -> Result<(), String> {
        serde_json::from_str::<T>(json)
            .map(drop)
            .map_err(|error| error.to_string())
    }
    match kind {
        "Call" => read::<Call>(json),
        "ComputerVersion" => read::<ComputerVersion>(json),
        "FromComputer" => read::<FromComputer>(json),
        "FromPhone" => read::<FromPhone>(json),
        "PairFromComputer" => read::<PairFromComputer>(json),
        "PairFromPhone" => read::<PairFromPhone>(json),
        "PairRefusal" => read::<PairRefusal>(json),
        "Push" => read::<Push>(json),
        "Reply" => read::<Reply>(json),
        _ => Err(format!("this build has no frame type {kind}")),
    }
}

// ---------------------------------------------------------------------------
// The samples: fixed made-up values, never a real key or secret
//
// Each sample is `(case, frame)`. Its key is `frame.<Kind>.<variant>`, and
// `.<case>` after it when the case is not empty. The case `max` has the
// largest value of each number type, so a narrower type does not compile.
// Each optional value has one sample with a value and one with none. Each
// open string field (a command, an event name, the kind of a failure or of a
// notice) has one sample with a value that no list has (`unknown*`).

const SAMPLE_KEY: [u8; KEY_BYTES] = [0x11; KEY_BYTES];
const SAMPLE_PHONE: [u8; KEY_BYTES] = [0x22; KEY_BYTES];
const SAMPLE_REQUEST: &str = "0123456789abcdef0123456789abcdef";

/// A value of an open string field that no list has: the case
/// `unknownKind`. A field that later gets a closed type does not decode this
/// old sample, so the snapshot test marks the change.
const UNKNOWN_KIND: &str = "zz_unknown_kind";

fn counting<const N: usize>() -> [u8; N] {
    let mut bytes = [0u8; N];
    for (byte, value) in bytes.iter_mut().zip(0u8..) {
        *byte = value;
    }
    bytes
}

fn from_phone_samples() -> Vec<(&'static str, FromPhone)> {
    vec![
        (
            "",
            FromPhone::Hello {
                protocol: PROTOCOL,
                app_version: "0.2.0".into(),
            },
        ),
        (
            "max",
            FromPhone::Hello {
                protocol: u32::MAX,
                app_version: "0.2.0".into(),
            },
        ),
        (
            "",
            FromPhone::Interest {
                room: Some("r".into()),
                front: true,
            },
        ),
        (
            "noRoom",
            FromPhone::Interest {
                room: None,
                front: false,
            },
        ),
        ("", FromPhone::Ack { seq: 7 }),
        ("max", FromPhone::Ack { seq: u64::MAX }),
        ("", FromPhone::Unpair),
        (
            "",
            FromPhone::RemovePhone {
                phone: "22222222".into(),
                confirmation: Confirmation::for_remove_phone(SAMPLE_REQUEST, "22222222"),
            },
        ),
        (
            "",
            FromPhone::TurnOff {
                confirmation: Confirmation::for_turn_off(SAMPLE_REQUEST),
            },
        ),
    ]
}

fn from_computer_samples() -> Vec<(&'static str, FromComputer)> {
    let welcome = |protocol| FromComputer::Welcome {
        protocol,
        app_version: "0.2.0".into(),
        computer_name: "Desk".into(),
        boot_id: "b".into(),
    };
    vec![
        ("", welcome(PROTOCOL)),
        ("max", welcome(u32::MAX)),
        ("", FromComputer::Unpaired),
    ]
}

fn reply_samples() -> Vec<(&'static str, Reply)> {
    vec![
        (
            "",
            Reply::Done {
                value: json!({ "ok": true }),
            },
        ),
        (
            "",
            Reply::Failed {
                kind: "invalid".into(),
                message: "m".into(),
            },
        ),
        (
            "unknownKind",
            Reply::Failed {
                kind: UNKNOWN_KIND.into(),
                message: "m".into(),
            },
        ),
    ]
}

fn push_samples() -> Vec<(&'static str, Push)> {
    let event = |seq| Push::Event {
        seq,
        name: "room://changed".into(),
        payload: json!({ "id": "r" }),
    };
    let notice = |seq, member_name, count| Push::Notice {
        seq,
        kind: "approval".into(),
        room_id: Some("room-1".into()),
        room_name: "Room".into(),
        member_name,
        count,
    };
    let unknown_event = Push::Event {
        seq: 1,
        name: "zz://unknown".into(),
        payload: json!({ "id": "r" }),
    };
    let unknown_notice = Push::Notice {
        seq: 2,
        kind: UNKNOWN_KIND.into(),
        room_id: None,
        room_name: "Room".into(),
        member_name: Some("Agent".into()),
        count: 1,
    };
    vec![
        ("", event(1)),
        ("max", event(u64::MAX)),
        ("unknownName", unknown_event),
        ("", notice(2, Some("Agent".into()), 1)),
        ("max", notice(u64::MAX, Some("Agent".into()), u32::MAX)),
        ("noMember", notice(2, None, 1)),
        ("unknownKind", unknown_notice),
    ]
}

fn pair_from_phone_samples() -> Vec<(&'static str, PairFromPhone)> {
    let hello = |protocol| PairFromPhone::Hello {
        secret: crate::hex::encode(&counting::<SECRET_BYTES>()),
        phone_name: "Phone".into(),
        device_key: crate::hex::encode(&SAMPLE_PHONE),
        protocol,
        app_version: "0.2.0".into(),
    };
    vec![("", hello(PROTOCOL)), ("max", hello(u32::MAX))]
}

fn pair_refusal_samples() -> Vec<(&'static str, PairRefusal)> {
    vec![
        ("", PairRefusal::WrongCode),
        ("", PairRefusal::CodeUsed),
        ("", PairRefusal::NoCode),
        (
            "",
            PairRefusal::Version {
                side: UpdateSide::Phone,
            },
        ),
        (
            "computer",
            PairRefusal::Version {
                side: UpdateSide::Computer,
            },
        ),
        ("", PairRefusal::TooManyPhones),
        ("", PairRefusal::BadDeviceKey),
    ]
}

fn pair_from_computer_samples() -> Vec<(&'static str, PairFromComputer)> {
    vec![
        (
            "",
            PairFromComputer::Challenge {
                nonce: crate::hex::encode(&counting::<NONCE_BYTES>()),
            },
        ),
        (
            "",
            PairFromComputer::Paired {
                computer_name: "Desk".into(),
            },
        ),
        ("", PairFromComputer::Declined),
        (
            "",
            PairFromComputer::Refused {
                reason: PairRefusal::WrongCode,
            },
        ),
    ]
}

fn call_samples() -> Vec<(&'static str, Call)> {
    vec![
        (
            "full",
            Call {
                command: "post_message".into(),
                args: json!({ "roomId": "r" }),
                request_id: Some(SAMPLE_REQUEST.into()),
                confirmation: Some(Confirmation::for_call(
                    SAMPLE_REQUEST,
                    "post_message",
                    &json!({ "roomId": "r" }),
                )),
            },
        ),
        (
            "read",
            Call {
                command: "list_rooms".into(),
                args: json!({}),
                request_id: None,
                confirmation: None,
            },
        ),
        (
            "unknownCommand",
            Call {
                command: "zz_unknown_command".into(),
                args: json!({}),
                request_id: None,
                confirmation: None,
            },
        ),
    ]
}

fn computer_version_samples() -> Vec<(&'static str, ComputerVersion)> {
    vec![
        ("", ComputerVersion::of_this_build("0.2.0")),
        (
            "max",
            ComputerVersion {
                oldest_protocol: u32::MAX,
                protocol: u32::MAX,
                app_version: "0.2.0".into(),
            },
        ),
    ]
}

// ---------------------------------------------------------------------------
// The cases of the rules that are code

/// The arguments for each `Confirm::When` function (section 16.1). Each
/// function reads only its own fields, so one set of arguments holds the
/// fields of each function. `empty` and each `risky*` case must ask for a
/// proof; `safe` and `safeOther` must not. A function that later asks for a
/// proof in a `safe` case breaks an old phone, which sends no proof. A
/// function that later asks in fewer `risky` cases is compatible for the
/// wire, but the reviewer sees it in the difference of the snapshot.
/// `tests/remote_surface.rs` checks each function against the JSON of the
/// real Rust types.
fn when_cases() -> [(&'static str, Value); 6] {
    let safe = |preset: &str, answer: &str, expected: bool| {
        json!({
            "answer": { "kind": answer },
            "defaults": { "permissionPreset": preset },
            "expected": expected,
            "member": { "agent": { "permissionPreset": preset } },
            "on": false,
            "settings": { "apiKeyFallback": { "p": false }, "permissionPreset": preset },
            "spec": { "agents": [{ "permissionPreset": preset }], "fullAuto": false },
            "trusted": false,
        })
    };
    // Each risky case turns on each risky part. `spec` covers each path of
    // `create_room`: the room switch, and an agent on Full auto with the
    // switch off and with no switch.
    let risky = |choice: &str, expected: bool, keys: Value, spec: Value| {
        json!({
            "answer": { "kind": "always_allow", "choice": choice },
            "defaults": { "permissionPreset": "full_auto" },
            "expected": expected,
            "member": { "agent": { "permissionPreset": "full_auto" } },
            "on": true,
            "settings": { "apiKeyFallback": keys, "permissionPreset": "full_auto" },
            "spec": spec,
            "trusted": true,
        })
    };
    [
        ("empty", json!({})),
        ("safe", safe("ask", "allow_once", false)),
        ("safeOther", safe("edit_worktree", "deny", true)),
        (
            "risky",
            risky(
                "exact",
                false,
                json!({ "p": true }),
                json!({ "agents": [{ "permissionPreset": "ask" }], "fullAuto": true }),
            ),
        ),
        (
            "riskyOther",
            risky(
                "first-word",
                true,
                json!({ "p": false, "q": true }),
                json!({ "agents": [{ "permissionPreset": "full_auto" }], "fullAuto": false }),
            ),
        ),
        (
            "riskyThird",
            risky(
                "first-words",
                true,
                json!({ "p": "yes" }),
                json!({ "agents": [{ "permissionPreset": "ask" }, { "permissionPreset": "full_auto" }] }),
            ),
        ),
    ]
}

fn side_text(side: Option<UpdateSide>) -> String {
    match side {
        None => "none".to_owned(),
        Some(side) => json_text(&side),
    }
}

fn add_rule_cases(out: &mut BTreeMap<String, String>) {
    for rule in COMMANDS {
        if let Confirm::When(_) = rule.confirm {
            for (case, args) in when_cases() {
                let proof = if rule.confirm.needed(&args) {
                    "proof"
                } else {
                    "none"
                };
                out.insert(format!("when.{}.{case}", rule.name), proof.to_owned());
            }
        }
    }
    for (case, phone) in [
        ("belowOldest", OLDEST_PROTOCOL.saturating_sub(1)),
        ("oldest", OLDEST_PROTOCOL),
        ("newest", PROTOCOL),
        ("aboveNewest", PROTOCOL.saturating_add(1)),
    ] {
        let text = match wire::protocol_in_use(phone) {
            Ok(protocol) => format!("ok {protocol}"),
            Err(side) => json_text(&side),
        };
        out.insert(format!("version.protocolInUse.{case}"), text);
    }
    let computer = ComputerVersion {
        oldest_protocol: 2,
        protocol: 4,
        app_version: "0.2.0".into(),
    };
    for phone in [1, 2, 4, 5] {
        out.insert(
            format!("version.sideFor.{phone}"),
            side_text(computer.side_for(phone)),
        );
    }
    for (case, phone, desk) in [
        ("samePatchDiffers", "0.2.1", "0.2.7"),
        ("phoneOlder", "0.2.9", "0.3.0"),
        ("computerOlder", "1.0.0", "0.9.9"),
        ("majorDiffers", "1.2.0", "2.0.0"),
        ("preRelease", "0.3.0-beta.1", "0.3.2"),
        ("build", "0.3.0+abc", "0.3.0"),
        ("twoParts", "0.3", "0.3.0"),
        ("fourParts", "0.3.0.1", "0.3.0"),
    ] {
        let text = match wire::app_version_side(phone, desk) {
            Ok(side) => side_text(side),
            Err(_) => "error".to_owned(),
        };
        out.insert(format!("version.appVersionSide.{case}"), text);
    }
    let longest = "a".repeat(REQUEST_ID_MAX);
    let too_long = "a".repeat(REQUEST_ID_MAX + 1);
    for (case, id) in [
        ("empty", ""),
        ("longest", longest.as_str()),
        ("tooLong", too_long.as_str()),
        ("signs", "aZ09-_"),
        ("space", "a b"),
        ("dot", "a.b"),
        ("slash", "a/b"),
        ("nonAscii", "\u{e9}"),
    ] {
        out.insert(
            format!("requestId.{case}"),
            wire::is_request_id(id).to_string(),
        );
    }
}

// ---------------------------------------------------------------------------
// The sample

fn json_text<T: Serialize>(value: &T) -> String {
    serde_json::to_value(value)
        .map(|value| wire::canonical_json(&value))
        .unwrap_or_else(|error| format!("<not JSON: {error}>"))
}

/// The key of a sample: `frame.<kind>`, then the variant (the value of the
/// tag field), then the case.
fn frame_key(kind: &str, tag: Option<&str>, case: &str, value: &Value) -> String {
    let mut key = format!("frame.{kind}");
    if let Some(field) = tag {
        key.push('.');
        key.push_str(
            value
                .get(field)
                .and_then(Value::as_str)
                .unwrap_or("<no tag>"),
        );
    }
    if !case.is_empty() {
        key.push('.');
        key.push_str(case);
    }
    key
}

/// The tag field of a frame kind, or `None` for a struct.
fn frame_tag(kind: &str) -> Option<&'static str> {
    FRAMES
        .iter()
        .find(|(name, _)| *name == kind)
        .and_then(|(_, tag)| *tag)
}

fn add_frames<T: Serialize>(
    out: &mut BTreeMap<String, String>,
    kind: &str,
    samples: &[(&'static str, T)],
) {
    let tag = frame_tag(kind);
    for (case, sample) in samples {
        let value = serde_json::to_value(sample).unwrap_or(Value::Null);
        out.insert(frame_key(kind, tag, case, &value), json_text(sample));
    }
}

/// `true` when a reader of this build decodes the frame.
fn decodes(kind: &str, value: &Value) -> bool {
    decode_frame(kind, &value.to_string()).is_ok()
}

/// A copy of `root` with `value` at the JSON path `path`.
fn with_value_at(root: &Value, path: &[String], value: Value) -> Value {
    let mut copy = root.clone();
    let pointer: String = path.iter().map(|part| format!("/{part}")).collect();
    if let Some(slot) = copy.pointer_mut(&pointer) {
        *slot = value;
    }
    copy
}

/// The fields of a frame sample that a reader of this build accepts as
/// `null`, as JSON paths (`room`, `confirmation.requestId`), at each depth.
/// A field that also accepts a value of another JSON kind (a
/// `serde_json::Value`, such as `payload`) counts, and the walk does not go
/// inside it. The tag field does not count.
fn nullable_fields(
    kind: &str,
    root: &Value,
    tag: Option<&str>,
    path: &mut Vec<String>,
    out: &mut std::collections::BTreeSet<String>,
) {
    let Some(node) = root.pointer(
        &path
            .iter()
            .map(|part| format!("/{part}"))
            .collect::<String>(),
    ) else {
        return;
    };
    let Some(object) = node.as_object() else {
        return;
    };
    for (name, value) in object {
        if path.is_empty() && Some(name.as_str()) == tag {
            continue;
        }
        path.push(name.clone());
        if decodes(kind, &with_value_at(root, path, Value::Null)) {
            out.insert(path.join("."));
        }
        let opaque = decodes(kind, &with_value_at(root, path, json!([[]])));
        if !opaque && value.is_object() {
            nullable_fields(kind, root, tag, path, out);
        }
        path.pop();
    }
}

/// The `nullable.<Kind>[.<variant>]` lines: for each frame variant, the
/// fields that a reader accepts as `null`, over each of its samples. A field
/// that an old reader requires and that joins this set breaks the old
/// reader: a new writer can send `null` or leave it out.
fn add_nullable(out: &mut BTreeMap<String, String>) {
    let mut nullable: BTreeMap<String, std::collections::BTreeSet<String>> = BTreeMap::new();
    for (key, json) in out.iter() {
        let parts: Vec<&str> = key.split('.').collect();
        let (Some(&"frame"), Some(kind)) = (parts.first(), parts.get(1)) else {
            continue;
        };
        let tag = frame_tag(kind);
        let end = if tag.is_some() { 3 } else { 2 }.min(parts.len());
        let base = parts[1..end].join(".");
        let value: Value = serde_json::from_str(json).unwrap_or(Value::Null);
        let fields = nullable.entry(base).or_default();
        nullable_fields(kind, &value, tag, &mut Vec::new(), fields);
    }
    for (base, fields) in nullable {
        let text = if fields.is_empty() {
            "-".to_owned()
        } else {
            fields.into_iter().collect::<Vec<_>>().join(",")
        };
        out.insert(format!("nullable.{base}"), text);
    }
}

fn seconds(duration: Duration) -> String {
    duration.as_secs().to_string()
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// The sample of the protocol: one entry for each frame sample, each list of
/// variants, each constant and each case of a rule, as `key -> text`. The
/// keys have no white space; each value is one line.
pub fn protocol_sample() -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();

    // The frames, and the variants of each enum.
    add_frames(&mut out, "FromPhone", &from_phone_samples());
    add_frames(&mut out, "FromComputer", &from_computer_samples());
    add_frames(&mut out, "Reply", &reply_samples());
    add_frames(&mut out, "Push", &push_samples());
    add_frames(&mut out, "PairFromPhone", &pair_from_phone_samples());
    add_frames(&mut out, "PairFromComputer", &pair_from_computer_samples());
    add_frames(&mut out, "PairRefusal", &pair_refusal_samples());
    add_frames(&mut out, "Call", &call_samples());
    add_frames(&mut out, "ComputerVersion", &computer_version_samples());
    add_nullable(&mut out);
    for (kind, mut names) in wire_variants() {
        names.sort();
        out.insert(format!("variants.{kind}"), names.join(","));
    }

    // The close codes, by their number: only the number is on the wire
    // (section 7.3). The name is for the reader of the file.
    for code in CloseCode::ALL {
        let name = serde_json::to_value(code)
            .ok()
            .and_then(|name| name.as_str().map(str::to_owned))
            .unwrap_or_else(|| format!("{code:?}"));
        out.insert(
            format!("close.code.{}", code.code()),
            format!("{name} tries_again={}", code.tries_again()),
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

    // The rules that are code: the proofs, the versions, the request ID.
    add_rule_cases(&mut out);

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
    let bare_qr = PairingText {
        relay: None,
        computer_name: None,
        ..qr
    };
    out.insert("pair.text.bare".into(), bare_qr.to_text());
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

    use super::*;

    /// The variant names of the samples of one kind, from their JSON.
    fn sampled(kind: &str) -> BTreeSet<String> {
        let prefix = format!("frame.{kind}.");
        protocol_sample()
            .keys()
            .filter_map(|key| key.strip_prefix(&prefix))
            .map(|rest| rest.split('.').next().unwrap_or_default().to_owned())
            .collect()
    }

    #[test]
    fn each_variant_has_a_sample() {
        let variants = wire_variants();
        for (kind, tag) in FRAMES {
            if tag.is_none() {
                continue;
            }
            let names: BTreeSet<String> = variants[kind].iter().cloned().collect();
            assert!(!names.is_empty(), "{kind}: serde gave no variant names");
            assert_eq!(
                sampled(kind),
                names,
                "{kind}: each variant needs a sample in sample.rs"
            );
        }
        // Each frame enum is in FRAMES and in `wire_variants`.
        let enums: BTreeSet<&str> = FRAMES
            .iter()
            .filter(|(_, tag)| tag.is_some())
            .map(|(kind, _)| *kind)
            .collect();
        let listed: BTreeSet<&str> = variants
            .keys()
            .copied()
            .filter(|kind| !matches!(*kind, "CloseCode" | "UpdateSide"))
            .collect();
        assert_eq!(enums, listed);
        // Each close code is in `CloseCode::ALL`, with its own number.
        let all: Vec<String> = CloseCode::ALL
            .iter()
            .map(|code| {
                serde_json::to_value(code)
                    .unwrap()
                    .as_str()
                    .unwrap()
                    .to_owned()
            })
            .collect();
        assert!(!variants["CloseCode"].is_empty());
        assert_eq!(
            all, variants["CloseCode"],
            "CloseCode::ALL lists each variant, in order"
        );
        let codes: BTreeSet<u32> = CloseCode::ALL.iter().map(|code| code.code()).collect();
        assert_eq!(codes.len(), all.len(), "each close code has its own number");
        // Each side of an update has a sample inside `PairRefusal::Version`.
        let sides: BTreeSet<String> = protocol_sample()
            .iter()
            .filter(|(key, _)| key.starts_with("frame.PairRefusal.version"))
            .map(|(_, json)| {
                let value: Value = serde_json::from_str(json).unwrap();
                value["side"].as_str().unwrap().to_owned()
            })
            .collect();
        let all_sides: BTreeSet<String> = variants["UpdateSide"].iter().cloned().collect();
        assert_eq!(sides, all_sides);
    }

    #[test]
    fn serde_lists_the_variants_of_a_type() {
        assert_eq!(
            variant_names::<FromComputer>(tagged("type")),
            ["welcome", "unpaired"]
        );
        assert_eq!(variant_names::<PairFromPhone>(tagged("type")), ["hello"]);
        assert_eq!(variant_names::<UpdateSide>(bare), ["phone", "computer"]);
        // A probe in the wrong form gives no list.
        assert!(variant_names::<UpdateSide>(|_| json!(1)).is_empty());
        assert!(variant_names::<FromPhone>(bare).is_empty());
    }

    #[test]
    fn each_frame_sample_decodes_to_the_same_value() {
        let sample = protocol_sample();
        let mut frames = 0;
        for (key, json) in &sample {
            let Some(rest) = key.strip_prefix("frame.") else {
                continue;
            };
            let kind = rest.split('.').next().unwrap();
            assert_eq!(decode_frame(kind, json), Ok(()), "{key}");
            frames += 1;
        }
        assert!(frames > 25, "{frames}");
        // A reader ignores a field that it does not know (section 7.2): each
        // sample decodes also with one more field in each JSON object.
        fn with_unknown_fields(value: &mut Value) {
            match value {
                Value::Object(object) => {
                    for inner in object.values_mut() {
                        with_unknown_fields(inner);
                    }
                    object.insert("zzUnknownField".to_owned(), json!(1));
                }
                Value::Array(items) => items.iter_mut().for_each(with_unknown_fields),
                _ => {}
            }
        }
        for (key, json) in &sample {
            let Some(rest) = key.strip_prefix("frame.") else {
                continue;
            };
            let kind = rest.split('.').next().unwrap();
            let mut value: Value = serde_json::from_str(json).unwrap();
            with_unknown_fields(&mut value);
            assert_eq!(
                decode_frame(kind, &value.to_string()),
                Ok(()),
                "{key}: a reader must ignore a field that it does not know"
            );
        }
        // A sample with no field that the type needs does not decode.
        assert!(decode_frame("FromPhone", r#"{"type":"hello","protocol":1}"#).is_err());
        assert!(decode_frame("Nothing", "{}").is_err());
        // The round trip gives the same JSON.
        for (_, frame) in from_phone_samples() {
            let json = json_text(&frame);
            let back: FromPhone = serde_json::from_str(&json).unwrap();
            assert_eq!(back, frame);
        }
    }

    #[test]
    fn each_entry_is_one_line_with_a_key_of_no_white_space() {
        let sample = protocol_sample();
        assert!(sample.len() > 60, "{}", sample.len());
        for (key, value) in &sample {
            assert!(!key.contains(char::is_whitespace), "{key}");
            assert!(!value.contains('\n'), "{key}");
            assert!(!value.starts_with("<not JSON"), "{key}: {value}");
            assert!(!key.contains("<no tag>"), "{key}");
        }
        assert_eq!(
            sample["pair.keySeed"],
            "1c477c982cb6387710881f721e73f4021490ad253416d429a672127fe38edba5"
        );
        assert_eq!(
            sample["frame.FromComputer.welcome"],
            r#"{"appVersion":"0.2.0","bootId":"b","computerName":"Desk","protocol":1,"type":"welcome"}"#
        );
        assert_eq!(
            sample["frame.FromPhone.ack.max"],
            r#"{"seq":18446744073709551615,"type":"ack"}"#
        );
        assert_eq!(
            sample["variants.UpdateSide"], "computer,phone",
            "the list is sorted"
        );
        assert_eq!(sample["nullable.FromPhone.interest"], "room");
        assert_eq!(sample["nullable.FromComputer.welcome"], "-");
        assert_eq!(sample["nullable.Call"], "args,confirmation,requestId");
        assert_eq!(sample["nullable.Push.event"], "payload");
        assert_eq!(sample["close.code.6"], "badFrame tries_again=false");
    }

    #[test]
    fn the_rule_cases_hold_what_an_old_phone_needs() {
        let sample = protocol_sample();
        let mut when = 0;
        for (key, value) in &sample {
            let Some(rest) = key.strip_prefix("when.") else {
                continue;
            };
            when += 1;
            let case = rest.rsplit('.').next().unwrap();
            let expected = if case == "empty" || case.starts_with("risky") {
                "proof"
            } else {
                "none"
            };
            assert_eq!(value, expected, "{key}");
        }
        assert!(when >= 54, "{when}");
        assert_eq!(sample["version.protocolInUse.belowOldest"], r#""phone""#);
        assert_eq!(
            sample["version.protocolInUse.newest"],
            format!("ok {PROTOCOL}")
        );
        assert_eq!(sample["version.protocolInUse.aboveNewest"], r#""computer""#);
        assert_eq!(sample["version.sideFor.2"], "none");
        assert_eq!(sample["version.appVersionSide.phoneOlder"], r#""phone""#);
        assert_eq!(sample["version.appVersionSide.twoParts"], "error");
        assert_eq!(sample["requestId.longest"], "true");
        assert_eq!(sample["requestId.tooLong"], "false");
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

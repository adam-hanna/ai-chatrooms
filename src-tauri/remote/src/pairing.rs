//! Pairing (`docs/design-phone.md`, section 8.1): the text of the QR code,
//! the frames on [`crate::wire::PAIR_ALPN`], the six digits and the clean-up
//! of a phone name.
//!
//! The six digits are never in the QR code. Both sides compute them from the
//! keys that the connection proved, after the connection. A person who saw
//! the QR code thus cannot know them.
//!
//! The steps on `aichatrooms/pair/1`, one frame each, with at most
//! [`crate::wire::PAIR_FRAME_MAX`] bytes:
//!
//! 0. The phone connects with the pairing key ([`pairing_key_seed`]). It is
//!    the one key that is not in the list and that the filter of the computer
//!    accepts while the code is alive (section 8.5).
//! 1. The phone sends [`PairFromPhone::Hello`] with the secret, its name and
//!    the public key of its lasting device key.
//! 2. The computer compares the secret in constant time ([`secret_matches`]),
//!    and refuses a device key that is the pairing key or its own key
//!    ([`device_key_is_allowed`]).
//!    Each try, right or wrong, ends the code. A wrong try gets
//!    [`PairFromComputer::Refused`]. A right try gets
//!    [`PairFromComputer::Challenge`] with 16 random bytes, and both sides
//!    show [`six_digits`].
//! 3. The computer asks the user in a panel of the OS. "Allow" gives
//!    [`PairFromComputer::Paired`], else [`PairFromComputer::Declined`].

use std::fmt;
use std::time::Duration;

use hkdf::Hkdf;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::hex::{self, HexError};
use crate::view::UpdateSide;

/// The scheme of the pairing text.
pub const SCHEME: &str = "aichatrooms-pair";

/// The version of the pairing text.
pub const TEXT_VERSION: &str = "1";

/// The domain of the six digits. A change changes each code.
pub const CODE_DOMAIN: &[u8] = b"aichatrooms-pair-code/1";

/// The longest phone name, in characters, after the clean-up.
pub const NAME_MAX: usize = 40;

/// A pairing code is good for this long, and for one try.
pub const CODE_LIFE: Duration = Duration::from_secs(5 * 60);

/// A new entry of a phone with no first connection ends after this time
/// (section 8.3).
pub const UNCONFIRMED_LIFE: Duration = Duration::from_secs(10 * 60);

/// At most this many paired phones (section 8.3).
pub const MAX_PHONES: usize = 8;

/// The bytes of a pairing secret.
pub const SECRET_BYTES: usize = 32;

/// The bytes of the random value of the computer for the six digits.
pub const NONCE_BYTES: usize = 16;

/// The bytes of the public key of a device (its endpoint ID).
pub const KEY_BYTES: usize = 32;

/// The info of the HKDF that makes the pairing key (sections 8.1 and 8.5).
pub const PAIR_KEY_INFO: &[u8] = b"aichatrooms-pair-key/1";

/// The salt of the HKDF that makes the pairing key: none. RFC 5869 then uses
/// 32 zero bytes. The secret is already 32 random bytes.
pub const PAIR_KEY_SALT: Option<&[u8]> = None;

/// The length of the output of the HKDF: the 32 bytes of the secret key of an
/// Ed25519 key (its seed).
pub const PAIR_KEY_SEED_BYTES: usize = 32;

// ---------------------------------------------------------------------------
// The text of the QR code

/// What the QR code holds: where to dial, and the one-time secret.
///
/// `aichatrooms-pair:1?id=<key hex>&s=<secret hex>&r=<relay URL>&n=<name>`,
/// with `r` and `n` left out when there is nothing to say. `Debug` does not
/// show the secret.
#[derive(Clone, PartialEq, Eq)]
pub struct PairingText {
    /// The public key of the computer.
    pub computer: [u8; KEY_BYTES],
    /// The pairing secret.
    pub secret: [u8; SECRET_BYTES],
    /// The relay of the computer, an `https` URL, as a hint for the dial.
    pub relay: Option<String>,
    /// The name of the computer as a person reads it.
    pub computer_name: Option<String>,
}

impl fmt::Debug for PairingText {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PairingText")
            .field("computer", &short_key(&self.computer))
            .field("relay", &self.relay)
            .field("computer_name", &self.computer_name)
            .finish_non_exhaustive()
    }
}

/// Why a pairing text was refused. It never holds the secret.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PairingTextError {
    /// The text does not start with `aichatrooms-pair:`.
    WrongScheme,
    /// The text has another version than [`TEXT_VERSION`].
    WrongVersion,
    /// A field that must be there is not.
    Missing(&'static str),
    /// A field is there two times, or its value is wrong.
    Malformed(&'static str),
}

impl fmt::Display for PairingTextError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::WrongScheme => write!(f, "this is not a pairing code of AI Chatrooms"),
            Self::WrongVersion => write!(
                f,
                "this pairing code has another version; update the phone app"
            ),
            Self::Missing(field) => write!(f, "the pairing code has no field {field:?}"),
            Self::Malformed(field) => write!(f, "the field {field:?} of the pairing code is wrong"),
        }
    }
}

impl std::error::Error for PairingTextError {}

impl PairingText {
    /// The text of the QR code.
    pub fn to_text(&self) -> String {
        let mut out = format!(
            "{SCHEME}:{TEXT_VERSION}?id={}&s={}",
            hex::encode(&self.computer),
            hex::encode(&self.secret)
        );
        if let Some(relay) = &self.relay {
            out.push_str("&r=");
            out.push_str(&percent_encode(relay));
        }
        if let Some(name) = &self.computer_name {
            out.push_str("&n=");
            out.push_str(&percent_encode(name));
        }
        out
    }

    /// Reads a pairing text, from the camera or typed. White space at the
    /// start and at the end is ignored, and so is a field that this build
    /// does not know. A text that is nearly right is refused: a guess could
    /// dial a device that nobody chose.
    ///
    /// # Errors
    ///
    /// Returns a [`PairingTextError`] with the field that is wrong.
    pub fn parse(text: &str) -> Result<Self, PairingTextError> {
        let rest = text
            .trim()
            .strip_prefix(SCHEME)
            .and_then(|rest| rest.strip_prefix(':'))
            .ok_or(PairingTextError::WrongScheme)?;
        let (version, query) = rest.split_once('?').unwrap_or((rest, ""));
        if version != TEXT_VERSION {
            return Err(PairingTextError::WrongVersion);
        }
        let (mut id, mut secret, mut relay, mut name) = (None, None, None, None);
        for pair in query.split('&').filter(|pair| !pair.is_empty()) {
            let (key, raw) = pair.split_once('=').unwrap_or((pair, ""));
            let (field, slot) = match key {
                "id" => ("id", &mut id),
                "s" => ("s", &mut secret),
                "r" => ("r", &mut relay),
                "n" => ("n", &mut name),
                _ => continue,
            };
            if slot.is_some() {
                return Err(PairingTextError::Malformed(field));
            }
            *slot = Some(percent_decode(raw).ok_or(PairingTextError::Malformed(field))?);
        }
        let id = id.ok_or(PairingTextError::Missing("id"))?;
        let computer = hex::decode(&id).map_err(|_| PairingTextError::Malformed("id"))?;
        let secret = secret.ok_or(PairingTextError::Missing("s"))?;
        let secret = hex::decode(&secret).map_err(|_| PairingTextError::Malformed("s"))?;
        if let Some(url) = &relay
            && !is_https_url(url)
        {
            return Err(PairingTextError::Malformed("r"));
        }
        Ok(Self {
            computer,
            secret,
            relay,
            computer_name: name.and_then(|name| clean_name(&name)),
        })
    }
}

/// An `https` URL with a host: a name (letters, digits, `-` and `.`, that
/// starts with a letter or a digit) or an IPv6 address in brackets, then an
/// optional port of 1 to 65535. No user part (`@`), no white space and no
/// control character.
fn is_https_url(url: &str) -> bool {
    if url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return false;
    }
    let Some(rest) = url.strip_prefix("https://") else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let (host_ok, port) = if let Some(inner) = authority.strip_prefix('[') {
        match inner.split_once(']') {
            Some((address, after)) => (
                address.parse::<std::net::Ipv6Addr>().is_ok()
                    && (after.is_empty() || after.starts_with(':')),
                after.strip_prefix(':'),
            ),
            None => (false, None),
        }
    } else {
        let (host, port) = match authority.split_once(':') {
            Some((host, port)) => (host, Some(port)),
            None => (authority, None),
        };
        (
            host.starts_with(|c: char| c.is_ascii_alphanumeric())
                && host
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.'),
            port,
        )
    };
    let port_ok = port.is_none_or(|port| {
        port.chars().all(|c| c.is_ascii_digit()) && port.parse::<u16>().is_ok_and(|port| port > 0)
    });
    host_ok && port_ok
}

/// Percent-encodes each byte outside the unreserved set of RFC 3986.
fn percent_encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// Decodes `%XX` escapes. `None` for a cut or wrong escape, or bytes that
/// are not UTF-8.
fn percent_decode(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while let Some(&byte) = bytes.get(i) {
        if byte == b'%' {
            let pair = text.get(i + 1..i + 3)?;
            let [decoded] = hex::decode::<1>(pair).ok()?;
            out.push(decoded);
            i += 3;
        } else {
            out.push(byte);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

// ---------------------------------------------------------------------------
// The frames on `aichatrooms/pair/1`

/// The frame of the phone. The ID of the phone is never in it: it is the key
/// that the connection proved.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum PairFromPhone {
    Hello {
        /// The secret of the QR code, as hex.
        secret: String,
        /// The name of the phone. The computer cleans it ([`clean_name`]).
        phone_name: String,
        /// The hex of the public key of the lasting device key of the phone.
        /// The pairing session proves only the pairing key: the first
        /// connection on `aichatrooms/remote/1` proves this key (section 8.3).
        device_key: String,
        /// [`crate::wire::PROTOCOL`] of the phone.
        protocol: u32,
        /// The app version of the phone (section 7.5).
        app_version: String,
    },
}

impl fmt::Debug for PairFromPhone {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Hello {
                protocol,
                app_version,
                ..
            } => f
                .debug_struct("Hello")
                .field("protocol", protocol)
                .field("app_version", app_version)
                .finish_non_exhaustive(),
        }
    }
}

/// A frame of the computer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum PairFromComputer {
    /// The secret is right. `nonce` is the hex of [`NONCE_BYTES`] random
    /// bytes for [`six_digits`].
    Challenge { nonce: String },
    /// The user chose "Allow". The phone writes the computer to its list.
    Paired { computer_name: String },
    /// The user chose "Do not allow", or closed the panel.
    Declined,
    /// The computer refused the try.
    Refused { reason: PairRefusal },
}

/// Why the computer refused a try.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum PairRefusal {
    /// The secret is wrong. The code is ended.
    WrongCode,
    /// Another device used this code. The phone says: "Another device used
    /// this code. Choose 'Do not allow' at the computer."
    CodeUsed,
    /// No code is alive: it ended, or the user cancelled it.
    NoCode,
    /// The versions do not fit (section 7.5).
    Version { side: UpdateSide },
    /// The computer has [`MAX_PHONES`] phones.
    TooManyPhones,
    /// The device key is not 32 bytes of hex, or it is the pairing key or the
    /// key of the computer ([`device_key_is_allowed`]). The code is ended.
    BadDeviceKey,
}

/// `true` when the hex text is the secret. The compare of the bytes takes
/// the same time for each value, so the time of an answer tells nothing
/// about the secret.
pub fn secret_matches(expected: &[u8; SECRET_BYTES], given_hex: &str) -> bool {
    let Ok(given) = hex::decode::<SECRET_BYTES>(given_hex) else {
        return false;
    };
    let difference = expected
        .iter()
        .zip(given.iter())
        .fold(0u8, |acc, (a, b)| acc | (a ^ b));
    std::hint::black_box(difference) == 0
}

/// A new random secret or nonce.
///
/// # Errors
///
/// Returns the error of the random source of the OS.
pub fn random_bytes<const N: usize>() -> Result<[u8; N], getrandom::Error> {
    let mut bytes = [0u8; N];
    getrandom::fill(&mut bytes)?;
    Ok(bytes)
}

/// Reads the hex of a nonce.
///
/// # Errors
///
/// Returns a [`HexError`] when the text is not [`NONCE_BYTES`] bytes of hex.
pub fn read_nonce(text: &str) -> Result<[u8; NONCE_BYTES], HexError> {
    hex::decode(text)
}

// ---------------------------------------------------------------------------
// The pairing key (sections 8.1 and 8.5)

/// The 32 bytes of the secret key of the pairing key. The later issues make
/// the Ed25519 key of `iroh` from them. `Debug` does not show them.
#[derive(Clone, PartialEq, Eq)]
pub struct PairingKeySeed([u8; PAIR_KEY_SEED_BYTES]);

impl PairingKeySeed {
    /// The bytes of the seed. Give them only to the constructor of the key.
    pub fn bytes(&self) -> &[u8; PAIR_KEY_SEED_BYTES] {
        &self.0
    }
}

impl fmt::Debug for PairingKeySeed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("PairingKeySeed(..)")
    }
}

/// The HKDF refused the length of the output. It cannot occur with 32 bytes;
/// the type exists so that the code has no `expect`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PairingKeyError;

impl fmt::Display for PairingKeyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the pairing key could not be derived")
    }
}

impl std::error::Error for PairingKeyError {}

/// The seed of the pairing key: HKDF-SHA256 (RFC 5869) of the 32 bytes of
/// the secret, decoded from the QR text, with no salt ([`PAIR_KEY_SALT`]) and
/// the info [`PAIR_KEY_INFO`], 32 bytes (section 8.1). The caller makes the
/// key with `iroh::SecretKey::from_bytes(seed.bytes())`; this crate has no
/// `iroh`. The type of `secret` takes only 32 bytes, and
/// [`PairingText::parse`] refuses a secret of another length, so a short
/// secret never feeds the derivation.
/// The computer and the phone both derive it. The phone connects for
/// `aichatrooms/pair/1` with this key, and the filter of the computer accepts
/// it while the code is alive (section 8.5).
///
/// # Errors
///
/// [`PairingKeyError`] when the HKDF refuses the length (it never does).
pub fn pairing_key_seed(secret: &[u8; SECRET_BYTES]) -> Result<PairingKeySeed, PairingKeyError> {
    let mut seed = [0u8; PAIR_KEY_SEED_BYTES];
    Hkdf::<Sha256>::new(PAIR_KEY_SALT, secret)
        .expand(PAIR_KEY_INFO, &mut seed)
        .map_err(|_| PairingKeyError)?;
    Ok(PairingKeySeed(seed))
}

/// The computer: `true` when the device key that the phone sent in its
/// `Hello` can go into the list. The key of the pairing session and the key
/// of the computer itself are refused, so that a phone entry never holds a
/// key that each holder of the QR code, or the computer, can prove.
/// `pairing_key` is the public key of [`pairing_key_seed`].
pub fn device_key_is_allowed(
    device_key: &[u8; KEY_BYTES],
    pairing_key: &[u8; KEY_BYTES],
    computer: &[u8; KEY_BYTES],
) -> bool {
    device_key != pairing_key && device_key != computer
}

/// Reads the hex of the device key of a `Hello`.
///
/// # Errors
///
/// Returns a [`HexError`] when the text is not [`KEY_BYTES`] bytes of hex.
pub fn read_device_key(text: &str) -> Result<[u8; KEY_BYTES], HexError> {
    hex::decode(text)
}

// ---------------------------------------------------------------------------
// The six digits and the names

/// The six digits that both screens show:
/// `SHA-256(CODE_DOMAIN | computer | phone | nonce)`, the first 8 bytes as a
/// big-endian number, mod 1 000 000, with leading zeros.
pub fn six_digits(
    computer: &[u8; KEY_BYTES],
    phone: &[u8; KEY_BYTES],
    nonce: &[u8; NONCE_BYTES],
) -> String {
    let mut hash = Sha256::new();
    hash.update(CODE_DOMAIN);
    hash.update(computer);
    hash.update(phone);
    hash.update(nonce);
    let digest = hash.finalize();
    let mut first = [0u8; 8];
    for (slot, byte) in first.iter_mut().zip(digest.iter()) {
        *slot = *byte;
    }
    format!("{:06}", u64::from_be_bytes(first) % 1_000_000)
}

/// The first 8 hex characters of a key: the form for the UI, the log and
/// `RemovePhone` (section 10).
pub fn short_key(key: &[u8; KEY_BYTES]) -> String {
    hex::encode(key.get(..4).unwrap_or_default())
}

/// A character of the Unicode class Cf (format). The ranges are those of
/// Unicode 17.0. Each mark that changes the direction of text is in it.
fn is_format(c: char) -> bool {
    matches!(
        u32::from(c),
        0xAD | 0x600..=0x605
            | 0x61C
            | 0x6DD
            | 0x70F
            | 0x890..=0x891
            | 0x8E2
            | 0x180E
            | 0x200B..=0x200F
            | 0x202A..=0x202E
            | 0x2060..=0x2064
            | 0x2066..=0x206F
            | 0xFEFF
            | 0xFFF9..=0xFFFB
            | 0x110BD
            | 0x110CD
            | 0x13430..=0x1343F
            | 0x1BCA0..=0x1BCA3
            | 0x1D173..=0x1D17A
            | 0xE0001
            | 0xE0020..=0xE007F
    )
}

/// A name as the panel and the lists show it (section 8.1): no control
/// character, no format character (Unicode classes Cc and Cf, also each mark
/// that changes the direction of text), no line or paragraph separator, no
/// white space at the start or at the end, and at most [`NAME_MAX`]
/// characters. `None` when nothing is left.
pub fn clean_name(raw: &str) -> Option<String> {
    let kept: String = raw
        .chars()
        .filter(|&c| !c.is_control() && !is_format(c) && c != '\u{2028}' && c != '\u{2029}')
        .collect();
    let cut: String = kept.trim().chars().take(NAME_MAX).collect();
    let name = cut.trim_end();
    (!name.is_empty()).then(|| name.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::{PAIR_FRAME_MAX, decode, encode};
    use serde_json::json;

    fn text() -> PairingText {
        PairingText {
            computer: [7; KEY_BYTES],
            secret: [0xab; SECRET_BYTES],
            relay: None,
            computer_name: None,
        }
    }

    #[test]
    fn the_six_digits_are_fixed_by_a_test_value() {
        // The phone and the computer check the same value. Compute it again:
        // python3 -c "import hashlib; d=bytes(range(80)); h=hashlib.sha256(b'aichatrooms-pair-code/1'+d).digest(); print('%06d' % (int.from_bytes(h[:8],'big') % 10**6))"
        // (computer = bytes 0..32, phone = 32..64, nonce = 64..80).
        let computer: [u8; 32] = std::array::from_fn(|i| u8::try_from(i).unwrap());
        let phone: [u8; 32] = std::array::from_fn(|i| u8::try_from(32 + i).unwrap());
        let nonce: [u8; 16] = std::array::from_fn(|i| u8::try_from(64 + i).unwrap());
        assert_eq!(six_digits(&computer, &phone, &nonce), "169718");
    }

    #[test]
    fn another_phone_or_another_nonce_gets_other_digits() {
        let nonce = [3; NONCE_BYTES];
        let owner = six_digits(&[1; 32], &[2; 32], &nonce);
        assert_eq!(owner.len(), 6);
        assert!(owner.chars().all(|c| c.is_ascii_digit()));
        assert_ne!(owner, six_digits(&[1; 32], &[9; 32], &nonce));
        assert_ne!(owner, six_digits(&[1; 32], &[2; 32], &[4; NONCE_BYTES]));
    }

    #[test]
    fn the_pairing_text_is_fixed_and_round_trips() {
        let bare = text();
        assert_eq!(
            bare.to_text(),
            format!(
                "aichatrooms-pair:1?id={}&s={}",
                "07".repeat(32),
                "ab".repeat(32)
            )
        );
        assert_eq!(PairingText::parse(&bare.to_text()), Ok(bare.clone()));

        let full = PairingText {
            relay: Some("https://relay.example/x?y=1".into()),
            computer_name: Some("Ada's Mac & co = é中".into()),
            ..bare
        };
        let written = full.to_text();
        assert!(
            !written.contains(' ') && !written.contains('é'),
            "{written}"
        );
        assert!(
            written.contains("&r=https%3A%2F%2Frelay.example"),
            "{written}"
        );
        assert_eq!(PairingText::parse(&written), Ok(full.clone()));
        assert_eq!(PairingText::parse(&format!("  {written}\n")), Ok(full));
    }

    #[test]
    fn debug_of_the_pairing_text_hides_the_secret() {
        let shown = format!("{:?}", text());
        assert!(!shown.contains(&"ab".repeat(4)), "{shown}");
        assert!(shown.contains("07070707"), "{shown}");
    }

    #[test]
    fn each_wrong_pairing_text_is_refused_with_its_field() {
        let id = "07".repeat(32);
        let s = "ab".repeat(32);
        let cases = [
            (
                format!("other-pair:1?id={id}&s={s}"),
                PairingTextError::WrongScheme,
            ),
            (
                format!("aichatrooms-pair:2?id={id}&s={s}"),
                PairingTextError::WrongVersion,
            ),
            (
                format!("aichatrooms-pair:1?s={s}"),
                PairingTextError::Missing("id"),
            ),
            (
                format!("aichatrooms-pair:1?id={id}"),
                PairingTextError::Missing("s"),
            ),
            (
                format!("aichatrooms-pair:1?id=xyz&s={s}"),
                PairingTextError::Malformed("id"),
            ),
            // A secret that is not exactly 32 bytes never feeds the pairing
            // key (section 8.1, step 3): 2 bytes, 31 bytes, 33 bytes.
            (
                format!("aichatrooms-pair:1?id={id}&s=abcd"),
                PairingTextError::Malformed("s"),
            ),
            (
                format!("aichatrooms-pair:1?id={id}&s={}", "ab".repeat(31)),
                PairingTextError::Malformed("s"),
            ),
            (
                format!("aichatrooms-pair:1?id={id}&s={}", "ab".repeat(33)),
                PairingTextError::Malformed("s"),
            ),
            (
                format!("aichatrooms-pair:1?id={id}&id={id}&s={s}"),
                PairingTextError::Malformed("id"),
            ),
            (
                format!("aichatrooms-pair:1?id={id}&s={s}&n=%E"),
                PairingTextError::Malformed("n"),
            ),
            (
                format!("aichatrooms-pair:1?id={id}&s={s}&n=%FF"),
                PairingTextError::Malformed("n"),
            ),
            (
                format!("aichatrooms-pair:1?id={id}&s={s}&r=http%3A%2F%2Fx"),
                PairingTextError::Malformed("r"),
            ),
            (
                format!("aichatrooms-pair:1?id={id}&s={s}&r=https%3A%2F%2F"),
                PairingTextError::Malformed("r"),
            ),
        ];
        for (written, expected) in cases {
            let error = PairingText::parse(&written).unwrap_err();
            assert_eq!(error, expected, "{written}");
            assert!(!error.to_string().contains(&s), "{error}");
        }
        // A field that this build does not know is ignored.
        let later = format!("{}&later=1", text().to_text());
        assert_eq!(PairingText::parse(&later), Ok(text()));
        // A name with nothing left after the clean-up is no name.
        let empty = format!("{}&n=%E2%80%AE%0A", text().to_text());
        assert_eq!(PairingText::parse(&empty).unwrap().computer_name, None);
    }

    #[test]
    fn a_phone_name_is_cleaned_and_cut() {
        assert_eq!(clean_name("  Pixel\u{7} 9\n "), Some("Pixel 9".into()));
        // Direction marks, a zero-width space, a byte order mark, a soft
        // hyphen and the separators of lines and paragraphs.
        assert_eq!(
            clean_name("\u{202E}evil\u{2066}\u{200B}\u{FEFF}\u{AD}name\u{2028}\u{2029}"),
            Some("evilname".into())
        );
        assert_eq!(clean_name("tag\u{E0041}\u{E007F}s"), Some("tags".into()));
        let long = "中".repeat(100);
        assert_eq!(
            clean_name(&long).map(|name| name.chars().count()),
            Some(NAME_MAX)
        );
        // White space at the place of the cut does not stay at the end.
        let spaced = format!("{} x", "a".repeat(NAME_MAX - 1));
        assert_eq!(clean_name(&spaced), Some("a".repeat(NAME_MAX - 1)));
        for empty in ["", "   ", "\n\t", "\u{0}\u{1b}", "\u{200F}\u{2029}"] {
            assert_eq!(clean_name(empty), None, "{empty:?}");
        }
    }

    #[test]
    fn a_relay_url_needs_https_and_a_host() {
        for good in [
            "https://relay.example",
            "https://relay.example:443/path?q=1",
            "https://10.0.0.1/",
            "https://[::1]:8443",
            "https://relay.example:65535",
            "https://a-b.example#x",
        ] {
            assert!(is_https_url(good), "{good}");
        }
        for bad in [
            "http://relay.example",
            "https://",
            "https://?x",
            "https://@",
            "https://user@relay.example",
            "https://-relay.example",
            "https://.example",
            "https:///path",
            "https://relay.example:44x",
            "https://[]",
            "https://[::1",
            "https://[::1]x",
            "https://[:]",
            "https://[1:2:3]",
            "https://relay.example:",
            "https://relay.example:0",
            "https://relay.example:65536",
            "https://relay.example:+443",
            "https://[::1]:",
            "https://relay example",
        ] {
            assert!(!is_https_url(bad), "{bad}");
        }
    }

    #[test]
    fn the_pairing_key_has_its_fixed_test_values() {
        // HKDF-SHA256 with no salt, the info "aichatrooms-pair-key/1" and 32
        // bytes of output (RFC 5869). The first value is the test vector of
        // docs/design-phone.md, section 8.1; its Ed25519 public key is
        // 5f8ca3678e97347c43e9182e2f80c02e7562f3d67718a27347d4da0f9a3c8776
        // (issues 1.1 and 1.2 test it with `iroh::SecretKey::from_bytes`).
        // The second value was computed with an independent HKDF.
        let mut counting = [0u8; SECRET_BYTES];
        for (i, byte) in counting.iter_mut().enumerate() {
            *byte = u8::try_from(i).unwrap();
        }
        assert_eq!(
            hex::encode(pairing_key_seed(&counting).unwrap().bytes()),
            "1c477c982cb6387710881f721e73f4021490ad253416d429a672127fe38edba5"
        );
        assert_eq!(
            hex::encode(pairing_key_seed(&[0xff; SECRET_BYTES]).unwrap().bytes()),
            "6a1127508c156cc412a98956aef4e3f6c10b49529a969db630e83a466026946a"
        );
        let seed = pairing_key_seed(&counting).unwrap();
        assert_eq!(seed, pairing_key_seed(&counting).unwrap());
        assert_eq!(format!("{seed:?}"), "PairingKeySeed(..)");
    }

    #[test]
    fn a_device_key_that_is_the_pairing_key_or_the_computer_is_refused() {
        let (device, pairing, computer) = ([1u8; KEY_BYTES], [2u8; KEY_BYTES], [3u8; KEY_BYTES]);
        assert!(device_key_is_allowed(&device, &pairing, &computer));
        assert!(!device_key_is_allowed(&pairing, &pairing, &computer));
        assert!(!device_key_is_allowed(&computer, &pairing, &computer));
        assert_eq!(read_device_key(&"01".repeat(32)), Ok(device));
        assert!(read_device_key("01").is_err());
        assert_eq!(
            serde_json::to_value(PairFromComputer::Refused {
                reason: PairRefusal::BadDeviceKey
            })
            .unwrap(),
            json!({ "type": "refused", "reason": { "kind": "badDeviceKey" } })
        );
    }

    #[test]
    fn the_secret_compare_accepts_only_the_secret() {
        let secret = [0x5a; SECRET_BYTES];
        assert!(secret_matches(&secret, &"5a".repeat(32)));
        assert!(secret_matches(&secret, &"5A".repeat(32)));
        assert!(!secret_matches(&secret, &format!("{}5b", "5a".repeat(31))));
        assert!(!secret_matches(&secret, "5a"));
        assert!(!secret_matches(&secret, ""));
    }

    #[test]
    fn the_pairing_frames_have_the_wire_shape_and_hide_the_secret() {
        let hello = PairFromPhone::Hello {
            secret: "ab".repeat(32),
            phone_name: "Pixel".into(),
            device_key: "cd".repeat(32),
            protocol: 1,
            app_version: "0.2.0".into(),
        };
        assert_eq!(
            serde_json::to_value(&hello).unwrap(),
            json!({ "type": "hello", "secret": "ab".repeat(32), "phoneName": "Pixel",
                    "deviceKey": "cd".repeat(32), "protocol": 1, "appVersion": "0.2.0" })
        );
        assert!(!format!("{hello:?}").contains("abab"), "{hello:?}");
        let framed = encode(&hello, PAIR_FRAME_MAX).unwrap();
        assert_eq!(decode::<PairFromPhone>(&framed, PAIR_FRAME_MAX), Ok(hello));

        assert_eq!(
            serde_json::to_value(PairFromComputer::Refused {
                reason: PairRefusal::Version {
                    side: UpdateSide::Phone
                }
            })
            .unwrap(),
            json!({ "type": "refused", "reason": { "kind": "version", "side": "phone" } })
        );
        assert_eq!(
            serde_json::to_value(PairFromComputer::Paired {
                computer_name: "Desk".into()
            })
            .unwrap(),
            json!({ "type": "paired", "computerName": "Desk" })
        );
        let nonce = random_bytes::<NONCE_BYTES>().unwrap();
        assert_eq!(read_nonce(&hex::encode(&nonce)), Ok(nonce));
        assert_eq!(short_key(&[0xab; KEY_BYTES]), "abababab");
    }
}

//! Lowercase hex for keys, secrets, nonces and hashes.
//!
//! A dozen lines, so no crate: the phone app carries each dependency of this
//! crate too.

use std::fmt;

/// Why a hex text was refused. It holds counts and a position, never the
/// text: the text can be a secret.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HexError {
    /// The text has another length than `2 * bytes`.
    Length { expected: usize, found: usize },
    /// The character at this position is not a hex digit.
    NotHex { at: usize },
}

impl fmt::Display for HexError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Length { expected, found } => {
                write!(f, "expected {expected} hex digits, found {found}")
            }
            Self::NotHex { at } => write!(f, "the character at position {at} is not a hex digit"),
        }
    }
}

impl std::error::Error for HexError {}

/// The bytes as lowercase hex.
pub fn encode(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(char::from(DIGITS[usize::from(byte >> 4)]));
        out.push(char::from(DIGITS[usize::from(byte & 0xf)]));
    }
    out
}

/// Exactly `N` bytes from hex. Upper case digits are accepted too.
///
/// # Errors
///
/// Returns a [`HexError`] for a wrong length or a character that is not a
/// hex digit.
pub fn decode<const N: usize>(text: &str) -> Result<[u8; N], HexError> {
    let bytes = text.as_bytes();
    if bytes.len() != N * 2 {
        return Err(HexError::Length {
            expected: N * 2,
            found: bytes.len(),
        });
    }
    let nibble = |at: usize| -> Result<u8, HexError> {
        match bytes.get(at) {
            Some(c @ b'0'..=b'9') => Ok(c - b'0'),
            Some(c @ b'a'..=b'f') => Ok(c - b'a' + 10),
            Some(c @ b'A'..=b'F') => Ok(c - b'A' + 10),
            _ => Err(HexError::NotHex { at }),
        }
    };
    let mut out = [0u8; N];
    for (i, slot) in out.iter_mut().enumerate() {
        *slot = (nibble(2 * i)? << 4) | nibble(2 * i + 1)?;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_round_trips() {
        let bytes: [u8; 4] = [0x00, 0x9f, 0xab, 0xff];
        assert_eq!(encode(&bytes), "009fabff");
        assert_eq!(decode::<4>("009fabff"), Ok(bytes));
        assert_eq!(decode::<4>("009FABFF"), Ok(bytes));
    }

    #[test]
    fn a_bad_hex_text_names_the_place_and_never_the_text() {
        assert_eq!(
            decode::<2>("abc"),
            Err(HexError::Length {
                expected: 4,
                found: 3
            })
        );
        assert_eq!(decode::<2>("abzz"), Err(HexError::NotHex { at: 2 }));
        assert!(!HexError::NotHex { at: 2 }.to_string().contains("zz"));
    }
}

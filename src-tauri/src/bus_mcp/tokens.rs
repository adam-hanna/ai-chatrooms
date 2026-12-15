//! `TokenTable`: the member tokens of the bus (`docs/design.md`, section 5.1;
//! PRD 9 and 12).
//!
//! A token is 32 random bytes from the OS as 64 hex characters. The table
//! keeps only the SHA-256 hash of each token, in memory. It never keeps the
//! token text or the URL. A lookup hashes the token from the request and
//! compares the hash with each hash of the table in constant time.
//!
//! Each member has at most one token. A new token for a member revokes its
//! earlier token.

use std::collections::HashMap;
use std::fmt;
use std::net::SocketAddr;
use std::sync::{Mutex, MutexGuard, PoisonError};

use sha2::{Digest, Sha256};

use super::MemberRef;
use crate::drivers::BusUrl;
use crate::model::MemberId;

/// The number of random bytes in a token.
pub const TOKEN_BYTES: usize = 32;

/// The length of a token in the URL: two hex characters for each byte.
pub const TOKEN_TEXT_LEN: usize = 2 * TOKEN_BYTES;

/// The path of the bus before the token.
pub const PATH_PREFIX: &str = "/mcp/";

/// The SHA-256 hash of the token text.
type TokenHash = [u8; 32];

/// The text that replaces a member token in a stored text.
pub const TOKEN_MARK: &str = "<token>";

/// Issue #361 (PRD 12, F18 of the review): replaces the token after each
/// [`PATH_PREFIX`] (also the JSON form `\/mcp\/`) in `text` with
/// [`TOKEN_MARK`]. The supervisor applies it to each transcript row before
/// the store gets it, so that a token that an agent prints reaches no row
/// and no export. A second run gives the same text.
pub fn redact_token_paths(text: &str) -> String {
    if !text.contains("mcp") {
        return text.to_owned();
    }
    redact_after(&redact_after(text, PATH_PREFIX), "\\/mcp\\/")
}

/// [`redact_token_paths`] on each text of `value`, also on the names of
/// object members.
pub fn redact_token_paths_in(value: &mut serde_json::Value) {
    use serde_json::Value;
    match value {
        Value::String(text) => {
            if text.contains("mcp") {
                *text = redact_token_paths(text);
            }
        }
        Value::Array(items) => items.iter_mut().for_each(redact_token_paths_in),
        Value::Object(members) => {
            if members.keys().any(|name| name.contains("mcp")) {
                let old = std::mem::take(members);
                for (name, item) in old {
                    members.insert(redact_token_paths(&name), item);
                }
            }
            members.values_mut().for_each(redact_token_paths_in);
        }
        Value::Null | Value::Bool(_) | Value::Number(_) => {}
    }
}

fn redact_after(text: &str, mark: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find(mark) {
        let after = start + mark.len();
        out.push_str(&rest[..after]);
        let mut tail = &rest[after..];
        // A text that is redacted already keeps its mark one time.
        if let Some(stripped) = tail.strip_prefix(TOKEN_MARK) {
            out.push_str(TOKEN_MARK);
            tail = stripped;
        }
        let token_len = tail
            .find(|c: char| {
                !(c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '~' | '%'))
            })
            .unwrap_or(tail.len());
        if token_len > 0 && !out.ends_with(TOKEN_MARK) {
            out.push_str(TOKEN_MARK);
        }
        rest = &tail[token_len..];
    }
    out.push_str(rest);
    out
}

/// The hash and the member of one token.
struct Entry {
    hash: TokenHash,
    member: MemberRef,
}

/// The tokens of the members, as hashes, in memory only.
pub struct TokenTable {
    /// `http://127.0.0.1:<port>/mcp/`. A URL is this text and the token.
    base: String,
    /// One entry for each member that has a token.
    entries: Mutex<HashMap<MemberId, Entry>>,
}

impl fmt::Debug for TokenTable {
    /// Shows the count of tokens only. No hash and no token.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TokenTable")
            .field("tokens", &self.len())
            .finish_non_exhaustive()
    }
}

impl TokenTable {
    /// An empty table for the server at `addr`.
    pub fn new(addr: SocketAddr) -> Self {
        Self {
            base: format!("http://{addr}{PATH_PREFIX}"),
            entries: Mutex::new(HashMap::new()),
        }
    }

    fn entries(&self) -> MutexGuard<'_, HashMap<MemberId, Entry>> {
        // A panic while the lock is held cannot leave a half-written entry:
        // each change is one `insert`, `remove` or `clear`.
        self.entries.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Makes a new token for the member, keeps its hash, and returns the URL
    /// with the token. The earlier token of the member is revoked.
    ///
    /// # Errors
    ///
    /// Returns the error of the OS random source. Then the earlier token of
    /// the member is revoked also, and the member has no token.
    pub fn issue(&self, member: &MemberRef) -> Result<BusUrl, getrandom::Error> {
        self.issue_with(member, getrandom::fill)
    }

    /// [`TokenTable::issue`] with a given random source. Tests give a source
    /// that fails.
    fn issue_with(
        &self,
        member: &MemberRef,
        fill: impl FnOnce(&mut [u8]) -> Result<(), getrandom::Error>,
    ) -> Result<BusUrl, getrandom::Error> {
        let mut bytes = [0_u8; TOKEN_BYTES];
        if let Err(error) = fill(&mut bytes) {
            self.revoke(&member.member);
            return Err(error);
        }
        let token = to_hex(&bytes);
        let entry = Entry {
            hash: hash(&token),
            member: member.clone(),
        };
        self.entries().insert(member.member.clone(), entry);
        Ok(BusUrl::new(format!("{}{token}", self.base)))
    }

    /// The member of a token. `None` for a token that is unknown, revoked or
    /// not in the token format.
    pub fn resolve(&self, token: &str) -> Option<MemberRef> {
        if !is_token_text(token) {
            return None;
        }
        let hash = hash(token);
        let mut found = None;
        // Compare with each entry, also after a match, so that the time does
        // not depend on the position of the entry.
        for entry in self.entries().values() {
            if hashes_equal(&entry.hash, &hash) {
                found = Some(entry.member.clone());
            }
        }
        found
    }

    /// The member of a URL that this table issued. `None` for any other URL.
    pub fn resolve_url(&self, url: &BusUrl) -> Option<MemberRef> {
        url.expose()
            .strip_prefix(&self.base)
            .and_then(|token| self.resolve(token))
    }

    /// Revokes the token of the member. No effect when it has none.
    pub fn revoke(&self, member: &MemberId) {
        self.entries().remove(member);
    }

    /// Revokes each token.
    pub fn clear(&self) {
        self.entries().clear();
    }

    /// The count of valid tokens.
    pub fn len(&self) -> usize {
        self.entries().len()
    }

    /// `true` when no token is valid.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// `true` for 64 lowercase hex characters, the form that [`TokenTable::issue`]
/// makes.
fn is_token_text(token: &str) -> bool {
    token.len() == TOKEN_TEXT_LEN
        && token
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn hash(token: &str) -> TokenHash {
    Sha256::digest(token.as_bytes()).into()
}

/// Compares two hashes in a time that does not depend on their content.
fn hashes_equal(a: &TokenHash, b: &TokenHash) -> bool {
    let difference = a
        .iter()
        .zip(b.iter())
        .fold(0_u8, |difference, (x, y)| difference | (x ^ y));
    std::hint::black_box(difference) == 0
}

fn to_hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut text = String::with_capacity(2 * bytes.len());
    for byte in bytes {
        text.push(char::from(DIGITS[usize::from(byte >> 4)]));
        text.push(char::from(DIGITS[usize::from(byte & 0x0f)]));
    }
    text
}

#[cfg(test)]
mod tests {
    use std::net::{Ipv4Addr, SocketAddr};

    use super::*;
    use crate::model::RoomId;

    fn table() -> TokenTable {
        TokenTable::new(SocketAddr::from((Ipv4Addr::LOCALHOST, 4100)))
    }

    /// Issue #361: each form of a token path is redacted, and a second run
    /// changes nothing.
    #[test]
    fn redact_token_paths_removes_each_token_and_keeps_the_rest() {
        let token = "ab".repeat(TOKEN_BYTES);
        let cases = [
            (
                format!("http://127.0.0.1:4100/mcp/{token}"),
                "http://127.0.0.1:4100/mcp/<token>".to_owned(),
            ),
            (
                format!("a /mcp/{token}, b \"/mcp/x-1\" c"),
                "a /mcp/<token>, b \"/mcp/<token>\" c".to_owned(),
            ),
            (
                format!("{{\"u\":\"http:\\/\\/h\\/mcp\\/{token}\"}}"),
                "{\"u\":\"http:\\/\\/h\\/mcp\\/<token>\"}".to_owned(),
            ),
            (format!("/mcp/{token}?x=1"), "/mcp/<token>?x=1".to_owned()),
            ("/mcp/ and /mcp".to_owned(), "/mcp/ and /mcp".to_owned()),
            ("no path".to_owned(), "no path".to_owned()),
            ("é/mcp/é".to_owned(), "é/mcp/é".to_owned()),
        ];
        for (text, expected) in cases {
            let once = redact_token_paths(&text);
            assert_eq!(once, expected, "{text}");
            assert_eq!(redact_token_paths(&once), once);
        }
        let mut value = serde_json::json!({
            "text": format!("url /mcp/{token}"),
            "list": [format!("/mcp/{token}"), 1, null],
            format!("/mcp/{token}"): {"inner": format!("x/mcp/{token}")},
        });
        redact_token_paths_in(&mut value);
        let text = value.to_string();
        assert!(!text.contains(&token), "{text}");
        assert_eq!(text.matches("/mcp/<token>").count(), 4, "{text}");
    }

    fn member(id: &str) -> MemberRef {
        MemberRef {
            member: MemberId::from(id),
            room: RoomId::from("room-1"),
        }
    }

    /// The token of a URL that the table issued.
    fn token(url: &BusUrl) -> String {
        url.expose()
            .strip_prefix("http://127.0.0.1:4100/mcp/")
            .unwrap()
            .to_owned()
    }

    #[test]
    fn a_token_resolves_to_its_member_and_has_the_url_form() {
        let table = table();
        let url = table.issue(&member("a")).unwrap();
        let token = token(&url);
        assert_eq!(token.len(), 64);
        assert!(is_token_text(&token), "{token}");
        assert_eq!(table.resolve(&token), Some(member("a")));
        assert_eq!(table.resolve_url(&url), Some(member("a")));
        assert_eq!(table.len(), 1);
    }

    #[test]
    fn a_second_issue_revokes_the_first_token() {
        let table = table();
        let first = token(&table.issue(&member("a")).unwrap());
        let second = token(&table.issue(&member("a")).unwrap());
        assert_ne!(first, second);
        assert_eq!(table.resolve(&first), None);
        assert_eq!(table.resolve(&second), Some(member("a")));
        assert_eq!(table.len(), 1);
    }

    #[test]
    fn revoke_and_clear_remove_tokens() {
        let table = table();
        let a = token(&table.issue(&member("a")).unwrap());
        let b = token(&table.issue(&member("b")).unwrap());
        table.revoke(&MemberId::from("a"));
        assert_eq!(table.resolve(&a), None);
        assert_eq!(table.resolve(&b), Some(member("b")));
        // A revoke of a member with no token does nothing.
        table.revoke(&MemberId::from("a"));
        table.revoke(&MemberId::from("nobody"));
        assert_eq!(table.len(), 1);
        table.clear();
        assert_eq!(table.resolve(&b), None);
        assert!(table.is_empty());
    }

    #[test]
    fn tokens_differ_for_each_issue_and_each_member() {
        let table = table();
        let mut tokens: Vec<String> = (0..50)
            .map(|n| token(&table.issue(&member(&format!("m{n}"))).unwrap()))
            .collect();
        tokens.sort();
        tokens.dedup();
        assert_eq!(tokens.len(), 50);
    }

    #[test]
    fn a_token_in_another_form_does_not_resolve() {
        let table = table();
        let token = token(&table.issue(&member("a")).unwrap());
        for other in [
            String::new(),
            token.to_uppercase(),
            format!("{token}0"),
            token[1..].to_owned(),
            format!("{}/", &token[..63]),
            format!("{token}?x=1"),
        ] {
            assert_eq!(table.resolve(&other), None, "{other}");
        }
        let foreign = BusUrl::new(format!("http://127.0.0.1:9999/mcp/{token}"));
        assert_eq!(table.resolve_url(&foreign), None);
    }

    #[test]
    fn the_table_holds_no_token_text() {
        let table = table();
        let first = table.issue(&member("a")).unwrap();
        let second = table.issue(&member("b")).unwrap();
        let debug = format!("{table:?} {table:#?}");
        assert!(debug.contains("TokenTable { tokens: 2, .. }"), "{debug}");
        for url in [&first, &second] {
            let token = token(url);
            assert!(!debug.contains(&token), "{debug}");
            assert!(!debug.contains(&token[..16]), "{debug}");
            // The entries keep the hash only.
            let entries = table.entries();
            for entry in entries.values() {
                assert_ne!(entry.hash.as_slice(), token.as_bytes());
                assert_ne!(to_hex(&entry.hash), token);
            }
        }
    }

    #[test]
    fn a_random_source_that_fails_gives_an_error_and_revokes_the_old_token() {
        let table = table();
        let old = token(&table.issue(&member("a")).unwrap());
        let other = token(&table.issue(&member("b")).unwrap());
        let error = table
            .issue_with(&member("a"), |_| Err(getrandom::Error::UNSUPPORTED))
            .unwrap_err();
        assert_eq!(error, getrandom::Error::UNSUPPORTED);
        assert_eq!(table.resolve(&old), None, "the old token is revoked");
        assert_eq!(table.resolve(&other), Some(member("b")));
        assert_eq!(table.len(), 1);
    }

    #[test]
    fn hashes_equal_compares_each_byte() {
        let a = hash("a");
        let mut b = a;
        assert!(hashes_equal(&a, &b));
        for index in [0, 15, 31] {
            b = a;
            b[index] ^= 1;
            assert!(!hashes_equal(&a, &b));
        }
    }

    #[test]
    fn to_hex_writes_two_lowercase_digits_for_each_byte() {
        assert_eq!(to_hex(&[0x00, 0x0f, 0xa5, 0xff]), "000fa5ff");
    }
}

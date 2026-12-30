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
//!
//! #431 (`docs/design-agent-identity.md`, sections 7.2 and 9.3): each token
//! has its own bind slot ([`BusPeer`]). The entry keeps an `Arc` of it, and
//! the [`BusUrl`] of the token carries the same slot to the driver. A revoke
//! drops the slot with the token, and a new token gets a new, empty slot.
//! The peer check of the bus (`server.rs`, issue #563) reads the slot.

use std::collections::HashMap;
use std::fmt;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use sha2::{Digest, Sha256};

use super::MemberRef;
use crate::drivers::{BusPeer, BusUrl};
use crate::model::MemberId;

/// The number of random bytes in a token.
pub const TOKEN_BYTES: usize = 32;

/// The length of a token in the URL: two hex characters for each byte.
pub const TOKEN_TEXT_LEN: usize = 2 * TOKEN_BYTES;

/// The path of the bus before the token.
pub const PATH_PREFIX: &str = "/mcp/";

/// The SHA-256 hash of the token text.
type TokenHash = [u8; 32];

/// The text that replaces a member token in a text that the app logs,
/// stores or shows. Both drivers and the supervisor use it.
pub const TOKEN_MARK: &str = "<token>";

/// The longest run of token characters (lowercase hex) that
/// [`TokenTable::redact`] checks for a token inside it. A token can stand
/// next to a few hex characters, for example after a percent escape
/// (`%2f`). A longer run (for example a hex dump) is not checked.
const MAX_CHECKED_RUN: usize = TOKEN_TEXT_LEN + 8;

/// Issue #361 (PRD 12, F18 of the review): replaces each member token that
/// follows [`PATH_PREFIX`] (also the JSON form `\/mcp\/`) in `text` with
/// [`TOKEN_MARK`]. Only a part in the exact token format counts: the
/// [`TOKEN_TEXT_LEN`] lowercase hex characters that [`TokenTable::issue`]
/// makes, with no further hex character after them. A normal path such as
/// `src/mcp/server.rs` or `https://example.com/mcp/docs` does not change. A
/// second run gives the same text.
///
/// The drivers use this rule: they have no token table. The supervisor uses
/// [`TokenTable::redact`] through `BusEndpoints::redact`, which also finds
/// a live token with no path before it.
pub fn redact_token_paths(text: &str) -> String {
    if !text.contains("mcp") {
        return text.to_owned();
    }
    redact_after(&redact_after(text, PATH_PREFIX), "\\/mcp\\/")
}

/// `redact` on each text of `value`, also on the names of object members.
pub fn redact_json_texts(value: &mut serde_json::Value, redact: &dyn Fn(&str) -> String) {
    use serde_json::Value;
    match value {
        Value::String(text) => {
            let redacted = redact(text);
            if redacted != *text {
                *text = redacted;
            }
        }
        Value::Array(items) => {
            for item in items {
                redact_json_texts(item, redact);
            }
        }
        Value::Object(members) => {
            if members.keys().any(|name| redact(name) != *name) {
                let old = std::mem::take(members);
                for (name, item) in old {
                    members.insert(redact(&name), item);
                }
            }
            for item in members.values_mut() {
                redact_json_texts(item, redact);
            }
        }
        Value::Null | Value::Bool(_) | Value::Number(_) => {}
    }
}

/// Issue #361: the length of the end of `text` that can still become a
/// member token or a token path when more text comes: a start of
/// [`PATH_PREFIX`] (`/`, `/m`, `/mc`, `/mcp`), a token path with a part of
/// a token (`/mcp/0f1e`), or a run of token characters that is not the end
/// of a word (`done` ends in `e`, but after `n`). 0 when no such end. The
/// supervisor keeps this end of a live text back for one more join time, so
/// that a token that the deltas cut in parts is whole when it is redacted.
pub fn open_token_end(text: &str) -> usize {
    let run = text
        .bytes()
        .rev()
        .take_while(|byte| is_token_byte(*byte))
        .count();
    let before = &text[..text.len() - run];
    if before.ends_with(PATH_PREFIX) {
        return run + PATH_PREFIX.len();
    }
    if run == 1 && before.ends_with("/m") && text.ends_with('c') {
        return 3;
    }
    if run == 0 {
        return ["/mcp", "/m", "/"]
            .iter()
            .find(|start| text.ends_with(*start))
            .map_or(0, |start| start.len());
    }
    let word_end = before
        .chars()
        .next_back()
        .is_some_and(|c| c.is_ascii_alphabetic() && !c.is_ascii_hexdigit());
    if word_end { 0 } else { run }
}

/// `true` for a byte of the token text.
fn is_token_byte(byte: u8) -> bool {
    byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)
}

fn redact_after(text: &str, mark: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find(mark) {
        let after = start + mark.len();
        out.push_str(&rest[..after]);
        let tail = &rest[after..];
        let run = tail.bytes().take_while(|byte| is_token_byte(*byte)).count();
        if run == TOKEN_TEXT_LEN {
            out.push_str(TOKEN_MARK);
            rest = &tail[run..];
        } else {
            rest = tail;
        }
    }
    out.push_str(rest);
    out
}

/// The hash, the member and the bind slot of one token.
struct Entry {
    hash: TokenHash,
    member: MemberRef,
    /// #431: the slot that the [`BusUrl`] of this token carries.
    peer: Arc<BusPeer>,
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
    /// with the token. The earlier token of the member is revoked. #431: the
    /// token gets a new, empty bind slot; the entry and the URL share it.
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
        let peer = Arc::new(BusPeer::default());
        let entry = Entry {
            hash: hash(&token),
            member: member.clone(),
            peer: Arc::clone(&peer),
        };
        self.entries().insert(member.member.clone(), entry);
        Ok(BusUrl::with_peer(format!("{}{token}", self.base), peer))
    }

    /// The member and the bind slot (#431) of a token. `None` for a token
    /// that is unknown, revoked or not in the token format.
    pub fn resolve(&self, token: &str) -> Option<(MemberRef, Arc<BusPeer>)> {
        if !is_token_text(token) {
            return None;
        }
        let hash = hash(token);
        let mut found = None;
        // Compare with each entry, also after a match, so that the time does
        // not depend on the position of the entry.
        for entry in self.entries().values() {
            if hashes_equal(&entry.hash, &hash) {
                found = Some((entry.member.clone(), Arc::clone(&entry.peer)));
            }
        }
        found
    }

    /// The member of a URL that this table issued. `None` for any other URL.
    pub fn resolve_url(&self, url: &BusUrl) -> Option<MemberRef> {
        url.expose()
            .strip_prefix(&self.base)
            .and_then(|token| self.resolve(token))
            .map(|(member, _)| member)
    }

    /// Issue #361 (PRD 12): `text` with each live token of this table
    /// replaced by [`TOKEN_MARK`], also a token with no path before it, and
    /// with each token path in the token format ([`redact_token_paths`]).
    /// A run of hex characters that is not a live token, for example a
    /// SHA-256 sum, does not change. A token inside a run of more than
    /// [`MAX_CHECKED_RUN`] hex characters is not found.
    pub fn redact(&self, text: &str) -> String {
        let text = redact_token_paths(text);
        let hashes: Vec<TokenHash> = self.entries().values().map(|entry| entry.hash).collect();
        if hashes.is_empty() || text.len() < TOKEN_TEXT_LEN {
            return text;
        }
        let bytes = text.as_bytes();
        let mut out = String::with_capacity(text.len());
        let mut copied = 0;
        let mut index = 0;
        while index < bytes.len() {
            if !is_token_byte(bytes[index]) {
                index += 1;
                continue;
            }
            let run_end = bytes[index..]
                .iter()
                .position(|byte| !is_token_byte(*byte))
                .map_or(bytes.len(), |length| index + length);
            let run = run_end - index;
            if (TOKEN_TEXT_LEN..=MAX_CHECKED_RUN).contains(&run) {
                let mut start = index;
                while start + TOKEN_TEXT_LEN <= run_end {
                    // The run is ASCII, so each index is a char boundary.
                    let window = &text[start..start + TOKEN_TEXT_LEN];
                    let hash = hash(window);
                    if hashes.iter().any(|known| hashes_equal(known, &hash)) {
                        out.push_str(&text[copied..start]);
                        out.push_str(TOKEN_MARK);
                        copied = start + TOKEN_TEXT_LEN;
                        start = copied;
                    } else {
                        start += 1;
                    }
                }
            }
            index = run_end;
        }
        out.push_str(&text[copied..]);
        out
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
    token.len() == TOKEN_TEXT_LEN && token.bytes().all(is_token_byte)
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

    /// Normal text with `/mcp/` in a path or a URL, which no redaction may
    /// change (review of PR #362, P1-1).
    const NORMAL_TEXTS: &[&str] = &[
        "read src/mcp/server.rs",
        "site-packages/mcp/server/fastmcp/server.py",
        "https://example.com/mcp/docs",
        "/mcp/x-1 and /mcp/ and /mcp",
        "é/mcp/é",
        "/mcp/abc123",
        "sha256 e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855  file",
    ];

    /// Issue #361: a token path in the token format is redacted, in each
    /// form, and a second run changes nothing. Normal paths do not change.
    #[test]
    fn redact_token_paths_removes_only_a_token_in_the_token_format() {
        let token = "ab".repeat(TOKEN_BYTES);
        assert!(is_token_text(&token));
        let cases = [
            (
                format!("http://127.0.0.1:4100/mcp/{token}"),
                "http://127.0.0.1:4100/mcp/<token>".to_owned(),
            ),
            (
                format!("a /mcp/{token}, b \"/mcp/{token}\" c"),
                "a /mcp/<token>, b \"/mcp/<token>\" c".to_owned(),
            ),
            (
                format!("{{\"u\":\"http:\\/\\/h\\/mcp\\/{token}\"}}"),
                "{\"u\":\"http:\\/\\/h\\/mcp\\/<token>\"}".to_owned(),
            ),
            (format!("/mcp/{token}?x=1"), "/mcp/<token>?x=1".to_owned()),
            (format!("/mcp/{token}/x"), "/mcp/<token>/x".to_owned()),
            // One more hex character: not the token format.
            (format!("/mcp/{token}a"), format!("/mcp/{token}a")),
            (
                format!("/mcp/{}", &token[1..]),
                format!("/mcp/{}", &token[1..]),
            ),
        ];
        for (text, expected) in cases {
            let once = redact_token_paths(&text);
            assert_eq!(once, expected, "{text}");
            assert_eq!(redact_token_paths(&once), once);
        }
        for text in NORMAL_TEXTS {
            assert_eq!(redact_token_paths(text), *text);
        }
        let mut value = serde_json::json!({
            "text": format!("url /mcp/{token}"),
            "list": [format!("/mcp/{token}"), 1, null, "src/mcp/server.rs"],
            format!("/mcp/{token}"): {"inner": format!("x/mcp/{token}")},
        });
        redact_json_texts(&mut value, &redact_token_paths);
        let text = value.to_string();
        assert!(!text.contains(&token), "{text}");
        assert_eq!(text.matches("/mcp/<token>").count(), 4, "{text}");
        assert!(text.contains("src/mcp/server.rs"), "{text}");
    }

    /// Issue #361: the end of a live text that can still become a token.
    #[test]
    fn open_token_end_keeps_only_a_possible_token_start() {
        let cases: &[(&str, usize)] = &[
            ("plain text.", 0),
            ("it is done", 0),
            // A word of hex letters waits one join time: harmless.
            ("the word fade", 4),
            ("url http://h/", 1),
            ("url http://h/m", 2),
            ("url http://h/mc", 3),
            ("url http://h/mcp", 4),
            ("url http://h/mcp/", 5),
            ("url http://h/mcp/c0ffee", 11),
            ("bare c0ffee", 6),
            ("bare 12", 2),
            ("c0ffee", 6),
        ];
        for (text, held) in cases {
            assert_eq!(open_token_end(text), *held, "{text}");
        }
    }

    /// Issue #361: the table finds each live token, also with no path
    /// before it and next to a percent escape, and only a live token: a
    /// revoked token, another hex run and normal text do not change.
    #[test]
    fn redact_finds_each_live_token_and_nothing_else() {
        let table = table();
        let live = table.issue(&member("m-1")).unwrap();
        let live = live.expose().strip_prefix(&table.base).unwrap().to_owned();
        let old_url = table.issue(&member("m-2")).unwrap();
        let old = old_url
            .expose()
            .strip_prefix(&table.base)
            .unwrap()
            .to_owned();
        table.revoke(&MemberId::from("m-2"));
        let text = format!(
            "bare {live}. encoded %2fmcp%2f{live} and %2Fmcp%2F{live}; json \"{live}\"; \
             dead {old}"
        );
        let redacted = table.redact(&text);
        assert!(!redacted.contains(&live), "{redacted}");
        assert_eq!(redacted.matches(TOKEN_MARK).count(), 4, "{redacted}");
        assert!(redacted.contains(&old), "{redacted}");
        // A dead token in a path in the token format is still removed.
        assert_eq!(table.redact(&format!("x /mcp/{old} y")), "x /mcp/<token> y");
        for text in NORMAL_TEXTS {
            assert_eq!(table.redact(text), *text);
        }
        // A token in a long hex run is not checked.
        let long = format!("{}{live}", "0".repeat(MAX_CHECKED_RUN));
        assert_eq!(table.redact(&long), long);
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
        assert_eq!(table.resolve(&token).map(|(m, _)| m), Some(member("a")));
        assert_eq!(table.resolve_url(&url), Some(member("a")));
        assert_eq!(table.len(), 1);
    }

    #[test]
    fn a_second_issue_revokes_the_first_token() {
        let table = table();
        let first = token(&table.issue(&member("a")).unwrap());
        let second = token(&table.issue(&member("a")).unwrap());
        assert_ne!(first, second);
        assert!(table.resolve(&first).is_none());
        assert_eq!(table.resolve(&second).map(|(m, _)| m), Some(member("a")));
        assert_eq!(table.len(), 1);
    }

    #[test]
    fn revoke_and_clear_remove_tokens() {
        let table = table();
        let a = token(&table.issue(&member("a")).unwrap());
        let b = token(&table.issue(&member("b")).unwrap());
        table.revoke(&MemberId::from("a"));
        assert!(table.resolve(&a).is_none());
        assert_eq!(table.resolve(&b).map(|(m, _)| m), Some(member("b")));
        // A revoke of a member with no token does nothing.
        table.revoke(&MemberId::from("a"));
        table.revoke(&MemberId::from("nobody"));
        assert_eq!(table.len(), 1);
        table.clear();
        assert!(table.resolve(&b).is_none());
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
            assert!(table.resolve(&other).is_none(), "{other}");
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
        assert!(table.resolve(&old).is_none(), "the old token is revoked");
        assert_eq!(table.resolve(&other).map(|(m, _)| m), Some(member("b")));
        assert_eq!(table.len(), 1);
    }

    /// #431: `issue` makes a slot, the entry and the URL share it, and
    /// `resolve` returns it with the member.
    #[test]
    fn issue_shares_a_new_slot_with_the_url_and_resolve_returns_it() {
        let table = table();
        let url = table.issue(&member("a")).unwrap();
        let (found, peer) = table.resolve(&token(&url)).unwrap();
        assert_eq!(found, member("a"));
        assert!(std::ptr::eq(&*peer, url.peer()), "one slot");
        assert!(
            peer.bound().is_none() && !peer.refused(),
            "a new slot is empty"
        );
        // The entry, the URL and `peer`.
        assert_eq!(Arc::strong_count(&peer), 3);
        url.peer().mark_refused();
        assert!(peer.refused(), "the bus sees the mark of the URL slot");
    }

    /// #431: a revoke drops the slot with the token.
    #[test]
    fn a_revoke_drops_the_slot() {
        let table = table();
        let url = table.issue(&member("a")).unwrap();
        let (_, peer) = table.resolve(&token(&url)).unwrap();
        assert_eq!(Arc::strong_count(&peer), 3);
        table.revoke(&MemberId::from("a"));
        assert_eq!(Arc::strong_count(&peer), 2, "the table holds no slot");
        let other = table.issue(&member("b")).unwrap();
        let (_, other_peer) = table.resolve(&token(&other)).unwrap();
        table.clear();
        assert_eq!(Arc::strong_count(&other_peer), 2, "a clear drops each slot");
    }

    /// #431: a new `issue` gives a new, empty slot, and the table drops the
    /// slot of the revoked token.
    #[test]
    fn a_new_issue_gives_a_new_empty_slot() {
        let table = table();
        let first = table.issue(&member("a")).unwrap();
        let (_, first_peer) = table.resolve(&token(&first)).unwrap();
        first.peer().mark_refused();
        let second = table.issue(&member("a")).unwrap();
        assert_eq!(Arc::strong_count(&first_peer), 2, "the old slot is dropped");
        let (_, second_peer) = table.resolve(&token(&second)).unwrap();
        assert!(!std::ptr::eq(first.peer(), second.peer()));
        assert!(std::ptr::eq(&*second_peer, second.peer()));
        assert!(second.peer().bound().is_none());
        assert!(
            !second.peer().refused(),
            "the mark of the old slot stays there"
        );
        assert!(first.peer().refused());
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

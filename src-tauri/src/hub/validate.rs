//! The checks of the hub: a `NewRoom`, and a `MessageDraft` against its room
//! and roster (PRD 7.1, PRD 9, PRD 11.6; `docs/design.md`, section 4.1,
//! step 1). Pure functions, except the check that the repository directory
//! exists.
//!
//! The hub actor (#64) is the only caller. Agents are not trusted: each text
//! of a draft can be hostile. A [`CheckedDraft`] exists only as the result of
//! [`validate_draft`], so that [`super::routing::route`] gets only a draft
//! that passed each check.

use std::collections::HashSet;
use std::path::Path;

use crate::model::{
    ALL_MEMBERS, HUMAN_MEMBER_NAME, MAX_BODY_BYTES, MAX_NAME_LEN, Member, MemberId, MemberKind,
    MessageDraft, MessageKind, NewRoom, Room, RoomId, RoomState, Seq,
};

use super::HubError;

/// The longest room name, in characters.
pub const MAX_ROOM_NAME_CHARS: usize = 80;

/// The longest member name that an error text repeats, in characters. A
/// longer name is cut, so that a hostile name cannot make a long error.
const MAX_ECHOED_NAME_CHARS: usize = 48;

/// A draft that passed each check of [`validate_draft`]. Only that function
/// makes one.
///
/// `to` holds the resolved members: in the order of the draft, with no
/// duplicate, without the sender, and with `all` expanded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckedDraft {
    room: RoomId,
    from: MemberId,
    from_kind: MemberKind,
    kind: MessageKind,
    body: String,
    reply_to: Option<Seq>,
    to: Vec<Addressee>,
}

/// One resolved member of the `to` of a [`CheckedDraft`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Addressee {
    pub(super) id: MemberId,
    pub(super) kind: MemberKind,
}

impl CheckedDraft {
    /// The room of the message.
    pub fn room(&self) -> &RoomId {
        &self.room
    }

    /// The sender. It comes from the sender member, never from the draft.
    pub fn from(&self) -> &MemberId {
        &self.from
    }

    /// The kind of the sender.
    pub fn from_kind(&self) -> MemberKind {
        self.from_kind
    }

    /// The kind of the message. A draft with no kind gives `message`.
    pub fn kind(&self) -> MessageKind {
        self.kind
    }

    /// The body, as the sender wrote it.
    pub fn body(&self) -> &str {
        &self.body
    }

    /// The `seq` of the message that this message answers.
    pub fn reply_to(&self) -> Option<Seq> {
        self.reply_to
    }

    /// The `to` of the message row: the named members, after the expansion
    /// of `all`, with no duplicate and without the sender. It can hold the
    /// human, who gets no delivery (see [`super::routing::route`]).
    pub fn to(&self) -> Vec<MemberId> {
        self.to.iter().map(|member| member.id.clone()).collect()
    }

    pub(super) fn addressees(&self) -> &[Addressee] {
        &self.to
    }

    pub(super) fn into_body(self) -> String {
        self.body
    }
}

/// Checks the spec of a new room (PRD 4 F1, PRD 11.6; `docs/design.md`,
/// section 4.1).
///
/// The rules:
///
/// - The room name is not empty, has no space at its start or end, has no
///   control character, and has at most [`MAX_ROOM_NAME_CHARS`] characters.
///   It is unique: the comparison ignores the case.
/// - The room has at least one agent.
/// - Each agent name matches `[a-z0-9-]{1,24}`, is unique in the room, and is
///   not `all` or `human`. Each agent has a provider.
/// - `repo_path` is an absolute path of a directory that exists. This is the
///   only check that reads the file system.
///
/// # Errors
///
/// [`HubError::InvalidRoom`] with a text that tells what to correct. The
/// first rule that fails gives the error.
pub fn validate_new_room(spec: &NewRoom, existing_room_names: &[String]) -> Result<(), HubError> {
    check_room_name(&spec.name, existing_room_names)?;
    if spec.agents.is_empty() {
        return Err(invalid_room("add at least one agent"));
    }
    let mut names = HashSet::with_capacity(spec.agents.len());
    for agent in &spec.agents {
        check_agent_name(&agent.name)?;
        if !names.insert(agent.name.as_str()) {
            return Err(invalid_room(format!(
                "two agents have the name \"{}\"; give each agent a different name",
                agent.name
            )));
        }
        if agent.provider.as_str().trim().is_empty() {
            return Err(invalid_room(format!(
                "the agent \"{}\" has no provider; select a provider",
                agent.name
            )));
        }
    }
    check_repo_path(&spec.repo_path)
}

/// Checks a draft from `sender` against its room and the roster of the room
/// (PRD 7.1, PRD 7.2 rule 1, PRD 9 `send`).
///
/// `roster` holds the members of the room. A member with `removed_at` is not
/// a member: its name is unknown. A member of another room is ignored.
///
/// The checks, in this order: the sender is an active member of the room; the
/// room is not closed (rule 1); an agent does not send the kind `system`; the
/// body has 1 to [`MAX_BODY_BYTES`] bytes, is not only white space, and has no
/// control character other than tab, line feed and carriage return; each name
/// of `to` is a member or `all`, and only the human sends to `all`; `reply_to`
/// is a `seq` of the room.
///
/// Each name of `to` loses one leading `@`. The match is exact: a name in
/// another case or with a look-alike character is unknown. The sender's own
/// name is ignored. A name two times gives one entry.
///
/// # Errors
///
/// - [`HubError::MemberNotFound`]: the sender is removed or is not in the
///   room.
/// - [`HubError::RoomClosed`]: rule 1.
/// - [`HubError::KindNotAllowed`]: an agent sent `system`.
/// - [`HubError::EmptyBody`], [`HubError::BodyTooLarge`],
///   [`HubError::InvalidArguments`] (a control character): the body.
/// - [`HubError::AllNotAllowed`], [`HubError::UnknownMember`]: a name of
///   `to`. The second lists the names of the members.
/// - [`HubError::UnknownReplyTo`]: `reply_to` is less than 1 or greater than
///   the last `seq` of the room.
pub fn validate_draft(
    draft: &MessageDraft,
    room: &Room,
    sender: &Member,
    roster: &[Member],
) -> Result<CheckedDraft, HubError> {
    if sender.room_id != room.id || sender.removed_at.is_some() {
        return Err(HubError::MemberNotFound(sender.id.clone()));
    }
    if room.state == RoomState::Closed {
        return Err(HubError::RoomClosed);
    }
    let kind = draft.kind.unwrap_or(MessageKind::Message);
    if kind == MessageKind::System && sender.kind != MemberKind::Human {
        return Err(HubError::KindNotAllowed(kind));
    }
    check_body(&draft.body)?;
    let to = resolve_names(&draft.to, room, sender, roster)?;
    if let Some(reply_to) = draft.reply_to {
        let last_seq = room.next_seq.saturating_sub(1);
        if reply_to < 1 || reply_to > last_seq {
            return Err(HubError::UnknownReplyTo(reply_to));
        }
    }
    Ok(CheckedDraft {
        room: room.id.clone(),
        from: sender.id.clone(),
        from_kind: sender.kind,
        kind,
        body: draft.body.clone(),
        reply_to: draft.reply_to,
        to,
    })
}

fn invalid_room(text: impl Into<String>) -> HubError {
    HubError::InvalidRoom(text.into())
}

fn check_room_name(name: &str, existing_room_names: &[String]) -> Result<(), HubError> {
    if name.trim().is_empty() {
        return Err(invalid_room("the room name is empty"));
    }
    if name.trim() != name {
        return Err(invalid_room(
            "the room name starts or ends with a space; remove the space",
        ));
    }
    if name.chars().any(char::is_control) {
        return Err(invalid_room(
            "the room name has a control character; remove it",
        ));
    }
    let chars = name.chars().count();
    if chars > MAX_ROOM_NAME_CHARS {
        return Err(invalid_room(format!(
            "the room name has {chars} characters; the limit is {MAX_ROOM_NAME_CHARS}"
        )));
    }
    let folded = name.to_lowercase();
    if existing_room_names
        .iter()
        .any(|existing| existing.trim().to_lowercase() == folded)
    {
        return Err(invalid_room(format!(
            "a room with the name {name:?} exists; use a different name"
        )));
    }
    Ok(())
}

/// True when `name` matches `[a-z0-9-]{1,24}`. Only ASCII passes, so that no
/// case or look-alike character can make two names that look the same.
fn is_valid_member_name(name: &str) -> bool {
    (1..=MAX_NAME_LEN).contains(&name.len())
        && name
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
}

fn check_agent_name(name: &str) -> Result<(), HubError> {
    if !is_valid_member_name(name) {
        return Err(invalid_room(format!(
            "the agent name \"{}\" is not valid; use 1 to {MAX_NAME_LEN} characters: \
             lowercase letters a to z, digits 0 to 9 and -",
            echo(name)
        )));
    }
    if name == ALL_MEMBERS || name == HUMAN_MEMBER_NAME {
        return Err(invalid_room(format!(
            "the agent name \"{name}\" is reserved; use a different name"
        )));
    }
    Ok(())
}

fn check_repo_path(repo_path: &str) -> Result<(), HubError> {
    let path = Path::new(repo_path);
    if repo_path.is_empty() || !path.is_absolute() {
        return Err(invalid_room(format!(
            "the repository path {repo_path:?} is not an absolute path"
        )));
    }
    match std::fs::metadata(path) {
        Ok(metadata) if metadata.is_dir() => Ok(()),
        Ok(_) => Err(invalid_room(format!(
            "the repository path {repo_path:?} is not a directory"
        ))),
        Err(_) => Err(invalid_room(format!(
            "the repository path {repo_path:?} does not exist or cannot be read"
        ))),
    }
}

fn check_body(body: &str) -> Result<(), HubError> {
    // Count bytes, not characters (PRD 7.1).
    if body.len() > MAX_BODY_BYTES {
        return Err(HubError::BodyTooLarge {
            bytes: body.len(),
            limit: MAX_BODY_BYTES,
        });
    }
    if body.trim().is_empty() {
        return Err(HubError::EmptyBody);
    }
    if let Some((at, control)) = body
        .char_indices()
        .find(|&(_, c)| c.is_control() && !matches!(c, '\t' | '\n' | '\r'))
    {
        return Err(HubError::InvalidArguments(format!(
            "the body has the control character U+{:04X} at byte {at}; remove it",
            u32::from(control)
        )));
    }
    Ok(())
}

/// Resolves the names of `to` to members of the room.
fn resolve_names(
    names: &[String],
    room: &Room,
    sender: &Member,
    roster: &[Member],
) -> Result<Vec<Addressee>, HubError> {
    let active: Vec<&Member> = roster
        .iter()
        .filter(|member| member.room_id == room.id && member.removed_at.is_none())
        .collect();
    let mut to: Vec<Addressee> = Vec::new();
    let mut add = |member: &Member| {
        if member.id != sender.id && !to.iter().any(|known| known.id == member.id) {
            to.push(Addressee {
                id: member.id.clone(),
                kind: member.kind,
            });
        }
    };
    for raw in names {
        let name = raw.strip_prefix('@').unwrap_or(raw);
        if name == ALL_MEMBERS {
            if sender.kind != MemberKind::Human {
                return Err(HubError::AllNotAllowed);
            }
            active
                .iter()
                .filter(|member| member.kind == MemberKind::Agent)
                .for_each(|member| add(member));
            continue;
        }
        match active.iter().find(|member| member.name == name) {
            Some(member) => add(member),
            None => {
                return Err(HubError::UnknownMember {
                    name: echo(name),
                    members: active.iter().map(|member| member.name.clone()).collect(),
                });
            }
        }
    }
    Ok(to)
}

/// A name from input, safe to repeat in an error text: control characters,
/// quotes and backslashes escaped, and at most [`MAX_ECHOED_NAME_CHARS`]
/// characters before the escape.
fn echo(name: &str) -> String {
    let mut chars = name.chars();
    let head: String = chars.by_ref().take(MAX_ECHOED_NAME_CHARS).collect();
    let mut text = head.escape_debug().to_string();
    if chars.next().is_some() {
        text.push_str("...");
    }
    text
}

#[cfg(test)]
pub(super) mod fixtures {
    //! Rows for the tests of `validate.rs` and `routing.rs`.

    use crate::model::{
        HUMAN_MEMBER_NAME, LaunchEnv, Member, MemberId, MemberKind, MemberState, MemberStatus,
        MessageDraft, MessageKind, PermissionPreset, ProviderId, Room, RoomId, RoomState, Seq,
    };

    pub const ROOM: &str = "room-1";

    /// A running room whose last `seq` is `last_seq`.
    pub fn room(last_seq: Seq) -> Room {
        Room {
            id: RoomId::from(ROOM),
            name: "billing".into(),
            brief: String::new(),
            repo_path: Some("/repo".into()),
            state: RoomState::Running,
            next_seq: last_seq + 1,
            created_at: 0,
        }
    }

    pub fn member(name: &str, kind: MemberKind) -> Member {
        let agent = kind != MemberKind::Human;
        Member {
            id: MemberId::from(format!("id-{name}")),
            room_id: RoomId::from(ROOM),
            name: name.into(),
            kind,
            role: if agent { "implementer" } else { "" }.into(),
            is_moderator: false,
            provider: agent.then(|| ProviderId::from("test-provider")),
            model: None,
            effort: None,
            prompt: String::new(),
            permission_preset: agent.then_some(PermissionPreset::FullAuto),
            launch_env: LaunchEnv::Native,
            cwd: agent.then(|| "/repo".into()),
            status: MemberStatus::new(MemberState::Idle),
            joined_seq: 0,
            removed_at: None,
        }
    }

    pub fn agent(name: &str) -> Member {
        member(name, MemberKind::Agent)
    }

    pub fn human() -> Member {
        member(HUMAN_MEMBER_NAME, MemberKind::Human)
    }

    /// The roster `impl`, `reviewer`, `tester`, `human`.
    pub fn roster() -> Vec<Member> {
        vec![agent("impl"), agent("reviewer"), agent("tester"), human()]
    }

    /// The member of `roster` with this name.
    pub fn named(roster: &[Member], name: &str) -> Member {
        roster
            .iter()
            .find(|member| member.name == name)
            .cloned()
            .unwrap()
    }

    pub fn id(name: &str) -> MemberId {
        MemberId::from(format!("id-{name}"))
    }

    pub fn draft(to: &[&str], body: &str) -> MessageDraft {
        MessageDraft {
            to: to.iter().map(|name| (*name).to_owned()).collect(),
            body: body.into(),
            kind: None,
            reply_to: None,
        }
    }

    pub fn draft_of_kind(to: &[&str], kind: MessageKind) -> MessageDraft {
        MessageDraft {
            kind: Some(kind),
            ..draft(to, "hello")
        }
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::fixtures::*;
    use super::*;
    use crate::model::{NewAgent, ProviderId};

    fn check(draft: &MessageDraft, sender: &str) -> Result<CheckedDraft, HubError> {
        let roster = roster();
        validate_draft(draft, &room(10), &named(&roster, sender), &roster)
    }

    fn check_err(draft: &MessageDraft, sender: &str) -> String {
        check(draft, sender).unwrap_err().to_string()
    }

    // ----- validate_draft -----

    #[test]
    fn rule_1_a_closed_room_rejects_the_send() {
        let roster = roster();
        let mut room = room(3);
        room.state = RoomState::Closed;
        for sender in ["impl", "human"] {
            let error = validate_draft(
                &draft(&["reviewer"], "done"),
                &room,
                &named(&roster, sender),
                &roster,
            )
            .unwrap_err();
            assert!(matches!(error, HubError::RoomClosed));
            assert_eq!(
                error.to_string(),
                "the room is closed; do not send more messages"
            );
        }
    }

    #[test]
    fn rule_1_a_closed_room_rejects_also_an_fyi() {
        let roster = roster();
        let mut room = room(3);
        room.state = RoomState::Closed;
        let error = validate_draft(
            &draft_of_kind(&[], MessageKind::Fyi),
            &room,
            &named(&roster, "impl"),
            &roster,
        )
        .unwrap_err();
        assert!(matches!(error, HubError::RoomClosed));
    }

    #[test]
    fn a_paused_room_accepts_the_send() {
        let roster = roster();
        let mut room = room(3);
        room.state = RoomState::Paused;
        let checked = validate_draft(
            &draft(&["reviewer"], "done"),
            &room,
            &named(&roster, "impl"),
            &roster,
        )
        .unwrap();
        assert_eq!(checked.to(), [id("reviewer")]);
    }

    #[test]
    fn reject_an_empty_body() {
        for body in ["", " ", "\n\t \r\n", "\u{3000}"] {
            let error = check(&draft(&["reviewer"], body), "impl").unwrap_err();
            assert!(matches!(error, HubError::EmptyBody), "{body:?}");
            assert_eq!(error.to_string(), "the body is empty");
        }
    }

    #[test]
    fn a_body_of_exactly_32768_bytes_passes() {
        let body = "a".repeat(MAX_BODY_BYTES);
        assert_eq!(body.len(), 32_768);
        let checked = check(&draft(&["reviewer"], &body), "impl").unwrap();
        assert_eq!(checked.body(), body);
    }

    #[test]
    fn reject_a_body_of_32769_bytes() {
        let body = "a".repeat(MAX_BODY_BYTES + 1);
        let error = check(&draft(&["reviewer"], &body), "impl").unwrap_err();
        assert!(matches!(
            error,
            HubError::BodyTooLarge {
                bytes: 32_769,
                limit: 32_768
            }
        ));
        assert_eq!(
            error.to_string(),
            "the body has 32769 bytes; the limit is 32768. Put the content in a file and send the path"
        );
    }

    #[test]
    fn a_body_of_multi_byte_characters_is_counted_in_bytes() {
        // "é" is 2 bytes and "€" is 3 bytes in UTF-8.
        let fits = "€".repeat(MAX_BODY_BYTES / 3) + "é";
        assert_eq!(fits.len(), 32_768);
        assert!(check(&draft(&["reviewer"], &fits), "impl").is_ok());

        // 10 923 characters, far below the limit in characters, but 32 769
        // bytes.
        let too_large = "€".repeat(MAX_BODY_BYTES / 3) + "éa";
        assert_eq!(too_large.chars().count(), 10_924);
        let error = check(&draft(&["reviewer"], &too_large), "impl").unwrap_err();
        assert!(matches!(
            error,
            HubError::BodyTooLarge {
                bytes: 32_769,
                limit: 32_768
            }
        ));
    }

    #[test]
    fn reject_a_body_with_a_control_character() {
        for (body, text) in [
            (
                "ok\u{0}",
                "invalid arguments: the body has the control character U+0000 at byte 2; remove it",
            ),
            (
                "\u{1b}[31mred",
                "invalid arguments: the body has the control character U+001B at byte 0; remove it",
            ),
            (
                "é\u{7f}",
                "invalid arguments: the body has the control character U+007F at byte 2; remove it",
            ),
            (
                "a\u{85}",
                "invalid arguments: the body has the control character U+0085 at byte 1; remove it",
            ),
        ] {
            let error = check(&draft(&["reviewer"], body), "impl").unwrap_err();
            assert!(matches!(error, HubError::InvalidArguments(_)), "{body:?}");
            assert_eq!(error.to_string(), text);
        }
    }

    #[test]
    fn a_body_with_tabs_and_line_ends_passes() {
        let body = "line 1\r\n\tline 2\n";
        assert_eq!(
            check(&draft(&["reviewer"], body), "impl").unwrap().body(),
            body
        );
    }

    #[test]
    fn reject_an_unknown_member_name_and_list_the_member_names() {
        let error = check(&draft(&["reviwer"], "hi"), "impl").unwrap_err();
        match &error {
            HubError::UnknownMember { name, members } => {
                assert_eq!(name, "reviwer");
                assert_eq!(members, &["impl", "reviewer", "tester", "human"]);
            }
            other => panic!("not UnknownMember: {other:?}"),
        }
        assert_eq!(
            error.to_string(),
            "unknown member \"reviwer\"; members are: impl, reviewer, tester, human"
        );
    }

    #[test]
    fn reject_a_name_in_another_case_or_with_a_look_alike_character() {
        // "і" is CYRILLIC SMALL LETTER BYELORUSSIAN-UKRAINIAN I, and the
        // last name has a ZERO WIDTH SPACE.
        for name in ["Impl", "IMPL", "\u{456}mpl", "impl\u{200b}", " impl", "ALL"] {
            let error = check(&draft(&[name], "hi"), "human").unwrap_err();
            assert!(
                matches!(error, HubError::UnknownMember { .. }),
                "{name:?}: {error:?}"
            );
        }
    }

    #[test]
    fn reject_only_one_leading_at_sign() {
        let error = check(&draft(&["@@impl"], "hi"), "human").unwrap_err();
        assert_eq!(
            error.to_string(),
            "unknown member \"@impl\"; members are: impl, reviewer, tester, human"
        );
    }

    #[test]
    fn an_unknown_name_is_escaped_and_cut_in_the_error() {
        let error = check(&draft(&["a\"b\nc"], "hi"), "impl").unwrap_err();
        assert_eq!(
            error.to_string(),
            "unknown member \"a\\\"b\\nc\"; members are: impl, reviewer, tester, human"
        );

        let long = "x".repeat(10_000);
        let HubError::UnknownMember { name, .. } =
            check(&draft(&[long.as_str()], "hi"), "impl").unwrap_err()
        else {
            panic!("not UnknownMember");
        };
        assert_eq!(name, format!("{}...", "x".repeat(MAX_ECHOED_NAME_CHARS)));
    }

    #[test]
    fn rule_3_a_removed_member_is_unknown() {
        let mut roster = roster();
        roster[1].removed_at = Some(5);
        let error = validate_draft(
            &draft(&["reviewer"], "hi"),
            &room(10),
            &named(&roster, "impl"),
            &roster,
        )
        .unwrap_err();
        assert_eq!(
            error.to_string(),
            "unknown member \"reviewer\"; members are: impl, tester, human"
        );
    }

    #[test]
    fn a_member_of_another_room_is_unknown() {
        let mut roster = roster();
        roster.push(Member {
            room_id: RoomId::from("room-2"),
            ..agent("stranger")
        });
        let error = validate_draft(
            &draft(&["stranger"], "hi"),
            &room(10),
            &named(&roster, "impl"),
            &roster,
        )
        .unwrap_err();
        assert!(matches!(error, HubError::UnknownMember { .. }));
    }

    #[test]
    fn reject_all_from_an_agent() {
        for to in [["all"], ["@all"]] {
            let error = check(&draft(&to, "hi"), "impl").unwrap_err();
            assert!(matches!(error, HubError::AllNotAllowed));
            assert_eq!(
                error.to_string(),
                "only the human can send to all; name the members"
            );
        }
    }

    #[test]
    fn reject_a_reply_to_greater_than_the_last_seq_of_the_room() {
        let mut d = draft(&["reviewer"], "hi");
        d.reply_to = Some(11);
        let error = check(&d, "impl").unwrap_err();
        assert!(matches!(error, HubError::UnknownReplyTo(11)));
        assert_eq!(
            error.to_string(),
            "reply_to 11 is not a message of this room"
        );
    }

    #[test]
    fn reject_a_reply_to_less_than_1() {
        for reply_to in [0, -1, Seq::MIN] {
            let mut d = draft(&["reviewer"], "hi");
            d.reply_to = Some(reply_to);
            let error = check(&d, "impl").unwrap_err();
            assert!(matches!(error, HubError::UnknownReplyTo(seq) if seq == reply_to));
        }
    }

    #[test]
    fn reject_any_reply_to_in_an_empty_room() {
        let roster = roster();
        let mut d = draft(&["reviewer"], "hi");
        d.reply_to = Some(1);
        let error = validate_draft(&d, &room(0), &named(&roster, "human"), &roster).unwrap_err();
        assert!(matches!(error, HubError::UnknownReplyTo(1)));
    }

    #[test]
    fn a_reply_to_the_last_seq_passes() {
        for reply_to in [1, 10] {
            let mut d = draft(&["reviewer"], "hi");
            d.reply_to = Some(reply_to);
            assert_eq!(check(&d, "impl").unwrap().reply_to(), Some(reply_to));
        }
    }

    #[test]
    fn reject_the_kind_system_from_an_agent() {
        let error = check(&draft_of_kind(&["reviewer"], MessageKind::System), "impl").unwrap_err();
        assert!(matches!(
            error,
            HubError::KindNotAllowed(MessageKind::System)
        ));
        assert_eq!(error.to_string(), "only the app can send the kind system");
    }

    #[test]
    fn each_other_kind_from_an_agent_passes() {
        for kind in MessageKind::ALL
            .iter()
            .copied()
            .filter(|kind| *kind != MessageKind::System)
        {
            assert_eq!(
                check(&draft_of_kind(&["reviewer"], kind), "impl")
                    .unwrap()
                    .kind(),
                kind
            );
        }
    }

    #[test]
    fn a_draft_with_no_kind_is_a_message() {
        assert_eq!(
            check(&draft(&["reviewer"], "hi"), "impl").unwrap().kind(),
            MessageKind::Message
        );
    }

    #[test]
    fn reject_a_removed_sender_or_a_sender_of_another_room() {
        let roster = roster();
        let mut removed = named(&roster, "impl");
        removed.removed_at = Some(1);
        let error =
            validate_draft(&draft(&["reviewer"], "hi"), &room(1), &removed, &roster).unwrap_err();
        assert!(matches!(error, HubError::MemberNotFound(ref id) if *id == removed.id));

        let stranger = Member {
            room_id: RoomId::from("room-2"),
            ..agent("impl")
        };
        let error =
            validate_draft(&draft(&["reviewer"], "hi"), &room(1), &stranger, &roster).unwrap_err();
        assert!(matches!(error, HubError::MemberNotFound(_)));
    }

    #[test]
    fn from_is_the_sender_member() {
        let checked = check(&draft(&["reviewer"], "hi"), "impl").unwrap();
        assert_eq!(checked.from(), &id("impl"));
        assert_eq!(checked.from_kind(), MemberKind::Agent);
        assert_eq!(checked.room(), &RoomId::from(ROOM));
    }

    #[test]
    fn the_checks_run_in_the_order_of_the_design() {
        // Closed room, kind, body, names, reply_to: the first failure wins.
        let roster = roster();
        let mut closed = room(1);
        closed.state = RoomState::Closed;
        let mut bad = draft_of_kind(&["nobody"], MessageKind::System);
        bad.body = String::new();
        bad.reply_to = Some(99);
        let impl_member = named(&roster, "impl");
        let run = |room: &Room, d: &MessageDraft| {
            validate_draft(d, room, &impl_member, &roster)
                .unwrap_err()
                .to_string()
        };
        assert_eq!(run(&closed, &bad), HubError::RoomClosed.to_string());
        assert_eq!(
            run(&room(1), &bad),
            HubError::KindNotAllowed(MessageKind::System).to_string()
        );
        bad.kind = None;
        assert_eq!(run(&room(1), &bad), HubError::EmptyBody.to_string());
        bad.body = "x".into();
        assert!(run(&room(1), &bad).starts_with("unknown member \"nobody\""));
        bad.to.clear();
        assert_eq!(
            run(&room(1), &bad),
            HubError::UnknownReplyTo(99).to_string()
        );
    }

    #[test]
    fn an_error_text_names_only_the_first_unknown_name() {
        assert!(
            check_err(&draft(&["impl", "x", "y"], "hi"), "human")
                .starts_with("unknown member \"x\"")
        );
    }

    // ----- validate_new_room -----

    fn new_agent(name: &str) -> NewAgent {
        NewAgent {
            name: name.into(),
            role: "implementer".into(),
            provider: ProviderId::from("test-provider"),
            model: None,
            effort: None,
            prompt: String::new(),
        }
    }

    fn spec(dir: &Path, names: &[&str]) -> NewRoom {
        NewRoom {
            name: "billing".into(),
            brief: "Refactor billing.".into(),
            repo_path: dir.to_string_lossy().into_owned(),
            agents: names.iter().map(|name| new_agent(name)).collect(),
        }
    }

    fn room_err(spec: &NewRoom, existing: &[&str]) -> String {
        let existing: Vec<String> = existing.iter().map(|name| (*name).to_owned()).collect();
        let error = validate_new_room(spec, &existing).unwrap_err();
        assert!(matches!(error, HubError::InvalidRoom(_)), "{error:?}");
        error.to_string()
    }

    #[test]
    fn a_valid_new_room_passes() {
        let dir = tempfile::tempdir().unwrap();
        let spec = spec(
            dir.path(),
            &["impl", "reviewer", "a", "0-9", &"z".repeat(24)],
        );
        validate_new_room(&spec, &["other".into()]).unwrap();
    }

    #[test]
    fn reject_an_empty_room_name() {
        let dir = tempfile::tempdir().unwrap();
        for name in ["", "   ", "\t"] {
            let mut spec = spec(dir.path(), &["impl"]);
            spec.name = name.into();
            assert_eq!(room_err(&spec, &[]), "the room name is empty");
        }
    }

    #[test]
    fn reject_a_room_name_that_is_not_unique() {
        let dir = tempfile::tempdir().unwrap();
        let spec = spec(dir.path(), &["impl"]);
        assert_eq!(
            room_err(&spec, &["other", "billing"]),
            "a room with the name \"billing\" exists; use a different name"
        );
        // The comparison ignores the case.
        assert!(room_err(&spec, &["Billing"]).starts_with("a room with the name"));
    }

    #[test]
    fn reject_a_room_name_with_a_space_at_an_end_or_a_control_character() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = spec(dir.path(), &["impl"]);
        s.name = " billing".into();
        assert_eq!(
            room_err(&s, &[]),
            "the room name starts or ends with a space; remove the space"
        );
        s.name = "bill\u{1b}ing".into();
        assert_eq!(
            room_err(&s, &[]),
            "the room name has a control character; remove it"
        );
    }

    #[test]
    fn reject_a_room_name_over_the_limit_in_characters() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = spec(dir.path(), &["impl"]);
        s.name = "é".repeat(MAX_ROOM_NAME_CHARS);
        validate_new_room(&s, &[]).unwrap();
        s.name.push('é');
        assert_eq!(
            room_err(&s, &[]),
            "the room name has 81 characters; the limit is 80"
        );
    }

    #[test]
    fn reject_a_room_with_no_agent() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            room_err(&spec(dir.path(), &[]), &[]),
            "add at least one agent"
        );
    }

    #[test]
    fn reject_an_agent_name_that_does_not_match_the_pattern() {
        let dir = tempfile::tempdir().unwrap();
        let too_long = "a".repeat(25);
        for name in [
            "",
            "Impl",
            "im pl",
            "im_pl",
            "@impl",
            "impl\n",
            "\u{456}mpl",
            "ｉｍｐｌ",
            "impl\u{200b}",
            too_long.as_str(),
        ] {
            let text = room_err(&spec(dir.path(), &[name]), &[]);
            assert!(
                text.ends_with(
                    "is not valid; use 1 to 24 characters: lowercase letters a to z, digits 0 to 9 and -"
                ),
                "{name:?}: {text}"
            );
        }
        assert_eq!(
            room_err(&spec(dir.path(), &["Impl"]), &[]),
            "the agent name \"Impl\" is not valid; use 1 to 24 characters: \
             lowercase letters a to z, digits 0 to 9 and -"
        );
        // A control character is escaped in the text.
        assert!(
            room_err(&spec(dir.path(), &["a\nb"]), &[]).starts_with("the agent name \"a\\nb\"")
        );
    }

    #[test]
    fn reject_the_reserved_agent_names() {
        let dir = tempfile::tempdir().unwrap();
        for name in [ALL_MEMBERS, HUMAN_MEMBER_NAME] {
            assert_eq!(
                room_err(&spec(dir.path(), &["impl", name]), &[]),
                format!("the agent name \"{name}\" is reserved; use a different name")
            );
        }
    }

    #[test]
    fn reject_two_agents_with_the_same_name() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            room_err(&spec(dir.path(), &["impl", "reviewer", "impl"]), &[]),
            "two agents have the name \"impl\"; give each agent a different name"
        );
    }

    #[test]
    fn reject_an_agent_with_no_provider() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = spec(dir.path(), &["impl"]);
        s.agents[0].provider = ProviderId::from(" ");
        assert_eq!(
            room_err(&s, &[]),
            "the agent \"impl\" has no provider; select a provider"
        );
    }

    #[test]
    fn reject_a_repo_path_that_is_not_absolute() {
        let dir = tempfile::tempdir().unwrap();
        for path in ["", "repo", "./repo", "../repo"] {
            let mut s = spec(dir.path(), &["impl"]);
            s.repo_path = path.into();
            assert_eq!(
                room_err(&s, &[]),
                format!("the repository path {path:?} is not an absolute path")
            );
        }
    }

    #[test]
    fn reject_a_repo_path_that_does_not_exist() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("missing");
        let s = spec(&missing, &["impl"]);
        assert_eq!(
            room_err(&s, &[]),
            format!(
                "the repository path {:?} does not exist or cannot be read",
                s.repo_path
            )
        );
    }

    #[test]
    fn reject_a_repo_path_that_is_a_file() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("file.txt");
        std::fs::write(&file, "x").unwrap();
        let s = spec(&file, &["impl"]);
        assert_eq!(
            room_err(&s, &[]),
            format!("the repository path {:?} is not a directory", s.repo_path)
        );
    }

    // ----- properties -----

    proptest! {
        #[test]
        fn each_name_of_the_pattern_is_valid(name in "[a-z0-9-]{1,24}") {
            prop_assert!(is_valid_member_name(&name));
        }

        #[test]
        fn a_name_with_a_character_out_of_the_pattern_is_not_valid(
            head in "[a-z0-9-]{0,10}",
            bad in any::<char>().prop_filter("out of the pattern", |c| {
                !(c.is_ascii_lowercase() || c.is_ascii_digit() || *c == '-')
            }),
            tail in "[a-z0-9-]{0,10}",
        ) {
            let name = format!("{head}{bad}{tail}");
            prop_assert!(!is_valid_member_name(&name));
        }

        #[test]
        fn a_body_passes_when_its_bytes_are_in_the_limit(
            body in "[a-zé€\u{1F600} \n]{0,40}".prop_map(|unit| unit.repeat(1 + 32_768 / 40)),
        ) {
            let result = check(&draft(&["reviewer"], &body), "impl");
            if body.len() > MAX_BODY_BYTES {
                let is_too_large = matches!(
                    result,
                    Err(HubError::BodyTooLarge { bytes, limit: MAX_BODY_BYTES }) if bytes == body.len()
                );
                prop_assert!(is_too_large);
            } else if body.trim().is_empty() {
                prop_assert!(matches!(result, Err(HubError::EmptyBody)));
            } else {
                let checked = result.unwrap();
                prop_assert_eq!(checked.body(), body.as_str());
            }
        }

        #[test]
        fn any_hostile_name_in_to_is_rejected_or_is_a_member(name in any::<String>()) {
            let roster = roster();
            match check(&draft(&[name.as_str()], "hi"), "human") {
                Ok(checked) => {
                    let bare = name.strip_prefix('@').unwrap_or(&name);
                    // Only an exact member name or `all` passes.
                    prop_assert!(
                        bare == ALL_MEMBERS
                            || roster.iter().any(|member| member.name == bare)
                    );
                    prop_assert!(checked.to().iter().all(|to| roster.iter().any(|m| m.id == *to)));
                }
                Err(HubError::UnknownMember { name: echoed, .. }) => {
                    prop_assert!(!echoed.chars().any(char::is_control));
                    // The longest escape of one character is `\u{10ffff}`.
                    prop_assert!(echoed.chars().count() <= 10 * MAX_ECHOED_NAME_CHARS + 3);
                }
                Err(other) => {
                    return Err(TestCaseError::fail(format!("unexpected error {other:?}")));
                }
            }
        }
    }
}

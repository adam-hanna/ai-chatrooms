//! The surface: the rule of each command and each event for a phone
//! (`docs/design-phone.md`, section 5).
//!
//! Each command of `src-tauri/src/command_list.rs` and each event of
//! `src-tauri/src/events.rs` has exactly one entry here. A new command or a
//! new event fails `src-tauri/tests/remote_surface.rs` until its author
//! writes its entry, so each one is a decision in a review.
//!
//! - [`Access`]: a phone can call the command, or only the computer can.
//! - [`Effect`]: a read, or a change. A change runs one time for each request
//!   ID (section 6.4), and it names the events that tell the other screens
//!   ([`CommandRule::tells`]), or says why no other screen needs one.
//! - [`Confirm`]: when the phone asks for the proof of the user first
//!   (section 16). The phone Rust and the computer both compute it from the
//!   arguments with the same function. Arguments that the rule cannot read
//!   count as risky.
//!
//! A command is a read when it changes no state of the app that a screen
//! shows, and a second run does no harm. A desktop-only command keeps the
//! same columns, so that the table is complete.
//!
//! Keep one entry for each command, in alphabetical order. The phone commands
//! are also in [`with_phone_commands!`], the one macro list from which the
//! bridge makes one arm for each phone command (test 4 of section 5.1).

use serde_json::Value;

// ---------------------------------------------------------------------------
// The types (section 5.1)

/// Who can call a command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    /// The phone and the computer.
    Phone,
    /// Only the window of the computer. The text says why, for the log and
    /// the test.
    DesktopOnly(&'static str),
}

/// What a command does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Effect {
    /// It changes no state of the app that a screen shows.
    Read,
    /// It changes state. From a phone it needs a request ID and runs one
    /// time for each ID.
    Change,
}

/// When the phone asks for Face ID, a fingerprint or the PIN first
/// (section 16.1).
#[derive(Clone, Copy, Debug)]
pub enum Confirm {
    Never,
    Always,
    /// When the function gives `true` for the arguments. It gives `true` for
    /// arguments that it cannot read.
    When(fn(&Value) -> bool),
}

impl Confirm {
    /// `true` when a call with these arguments needs a confirmation.
    pub fn needed(&self, args: &Value) -> bool {
        match self {
            Self::Never => false,
            Self::Always => true,
            Self::When(risky) => risky(args),
        }
    }
}

/// The rule of one command.
#[derive(Clone, Copy, Debug)]
pub struct CommandRule {
    /// The name in `command_list.rs`.
    pub name: &'static str,
    pub access: Access,
    pub effect: Effect,
    /// For a change: the events that tell the other screens. Empty only with
    /// `why_silent`.
    pub tells: &'static [&'static str],
    /// For a change with no event: why no other screen needs one.
    pub why_silent: Option<&'static str>,
    pub confirm: Confirm,
}

impl CommandRule {
    /// `true` when a phone can call the command.
    pub fn phone(&self) -> bool {
        matches!(self.access, Access::Phone)
    }
}

/// The rule of one event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EventRule {
    /// Each phone gets it.
    Forward,
    /// A phone gets it only for the room that it shows, while the app is in
    /// front and not locked (section 6.3).
    ForwardForOpenRoom,
    /// Only the window of the computer gets it. The text says why.
    DesktopOnly(&'static str),
}

/// The rule of a command, or `None` for a name with no entry.
pub fn command(name: &str) -> Option<&'static CommandRule> {
    COMMANDS.iter().find(|rule| rule.name == name)
}

/// The rule of an event, or `None` for a name with no entry.
pub fn event(name: &str) -> Option<EventRule> {
    EVENTS
        .iter()
        .find(|(event, _)| *event == name)
        .map(|(_, rule)| *rule)
}

/// `true` when a phone may call the command. A name with no entry is
/// refused. The bridge (issue 2.1) and the phone (issue 3.1) use this one
/// function, so that the default "refused" is in one place.
pub fn phone_may_call(name: &str) -> bool {
    command(name).is_some_and(CommandRule::phone)
}

/// `true` when a call with these arguments needs the proof of the user
/// (section 16.1). A name with no entry needs it.
pub fn needs_proof(name: &str, args: &Value) -> bool {
    command(name).is_none_or(|rule| rule.confirm.needed(args))
}

/// `true` when a phone gets the event. A name with no entry is not
/// forwarded. A `ForwardForOpenRoom` event also needs the open room
/// (section 6.3); the bridge checks that.
pub fn phone_may_get(name: &str) -> bool {
    matches!(
        event(name),
        Some(EventRule::Forward | EventRule::ForwardForOpenRoom)
    )
}

// ---------------------------------------------------------------------------
// The functions of `Confirm` (section 16.1)
//
// The argument names are those of the UI (camelCase), as in
// `src/core/commands.ts`. `tests/remote_surface.rs` checks each function
// against the JSON of the real Rust types, so a renamed field fails a test
// and does not make every call risky in silence.

/// A preset that is not Full auto. Each other value, and a missing value,
/// counts as Full auto.
fn is_full_auto(preset: Option<&Value>) -> bool {
    !matches!(
        preset.and_then(Value::as_str),
        Some("ask" | "edit_worktree")
    )
}

/// `true` unless the value is the JSON `false`.
fn not_false(value: Option<&Value>) -> bool {
    value.and_then(Value::as_bool) != Some(false)
}

/// `add_member`: the new agent has the preset Full auto.
pub fn add_member_is_risky(args: &Value) -> bool {
    is_full_auto(args.pointer("/member/agent/permissionPreset"))
}

/// `answer_approval`: the answer is "Always allow", with any choice of #499
/// (`{"kind": "always_allow", "choice": "<id>"}`). Each choice makes a rule
/// that lets the agent act with no question later, also the exact one, so
/// each one asks for a proof (section 16.2). Only "Allow once" and "Deny" do
/// not.
pub fn answer_approval_is_risky(args: &Value) -> bool {
    !matches!(
        args.pointer("/answer/kind").and_then(Value::as_str),
        Some("allow_once" | "deny")
    )
}

/// `create_room`: an agent of the room has the preset Full auto, or the room
/// switch "Full auto for every agent" (#500) is on. The moderator is always
/// on Ask.
pub fn create_room_is_risky(args: &Value) -> bool {
    // The room switch "Full auto for every agent" (#500). Absent means off,
    // as the serde default of `NewRoom.full_auto`.
    let switch = args.pointer("/spec/fullAuto");
    if !matches!(switch, None | Some(Value::Bool(false))) {
        return true;
    }
    match args.pointer("/spec/agents").and_then(Value::as_array) {
        Some(agents) => agents
            .iter()
            .any(|agent| is_full_auto(agent.get("permissionPreset"))),
        None => true,
    }
}

/// `edit_member`: the new settings have the preset Full auto.
pub fn edit_member_is_risky(args: &Value) -> bool {
    is_full_auto(args.pointer("/settings/permissionPreset"))
}

/// `set_agent_defaults`: the default preset is Full auto.
pub fn set_agent_defaults_is_risky(args: &Value) -> bool {
    is_full_auto(args.pointer("/defaults/permissionPreset"))
}

/// `set_api_key_fallback`: it turns the key on.
pub fn set_api_key_fallback_is_risky(args: &Value) -> bool {
    not_false(args.get("on"))
}

/// `set_provider_settings`: a key is on in the new settings. The phone does
/// not know the stored settings, so each save with a key on asks.
pub fn set_provider_settings_is_risky(args: &Value) -> bool {
    match args
        .pointer("/settings/apiKeyFallback")
        .and_then(Value::as_object)
    {
        Some(keys) => keys.values().any(|on| not_false(Some(on))),
        None => true,
    }
}

/// `set_repo_trust`: it sets "trusted".
pub fn set_repo_trust_is_risky(args: &Value) -> bool {
    not_false(args.get("trusted"))
}

/// `set_room_full_auto` (#500): it turns the room switch "Full auto for every
/// agent" on.
pub fn set_room_full_auto_is_risky(args: &Value) -> bool {
    not_false(args.get("on"))
}

// ---------------------------------------------------------------------------
// The entries (sections 5.2 to 5.4)

const APPROVAL_CHANGED: &str = "approval://changed";
const CORE_READY: &str = "core://ready";
const CORE_RESYNC: &str = "core://resync";
const DATA_CHANGED: &str = "data://changed";
const MEMBER_ACTIVITY: &str = "member://activity";
const MEMBER_CHANGED: &str = "member://changed";
const MESSAGE_APPENDED: &str = "message://appended";
const PROVIDERS_CHANGED: &str = "providers://changed";
const REMOTE_CHANGED: &str = "remote://changed";
const ROOM_CHANGED: &str = "room://changed";
const ROOM_DELETED: &str = "room://deleted";
const ROOM_EVENT: &str = "room://event";
const UPDATE_CHANGED: &str = "update://changed";

/// The reason of each command of remote access (section 5.4).
const REMOTE: &str = "a phone cannot let in another phone, turn remote access on or change its settings; it takes rights away only with the control frames of section 8.4";

/// The reason of each command of the updater (`docs/design-updater.md`,
/// section 4.2, and design-phone 5.4).
const UPDATER: &str = "the updater acts only at the computer: after a restart the OS can ask a question there, and nobody is there to answer";

/// The reason of `third_party_notices` (#605).
const NOTICES: &str = "the notices file belongs to the package of the desktop app; a phone app needs a notices file of its own";

const fn read(name: &'static str) -> CommandRule {
    CommandRule {
        name,
        access: Access::Phone,
        effect: Effect::Read,
        tells: &[],
        why_silent: None,
        confirm: Confirm::Never,
    }
}

const fn change(
    name: &'static str,
    tells: &'static [&'static str],
    confirm: Confirm,
) -> CommandRule {
    CommandRule {
        name,
        access: Access::Phone,
        effect: Effect::Change,
        tells,
        why_silent: None,
        confirm,
    }
}

const fn silent(name: &'static str, why: &'static str, confirm: Confirm) -> CommandRule {
    CommandRule {
        name,
        access: Access::Phone,
        effect: Effect::Change,
        tells: &[],
        why_silent: Some(why),
        confirm,
    }
}

const fn desktop(rule: CommandRule, why: &'static str) -> CommandRule {
    CommandRule {
        access: Access::DesktopOnly(why),
        ..rule
    }
}

/// One entry for each command of `command_list.rs`, in alphabetical order.
/// "Tells" lists each event that the command can send for a change, also
/// one that it sends only in some cases or after the answer (for example
/// the end of a stopped turn).
pub const COMMANDS: &[CommandRule] = &[
    change(
        "add_member",
        &[MEMBER_CHANGED, MESSAGE_APPENDED, ROOM_CHANGED, ROOM_EVENT],
        Confirm::When(add_member_is_risky),
    ),
    change(
        "answer_approval",
        &[APPROVAL_CHANGED, DATA_CHANGED, MEMBER_CHANGED, ROOM_CHANGED],
        Confirm::When(answer_approval_is_risky),
    ),
    change("answer_close", &[ROOM_CHANGED, ROOM_EVENT], Confirm::Never),
    read("app_info"),
    desktop(
        change("begin_pairing", &[REMOTE_CHANGED], Confirm::Never),
        REMOTE,
    ),
    desktop(
        change("cancel_pairing", &[REMOTE_CHANGED], Confirm::Never),
        REMOTE,
    ),
    desktop(
        change("cancel_update", &[UPDATE_CHANGED], Confirm::Never),
        UPDATER,
    ),
    desktop(
        change("check_for_update", &[UPDATE_CHANGED], Confirm::Never),
        UPDATER,
    ),
    desktop(
        change("choose_cli_path", &[PROVIDERS_CHANGED], Confirm::Never),
        "it opens a file panel on the computer",
    ),
    desktop(
        change("clear_cli_path", &[PROVIDERS_CHANGED], Confirm::Never),
        "it goes with choose_cli_path: a phone could remove a path and not set it again",
    ),
    change(
        "compact_member",
        &[MEMBER_CHANGED, ROOM_EVENT],
        Confirm::Never,
    ),
    desktop(
        change("confirm_update", &[UPDATE_CHANGED], Confirm::Never),
        UPDATER,
    ),
    change(
        "continue_message",
        &[MEMBER_CHANGED, MESSAGE_APPENDED, ROOM_CHANGED, ROOM_EVENT],
        Confirm::Never,
    ),
    change(
        "create_room",
        &[ROOM_CHANGED],
        Confirm::When(create_room_is_risky),
    ),
    change(
        "decide_message",
        &[MEMBER_CHANGED, MESSAGE_APPENDED, ROOM_CHANGED],
        Confirm::Never,
    ),
    desktop(
        silent(
            "delete_database_copies",
            "only the settings group Data of the computer shows the copies, and it reads them again after the call",
            Confirm::Never,
        ),
        UPDATER,
    ),
    change("delete_room", &[ROOM_DELETED], Confirm::Always),
    change("delete_template", &[DATA_CHANGED], Confirm::Never),
    change("delete_worktree", &[DATA_CHANGED], Confirm::Always),
    read("describe_session"),
    desktop(
        change("dismiss_update_result", &[UPDATE_CHANGED], Confirm::Never),
        UPDATER,
    ),
    change(
        "edit_member",
        &[MEMBER_CHANGED, ROOM_CHANGED, ROOM_EVENT],
        Confirm::When(edit_member_is_risky),
    ),
    desktop(
        read("export_room"),
        "it opens a save panel on the computer; an export on the phone is not in the first version",
    ),
    desktop(
        read("export_template_file"),
        "it opens a save panel on the computer (docs/design-template-files.md, section 11)",
    ),
    read("get_agent"),
    read("get_agent_defaults"),
    read("get_data_info"),
    read("get_member_settings"),
    read("get_notification_settings"),
    read("get_provider_settings"),
    desktop(read("get_remote_access"), REMOTE),
    read("get_repo_trust"),
    read("get_room"),
    read("get_room_defaults"),
    read("get_template"),
    desktop(read("get_update_status"), UPDATER),
    desktop(
        read("import_template_file"),
        "it opens a file panel on the computer (docs/design-template-files.md, section 11)",
    ),
    read("inspect_repo"),
    read("list_approval_rules"),
    read("list_approvals"),
    // Section 15: the folder browser of the wizard on the phone.
    read("list_folders"),
    read("list_models"),
    read("list_providers"),
    read("list_rooms"),
    read("list_sessions"),
    read("list_templates"),
    change("mark_room_read", &[ROOM_CHANGED], Confirm::Never),
    desktop(read("open_release_page"), UPDATER),
    change(
        "post_message",
        &[MEMBER_CHANGED, MESSAGE_APPENDED],
        Confirm::Never,
    ),
    read("read_messages"),
    read("read_room_events"),
    read("read_transcript"),
    read("read_turn"),
    read("read_turn_row"),
    change(
        "remove_member",
        &[MEMBER_CHANGED, MESSAGE_APPENDED, ROOM_CHANGED, ROOM_EVENT],
        Confirm::Never,
    ),
    change(
        "restart_member",
        &[MEMBER_CHANGED, ROOM_EVENT],
        Confirm::Never,
    ),
    change("retry_member", &[MEMBER_CHANGED], Confirm::Never),
    desktop(read("reveal_data_dir"), "it opens a folder on the computer"),
    change("revoke_approval_rule", &[DATA_CHANGED], Confirm::Never),
    desktop(
        change("revoke_phone", &[REMOTE_CHANGED], Confirm::Never),
        REMOTE,
    ),
    read("room_template"),
    change("save_template", &[DATA_CHANGED], Confirm::Never),
    // #493: the actor sends the open text of the member as one
    // `member://activity`. It changes no state.
    read("send_open_part"),
    desktop(
        read("send_test_notification"),
        "it shows a notification on the computer; the phone has its own test",
    ),
    change(
        "set_agent_defaults",
        &[DATA_CHANGED],
        Confirm::When(set_agent_defaults_is_risky),
    ),
    change(
        "set_api_key_fallback",
        &[DATA_CHANGED, PROVIDERS_CHANGED],
        Confirm::When(set_api_key_fallback_is_risky),
    ),
    change(
        "set_moderator",
        &[MEMBER_CHANGED, MESSAGE_APPENDED, ROOM_CHANGED, ROOM_EVENT],
        Confirm::Never,
    ),
    change("set_notification_settings", &[DATA_CHANGED], Confirm::Never),
    change(
        "set_provider_settings",
        &[DATA_CHANGED, PROVIDERS_CHANGED],
        Confirm::When(set_provider_settings_is_risky),
    ),
    desktop(
        change("set_remote_access", &[REMOTE_CHANGED], Confirm::Never),
        REMOTE,
    ),
    change(
        "set_repo_trust",
        &[DATA_CHANGED],
        Confirm::When(set_repo_trust_is_risky),
    ),
    change("set_room_defaults", &[DATA_CHANGED], Confirm::Never),
    change(
        "set_room_full_auto",
        &[MEMBER_CHANGED, ROOM_CHANGED, ROOM_EVENT],
        Confirm::When(set_room_full_auto_is_risky),
    ),
    change(
        "set_room_state",
        &[MEMBER_CHANGED, ROOM_CHANGED, ROOM_EVENT],
        Confirm::Never,
    ),
    desktop(
        change("set_update_settings", &[UPDATE_CHANGED], Confirm::Never),
        UPDATER,
    ),
    desktop(
        change("skip_update", &[UPDATE_CHANGED], Confirm::Never),
        UPDATER,
    ),
    change("start_fresh", &[MEMBER_CHANGED, ROOM_EVENT], Confirm::Never),
    desktop(
        change("start_update", &[UPDATE_CHANGED], Confirm::Never),
        UPDATER,
    ),
    change(
        "stop_turn",
        &[APPROVAL_CHANGED, MEMBER_CHANGED],
        Confirm::Never,
    ),
    desktop(read("third_party_notices"), NOTICES),
    change("update_room", &[ROOM_CHANGED, ROOM_EVENT], Confirm::Never),
    read("worktree_status"),
];

/// One entry for each event of `events.rs`, in alphabetical order.
pub const EVENTS: &[(&str, EventRule)] = &[
    (APPROVAL_CHANGED, EventRule::Forward),
    (
        CORE_READY,
        EventRule::DesktopOnly(
            "it goes out before the core exists; a phone gets its Welcome only after the core is ready",
        ),
    ),
    // The bridge also makes its own for a phone (section 6.3).
    (CORE_RESYNC, EventRule::Forward),
    // Section 11.1: a part of the data that has no event of its own.
    (DATA_CHANGED, EventRule::Forward),
    (MEMBER_ACTIVITY, EventRule::ForwardForOpenRoom),
    (MEMBER_CHANGED, EventRule::Forward),
    (MESSAGE_APPENDED, EventRule::Forward),
    (PROVIDERS_CHANGED, EventRule::Forward),
    (
        REMOTE_CHANGED,
        EventRule::DesktopOnly(
            "it holds the live pairing code; FanoutSink gives it to the window only",
        ),
    ),
    (ROOM_CHANGED, EventRule::Forward),
    (ROOM_DELETED, EventRule::Forward),
    (ROOM_EVENT, EventRule::Forward),
    (
        UPDATE_CHANGED,
        EventRule::DesktopOnly(
            "the updater acts only at the computer; the event goes out with AppHandle::emit, not through FanoutSink",
        ),
    ),
];

/// Calls the macro `$callback` with the name of each command that a phone
/// can call, as identifiers, in alphabetical order. The bridge makes one
/// arm for each name from this list, so a phone command with no body
/// `commands::<name>_with` does not compile, and a desktop-only command has
/// no arm (test 4 of section 5.1). `tests/remote_surface.rs` checks that the
/// list equals the `Phone` entries of [`COMMANDS`].
///
/// ```
/// macro_rules! count {
///     ($($name:ident),* $(,)?) => { [$(stringify!($name)),*].len() };
/// }
/// let phone = aichatrooms_remote::with_phone_commands!(count);
/// assert_eq!(phone, aichatrooms_remote::surface::PHONE_COMMANDS.len());
/// ```
#[macro_export]
macro_rules! with_phone_commands {
    ($callback:ident) => {
        $callback! {
            add_member,
            answer_approval,
            answer_close,
            app_info,
            compact_member,
            continue_message,
            create_room,
            decide_message,
            delete_room,
            delete_template,
            delete_worktree,
            describe_session,
            edit_member,
            get_agent,
            get_agent_defaults,
            get_data_info,
            get_member_settings,
            get_notification_settings,
            get_provider_settings,
            get_repo_trust,
            get_room,
            get_room_defaults,
            get_template,
            inspect_repo,
            list_approval_rules,
            list_approvals,
            list_folders,
            list_models,
            list_providers,
            list_rooms,
            list_sessions,
            list_templates,
            mark_room_read,
            post_message,
            read_messages,
            read_room_events,
            read_transcript,
            read_turn,
            read_turn_row,
            remove_member,
            restart_member,
            retry_member,
            revoke_approval_rule,
            room_template,
            save_template,
            send_open_part,
            set_agent_defaults,
            set_api_key_fallback,
            set_moderator,
            set_notification_settings,
            set_provider_settings,
            set_repo_trust,
            set_room_defaults,
            set_room_full_auto,
            set_room_state,
            start_fresh,
            stop_turn,
            update_room,
            worktree_status,
        }
    };
}

macro_rules! names {
    ($($name:ident),* $(,)?) => {
        &[$(stringify!($name)),*]
    };
}

/// The names of [`with_phone_commands!`].
pub const PHONE_COMMANDS: &[&str] = with_phone_commands!(names);

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_lists_are_sorted_and_have_no_duplicate() {
        let names: Vec<&str> = COMMANDS.iter().map(|rule| rule.name).collect();
        let mut sorted = names.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(
            names, sorted,
            "COMMANDS: one entry each, in alphabetical order"
        );
        let events: Vec<&str> = EVENTS.iter().map(|(name, _)| *name).collect();
        let mut sorted = events.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(
            events, sorted,
            "EVENTS: one entry each, in alphabetical order"
        );
        let mut phone = PHONE_COMMANDS.to_vec();
        phone.sort_unstable();
        phone.dedup();
        assert_eq!(PHONE_COMMANDS, phone.as_slice());
    }

    #[test]
    fn a_lookup_finds_each_entry_and_no_other() {
        assert!(command("post_message").is_some_and(CommandRule::phone));
        assert!(command("export_room").is_some_and(|rule| !rule.phone()));
        assert!(command("no_such_command").is_none());
        assert_eq!(
            event("member://activity"),
            Some(EventRule::ForwardForOpenRoom)
        );
        assert_eq!(event("no://such"), None);
    }

    #[test]
    fn a_name_with_no_entry_is_refused_and_needs_a_proof() {
        assert!(phone_may_call("post_message"));
        assert!(!phone_may_call("export_room"));
        assert!(!phone_may_call("no_such_command"));
        assert!(!needs_proof("post_message", &json!({})));
        assert!(needs_proof("delete_room", &json!({ "roomId": "r" })));
        assert!(needs_proof("no_such_command", &json!({})));
        assert!(phone_may_get("room://changed"));
        assert!(phone_may_get("member://activity"));
        assert!(!phone_may_get("update://changed"));
        assert!(!phone_may_get("no://such"));
    }

    #[test]
    fn a_read_has_no_event_list_and_asks_for_no_proof() {
        for rule in COMMANDS.iter().filter(|rule| rule.effect == Effect::Read) {
            assert!(
                rule.tells.is_empty() && rule.why_silent.is_none(),
                "{}",
                rule.name
            );
            assert!(matches!(rule.confirm, Confirm::Never), "{}", rule.name);
        }
    }

    #[test]
    fn a_desktop_only_command_asks_for_no_proof() {
        // The bridge refuses it before the proof (section 6.1).
        for rule in COMMANDS.iter().filter(|rule| !rule.phone()) {
            assert!(matches!(rule.confirm, Confirm::Never), "{}", rule.name);
        }
    }

    #[test]
    fn the_preset_rules_ask_for_full_auto_and_for_what_they_cannot_read() {
        let member = |preset: Value| json!({ "roomId": "r", "member": { "agent": { "permissionPreset": preset } } });
        assert!(add_member_is_risky(&member(json!("full_auto"))));
        assert!(!add_member_is_risky(&member(json!("ask"))));
        assert!(!add_member_is_risky(&member(json!("edit_worktree"))));
        assert!(add_member_is_risky(&member(json!("a_new_preset"))));
        assert!(add_member_is_risky(&member(json!(null))));
        assert!(add_member_is_risky(&json!({})));

        let room = |presets: &[&str]| {
            let agents: Vec<Value> = presets
                .iter()
                .map(|p| json!({ "permissionPreset": p }))
                .collect();
            json!({ "spec": { "agents": agents } })
        };
        assert!(!create_room_is_risky(&room(&["ask", "edit_worktree"])));
        assert!(create_room_is_risky(&room(&["ask", "full_auto"])));
        assert!(!create_room_is_risky(&room(&[])));
        assert!(create_room_is_risky(&json!({ "spec": {} })));
        let with_switch = |on: Value| json!({ "spec": { "agents": [], "fullAuto": on } });
        assert!(create_room_is_risky(&with_switch(json!(true))));
        assert!(!create_room_is_risky(&with_switch(json!(false))));
        assert!(create_room_is_risky(&with_switch(json!("on"))));

        assert!(edit_member_is_risky(
            &json!({ "settings": { "permissionPreset": "full_auto" } })
        ));
        assert!(!edit_member_is_risky(
            &json!({ "settings": { "permissionPreset": "ask" } })
        ));
        assert!(set_agent_defaults_is_risky(
            &json!({ "defaults": { "permissionPreset": "full_auto" } })
        ));
        assert!(!set_agent_defaults_is_risky(
            &json!({ "defaults": { "permissionPreset": "edit_worktree" } })
        ));
    }

    #[test]
    fn the_other_rules_ask_only_when_they_give_a_right() {
        let answer = |kind: &str| json!({ "approvalId": "a", "answer": { "kind": kind } });
        assert!(answer_approval_is_risky(&answer("always_allow")));
        assert!(!answer_approval_is_risky(&answer("allow_once")));
        assert!(!answer_approval_is_risky(&answer("deny")));
        assert!(answer_approval_is_risky(&answer("a_new_kind")));
        assert!(answer_approval_is_risky(&json!({})));

        assert!(set_api_key_fallback_is_risky(
            &json!({ "provider": "p", "on": true })
        ));
        assert!(!set_api_key_fallback_is_risky(
            &json!({ "provider": "p", "on": false })
        ));
        assert!(set_api_key_fallback_is_risky(&json!({ "provider": "p" })));

        let switch = |on: bool| json!({ "roomId": "r", "on": on, "expected": !on });
        assert!(set_room_full_auto_is_risky(&switch(true)));
        assert!(!set_room_full_auto_is_risky(&switch(false)));
        assert!(set_room_full_auto_is_risky(&json!({ "roomId": "r" })));

        let keys =
            |a: bool, b: bool| json!({ "settings": { "apiKeyFallback": { "a": a, "b": b } } });
        assert!(!set_provider_settings_is_risky(&keys(false, false)));
        assert!(set_provider_settings_is_risky(&keys(false, true)));
        assert!(set_provider_settings_is_risky(&json!({ "settings": {} })));

        assert!(set_repo_trust_is_risky(
            &json!({ "path": "/x", "trusted": true })
        ));
        assert!(!set_repo_trust_is_risky(
            &json!({ "path": "/x", "trusted": false })
        ));
        assert!(set_repo_trust_is_risky(&json!({ "path": "/x" })));

        let delete = command("delete_room").unwrap();
        assert!(delete.confirm.needed(&json!({ "roomId": "r" })));
        let post = command("post_message").unwrap();
        assert!(!post.confirm.needed(&json!({})));
    }
}

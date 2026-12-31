//! End-to-end tests of the commands and the events, through the Tauri IPC layer.
//!
//! The tests use the Tauri mock runtime and the real `tauri.conf.json` and
//! capabilities, so they also prove that the capability grants each command.
//! They open no window and use a temporary data directory.
//!
//! The tests of the M1 commands build the core with `Core::from_parts`: the
//! real store on a temporary database, a task that answers hub commands by
//! hand, a task that answers supervisor commands by hand, and the provider
//! service with a `FakeProvider` (no login shell, no CLI). The core sends its
//! events through a real `TauriSink` behind the fan-out point `FanoutSink`
//! (phone issue 0.2), as `state::start` does.
//!
//! The JSON of each command and each event is checked against the TypeScript
//! type that the UI declares for it: the test reads the type of each command
//! from `src/core/commands.ts`, the type of each event from
//! `src/core/events.ts`, and each type from the generated files in
//! `src/bindings/`. The JSON fixtures in `tests/fixtures/ipc/` give the exact
//! values for the seeded database.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use ai_chatrooms::MAIN_WINDOW;
use ai_chatrooms::cli_env::{AgentEnv, ProviderOptions, ProviderService};
use ai_chatrooms::commands::{self, AppInfo, READ_MESSAGES_LIMIT};
use ai_chatrooms::drivers::DriverFactory;
use ai_chatrooms::drivers::fake::FakeProvider;
use ai_chatrooms::error::ErrorKind;
use ai_chatrooms::events::{
    APPROVAL_CHANGED, CORE_READY, CORE_RESYNC, DATA_CHANGED, DataChanged, DataPart, EventSink,
    FanoutSink, MEMBER_ACTIVITY, MEMBER_CHANGED, MESSAGE_APPENDED, PROVIDERS_CHANGED,
    REMOTE_CHANGED, ROOM_CHANGED, ROOM_DELETED, ROOM_EVENT, TauriSink, UPDATE_CHANGED, UiEvent,
};
use ai_chatrooms::hub::{
    HUB_CHANNEL_CAPACITY, HubCommand, HubError, HubHandle, PostOrigin, SupervisorLink, spawn_hub,
};
use ai_chatrooms::model::{
    ActivityEvent, ActivityKind, Effort, InputId, LaunchEnv, MAX_DELIVERY_ATTEMPTS, Member,
    MemberError, MemberErrorKind, MemberId, MemberKind, MemberState, MemberStatus, MemberView,
    MessageDraft, MessageKind, MessageView, NewRoom, PermissionPreset, PostReceipt, ProviderId,
    Room, RoomEventKind, RoomEventView, RoomId, RoomSnapshot, RoomState, RoomSummary, Route,
    RoutingState, StopReason, TurnId,
};
use ai_chatrooms::model::{
    CatchUp, CatchUpKind, DecisionDraft, NewAgent, NewMember, PauseReason, RoomAction, RoomPatch,
    TemplateId, UpdateSettings,
};
use ai_chatrooms::process::platform;
use ai_chatrooms::state::{self, Core, CoreParts, CoreState, UpdateHold};
use ai_chatrooms::store::{self, HubWriter, InputOutcome, NewMessage, Store, StoreError};
use ai_chatrooms::supervisor::{SupervisorCommand, SupervisorError, supervisor_channel};
use regex::Regex;
use serde_json::{Value, json};
use tauri::ipc::{Invoke, InvokeBody};
use tauri::test::{INVOKE_KEY, MockRuntime, get_ipc_response, mock_builder};
use tauri::webview::InvokeRequest;
use tauri::{App, Manager, WebviewWindow, WebviewWindowBuilder};
use tempfile::TempDir;

/// The time limit of each wait for an answer or an event. A test that passes
/// never waits this long.
const LIMIT: Duration = Duration::from_secs(10);

/// The version of the last embedded migration. Each migration PR changes it, so
/// no test writes it as a literal.
fn last_migration_version() -> i64 {
    store::MIGRATOR
        .iter()
        .map(|migration| migration.version)
        .max()
        .unwrap()
}

/// Tells if `error` is the text that Tauri sends when it rejects a request for
/// the command `name`: no grant in the ACL, or no handler. An error of the
/// command itself is a `CommandError` object, never one of these texts.
fn is_tauri_rejection(name: &str, error: &Value) -> bool {
    let Some(text) = error.as_str() else {
        return false;
    };
    // Debug builds: "<name> not allowed. ...". Release builds: "Command <name>
    // not allowed by ACL". No handler: "Command <name> not found".
    text.starts_with(&format!("{name} not allowed"))
        || text == format!("Command {name} not allowed by ACL")
        || text == format!("Command {name} not found")
}

/// Tells if `error` is a rejection of the ACL, not of a missing handler.
fn is_acl_rejection(name: &str, error: &Value) -> bool {
    error.as_str().is_some_and(|text| {
        text.starts_with(&format!("{name} not allowed"))
            || text == format!("Command {name} not allowed by ACL")
    })
}

/// The update service of the test app (`docs/design-updater.md`, section
/// 4): a build that is not configured, a source that counts its calls (each
/// test expects none), a life that stops and starts nothing, and an opener
/// that only keeps the URL. No test sends a request or opens a browser.
mod update_stand_ins {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    use ai_chatrooms::clock::SystemClock;
    use ai_chatrooms::events;
    use ai_chatrooms::state::UpdateHold;
    use ai_chatrooms::update::{
        AppLife, OpenPageReason, OpenUrl, Package, PlaceFacts, ProgressFn, Release, ServiceParts,
        StopError, Timing, UpdateAction, UpdateError, UpdateService, UpdateSource,
    };
    use tauri::test::MockRuntime;
    use tauri::{AppHandle, Manager};

    /// The calls of the source and the opened URLs. Tauri state of the test
    /// app.
    #[derive(Debug, Clone, Default)]
    pub(super) struct Calls {
        pub(super) source: Arc<AtomicUsize>,
        pub(super) opened: Arc<Mutex<Vec<String>>>,
    }

    impl Calls {
        pub(super) fn source_calls(&self) -> usize {
            self.source.load(Ordering::SeqCst)
        }

        pub(super) fn opened(&self) -> Vec<String> {
            self.opened.lock().unwrap().clone()
        }
    }

    struct CountingSource(Arc<AtomicUsize>);

    #[async_trait::async_trait]
    impl UpdateSource for CountingSource {
        async fn check(&self) -> Result<Option<Release>, UpdateError> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Err(UpdateError::NotConfigured)
        }

        async fn download(&self, _: &Release, _: ProgressFn) -> Result<Package, UpdateError> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Err(UpdateError::NotConfigured)
        }

        fn install(&self, _: &Release, _: Package) -> Result<(), UpdateError> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Err(UpdateError::NotConfigured)
        }
    }

    struct NoLife;

    #[async_trait::async_trait]
    impl AppLife for NoLife {
        async fn stop_core(&self) -> Result<(), StopError> {
            Err(StopError::Other("a test stops no core".to_owned()))
        }

        fn restart(&self) {}
    }

    struct KeepUrl(Arc<Mutex<Vec<String>>>);

    impl OpenUrl for KeepUrl {
        fn open(&self, url: &str) -> Result<(), String> {
            self.0.lock().unwrap().push(url.to_owned());
            Ok(())
        }
    }

    /// Manages the service, the hold and the calls, as `lib.rs` manages the
    /// real ones.
    pub(super) fn manage(app: &AppHandle<MockRuntime>) {
        let calls = Calls::default();
        let hold = app.state::<UpdateHold>().inner().clone();
        let emit_app = app.clone();
        let service = UpdateService::new(ServiceParts {
            current_version: app.package_info().version.to_string(),
            configured: false,
            source: Arc::new(CountingSource(Arc::clone(&calls.source))),
            life: Arc::new(NoLife),
            // The handle of remote access that the test app manages, as in
            // `lib.rs` (issue #604).
            remote: Arc::new(
                app.state::<ai_chatrooms::remote::RemoteAccess>()
                    .inner()
                    .clone(),
            ),
            place: Arc::new(|| {
                PlaceFacts::of(UpdateAction::OpenPage {
                    reason: OpenPageReason::UnknownPackage,
                })
            }),
            opener: Arc::new(KeepUrl(Arc::clone(&calls.opened))),
            hold,
            clock: Arc::new(SystemClock),
            emit: Arc::new(move |status| {
                let _ = events::emit_update_changed(&emit_app, status);
            }),
            timing: Timing::default(),
            update_now: false,
            ad_hoc_signature: None,
        });
        app.manage(service);
        app.manage(calls);
    }
}

fn app_with<F>(handler: F) -> App<MockRuntime>
where
    F: Fn(Invoke<MockRuntime>) -> bool + Send + Sync + 'static,
{
    let app = mock_builder()
        .manage(CoreState::new())
        // The state of the app that `lib.rs` also manages: the hold of the
        // updater (`docs/design-updater.md`, section 7.1), which commands
        // read, and the update service (section 4), with stand-ins.
        .manage(UpdateHold::default())
        // Phone issue 0.2: the handle of remote access, as in `lib.rs`.
        .manage(ai_chatrooms::remote::RemoteAccess::default())
        .invoke_handler(handler)
        // `test = true` stops a second copy of the macOS Info.plist symbol, which
        // the library already embeds.
        .build(tauri::generate_context!(test = true))
        .unwrap();
    // A mock app runs no `setup` hook: manage the service here.
    update_stand_ins::manage(app.handle());
    app
}

fn app() -> App<MockRuntime> {
    app_with(commands::handler())
}

/// The app of a test before its core starts (issue #139). Only a listener
/// takes it, and `into_app` gives the app to the code that starts the core,
/// so a listener cannot be added after the core starts: that fails to
/// compile. Tauri 2.13 adds a listener with `try_lock`, and a listener added
/// while the sink thread emits can stay pending, so its next event is lost
/// (review of PR #85, round 4). `each_listener_goes_through_the_unstarted_app`
/// checks that no test listens on an app or a window directly.
mod early {
    use tauri::test::MockRuntime;
    use tauri::{App, Event, Listener, WebviewWindow};

    pub(super) struct Unstarted(App<MockRuntime>);

    impl Unstarted {
        pub(super) fn new() -> Self {
            Self(super::app())
        }

        /// Registers a handler of the event `name`.
        pub(super) fn on<F>(&self, name: impl Into<String>, handler: F)
        where
            F: Fn(Event) + Send + 'static,
        {
            self.0.listen_any(name, handler);
        }

        /// Ends the time of the listeners: the core starts with this app.
        /// The window comes only here, so that no handle of the app (a
        /// window gives one) exists while a listener can still be added.
        pub(super) fn into_app(self) -> (App<MockRuntime>, WebviewWindow<MockRuntime>) {
            let window = super::main_window(&self.0);
            (self.0, window)
        }
    }
}

use early::Unstarted;

fn main_window(app: &App<MockRuntime>) -> WebviewWindow<MockRuntime> {
    match app.get_webview_window(MAIN_WINDOW) {
        Some(window) => window,
        None => WebviewWindowBuilder::new(app, MAIN_WINDOW, Default::default())
            .build()
            .unwrap(),
    }
}

/// Calls a command through the IPC layer with the JSON arguments `args`, as
/// `invoke` of `@tauri-apps/api` does.
fn invoke_with(
    window: &WebviewWindow<MockRuntime>,
    cmd: &str,
    args: Value,
) -> Result<Value, Value> {
    let url = if cfg!(windows) {
        "http://tauri.localhost"
    } else {
        "tauri://localhost"
    };
    get_ipc_response(
        window,
        InvokeRequest {
            cmd: cmd.into(),
            callback: tauri::ipc::CallbackFn(0),
            error: tauri::ipc::CallbackFn(1),
            url: url.parse().unwrap(),
            body: InvokeBody::Json(args),
            headers: Default::default(),
            invoke_key: INVOKE_KEY.to_string(),
        },
    )
    .map(|body| body.deserialize::<Value>().unwrap())
}

fn invoke(window: &WebviewWindow<MockRuntime>, cmd: &str) -> Result<Value, Value> {
    invoke_with(window, cmd, json!({}))
}

// ---------------------------------------------------------------------------
// The TypeScript types of the UI.
// ---------------------------------------------------------------------------

/// A TypeScript type in the subset that ts-rs writes.
#[derive(Debug, Clone)]
enum TsType {
    String,
    Number,
    Boolean,
    Null,
    Literal(String),
    Array(Box<TsType>),
    /// The fields: the name, the type, and if the field is optional (`name?:`).
    Object(Vec<(String, TsType, bool)>),
    /// M4: a mapped type `{ [key in K]?: V }`, the binding of a map
    /// (`ProviderTexts.presetHelp`, `ProviderSettings.apiKeyFallback`).
    Map(Box<TsType>, Box<TsType>),
    Union(Vec<TsType>),
    Named(String),
}

fn repo_file(path: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join(path)
}

fn read_repo_file(path: &str) -> String {
    let path = repo_file(path);
    fs::read_to_string(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

/// Removes the `/* */` and `//` comments of TypeScript code. A string such as
/// `"core://ready"` stays as it is.
fn strip_comments(code: &str) -> String {
    let mut out = String::with_capacity(code.len());
    let mut rest = code;
    while !rest.is_empty() {
        if let Some(after) = rest.strip_prefix("/*") {
            rest = after.find("*/").map_or("", |end| &after[end + 2..]);
        } else if let Some(after) = rest.strip_prefix("//") {
            rest = after.find('\n').map_or("", |end| &after[end..]);
        } else if let Some(quote) = rest.chars().next().filter(|c| *c == '"' || *c == '\'') {
            let end = rest[1..].find(quote).map_or(rest.len(), |end| end + 2);
            out.push_str(&rest[..end]);
            rest = &rest[end..];
        } else {
            let c = rest.chars().next().unwrap();
            out.push(c);
            rest = &rest[c.len_utf8()..];
        }
    }
    out
}

/// A parser of TypeScript type expressions.
struct TsParser<'a> {
    text: &'a str,
    at: usize,
}

impl<'a> TsParser<'a> {
    fn parse(text: &'a str) -> TsType {
        let mut parser = Self { text, at: 0 };
        let ty = parser.union();
        parser.space();
        assert_eq!(parser.at, text.len(), "text after the type: {text:?}");
        ty
    }

    fn rest(&self) -> &'a str {
        &self.text[self.at..]
    }

    fn space(&mut self) {
        let rest = self.rest();
        self.at += rest.len() - rest.trim_start().len();
    }

    fn eat(&mut self, token: &str) -> bool {
        self.space();
        if self.rest().starts_with(token) {
            self.at += token.len();
            true
        } else {
            false
        }
    }

    fn expect(&mut self, token: &str) {
        assert!(self.eat(token), "expected {token:?} at {:?}", self.rest());
    }

    fn union(&mut self) -> TsType {
        let mut members = vec![self.term()];
        while self.eat("|") {
            members.push(self.term());
        }
        if members.len() == 1 {
            members.remove(0)
        } else {
            TsType::Union(members)
        }
    }

    fn quoted(&mut self) -> String {
        self.expect("\"");
        let end = self.rest().find('"').unwrap();
        let value = self.rest()[..end].to_owned();
        self.at += end + 1;
        value
    }

    fn ident(&mut self) -> String {
        self.space();
        let len = self
            .rest()
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .unwrap_or(self.rest().len());
        assert!(len > 0, "expected a name at {:?}", self.rest());
        let name = self.rest()[..len].to_owned();
        self.at += len;
        name
    }

    /// The fields of an object type, after its `{`.
    fn object(&mut self) -> TsType {
        let mut fields = Vec::new();
        while !self.eat("}") {
            self.space();
            let key = if self.rest().starts_with('"') {
                self.quoted()
            } else {
                self.ident()
            };
            let optional = self.eat("?");
            self.expect(":");
            fields.push((key, self.union(), optional));
            self.eat(",");
        }
        TsType::Object(fields)
    }

    /// A mapped type `[key in K]?: V }`, after its `{[`.
    fn map(&mut self) -> TsType {
        self.ident();
        self.expect("in");
        let key = self.union();
        self.expect("]");
        self.eat("?");
        self.expect(":");
        let value = self.union();
        self.eat(",");
        self.expect("}");
        TsType::Map(Box::new(key), Box::new(value))
    }

    fn term(&mut self) -> TsType {
        self.space();
        let mut ty = if self.eat("{") {
            if self.eat("[") {
                self.map()
            } else {
                self.object()
            }
        } else if self.rest().starts_with('"') {
            TsType::Literal(self.quoted())
        } else {
            match self.ident().as_str() {
                "string" => TsType::String,
                "number" => TsType::Number,
                "boolean" => TsType::Boolean,
                "null" => TsType::Null,
                "Array" => {
                    self.expect("<");
                    let item = self.union();
                    self.expect(">");
                    TsType::Array(Box::new(item))
                }
                other => {
                    assert!(
                        other.starts_with(|c: char| c.is_ascii_uppercase()),
                        "unknown TypeScript type {other}"
                    );
                    TsType::Named(other.to_owned())
                }
            }
        };
        while self.eat("[]") {
            ty = TsType::Array(Box::new(ty));
        }
        ty
    }
}

/// The type of a generated file `src/bindings/<name>.ts`.
fn binding(name: &str) -> TsType {
    let code = strip_comments(&read_repo_file(&format!("src/bindings/{name}.ts")));
    let marker = format!("export type {name} = ");
    let start = code.find(&marker).unwrap_or_else(|| panic!("no {marker}")) + marker.len();
    let body = code[start..].trim_end();
    TsParser::parse(body.strip_suffix(';').unwrap_or(body))
}

/// Checks that `value` is a value of the TypeScript type `ty`. An object must
/// have exactly the fields of the type.
fn check_ts(value: &Value, ty: &TsType, path: &str) -> Result<(), String> {
    let fail = |what: &str| Err(format!("{path}: {value} is not {what}"));
    match ty {
        TsType::String => value
            .is_string()
            .then_some(())
            .map_or_else(|| fail("a string"), Ok),
        TsType::Number => value
            .is_number()
            .then_some(())
            .map_or_else(|| fail("a number"), Ok),
        TsType::Boolean => value
            .is_boolean()
            .then_some(())
            .map_or_else(|| fail("a boolean"), Ok),
        TsType::Null => value
            .is_null()
            .then_some(())
            .map_or_else(|| fail("null"), Ok),
        TsType::Literal(text) => (value.as_str() == Some(text))
            .then_some(())
            .map_or_else(|| fail(&format!("{text:?}")), Ok),
        TsType::Array(item) => {
            let Some(items) = value.as_array() else {
                return fail("an array");
            };
            for (index, element) in items.iter().enumerate() {
                check_ts(element, item, &format!("{path}[{index}]"))?;
            }
            Ok(())
        }
        TsType::Object(fields) => {
            let Some(object) = value.as_object() else {
                return fail("an object");
            };
            let expected: BTreeSet<&str> = fields.iter().map(|(key, ..)| key.as_str()).collect();
            let required: BTreeSet<&str> = fields
                .iter()
                .filter(|(.., optional)| !optional)
                .map(|(key, ..)| key.as_str())
                .collect();
            let actual: BTreeSet<&str> = object.keys().map(String::as_str).collect();
            if !required.is_subset(&actual) || !actual.is_subset(&expected) {
                return Err(format!(
                    "{path}: the fields are {actual:?}, the type has {expected:?} (required {required:?})"
                ));
            }
            for (key, field, _) in fields {
                if let Some(item) = object.get(key) {
                    check_ts(item, field, &format!("{path}.{key}"))?;
                }
            }
            Ok(())
        }
        TsType::Map(key, field) => {
            let Some(object) = value.as_object() else {
                return fail("an object");
            };
            for (name, item) in object {
                check_ts(&Value::String(name.clone()), key, &format!("{path}[key]"))?;
                check_ts(item, field, &format!("{path}.{name}"))?;
            }
            Ok(())
        }
        TsType::Union(members) => {
            let errors: Vec<String> = members
                .iter()
                .filter_map(|member| check_ts(value, member, path).err())
                .collect();
            if errors.len() < members.len() {
                Ok(())
            } else {
                Err(format!(
                    "{path}: no member of the union matches: {errors:?}"
                ))
            }
        }
        TsType::Named(name) => check_ts(value, &binding(name), &format!("{path}<{name}>")),
    }
}

fn assert_ts(value: &Value, ty: &TsType) {
    if let Err(error) = check_ts(value, ty, "$") {
        panic!("the JSON does not match the TypeScript type {ty:?}: {error}");
    }
}

/// Reads `name: "value"` entries of the object `export const <object> = {`.
fn ts_const_object(code: &str, object: &str) -> BTreeMap<String, String> {
    let start = code
        .find(&format!("export const {object} = {{"))
        .unwrap_or_else(|| panic!("no {object}"));
    let end = start + code[start..].find("} as const").unwrap();
    static ENTRY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(\w+): "([^"]+)""#).unwrap());
    ENTRY
        .captures_iter(&code[start..end])
        .map(|entry| (entry[1].to_owned(), entry[2].to_owned()))
        .collect()
}

/// The result type of each command, from the wrappers in `src/core/commands.ts`.
fn command_result_types() -> BTreeMap<String, TsType> {
    let code = strip_comments(&read_repo_file("src/core/commands.ts"));
    let names = ts_const_object(&code, "COMMANDS");
    let call = Regex::new(r"call<([^>]+)>\(\s*COMMANDS\.(\w+)").unwrap();
    call.captures_iter(&code)
        .map(|capture| (names[&capture[2]].clone(), TsParser::parse(&capture[1])))
        .collect()
}

/// The payload type of each event, from `EventPayloads` in `src/core/events.ts`.
fn event_payload_types() -> BTreeMap<String, TsType> {
    let code = strip_comments(&read_repo_file("src/core/events.ts"));
    let names = ts_const_object(&code, "EVENTS");
    let payload = Regex::new(r"\[EVENTS\.(\w+)\]: ([^;]+);").unwrap();
    payload
        .captures_iter(&code)
        .map(|capture| {
            (
                names[&capture[1]].clone(),
                TsParser::parse(capture[2].trim()),
            )
        })
        .collect()
}

/// Checks the result of a command against its type in `src/core/commands.ts`.
fn assert_command_result(command: &str, value: &Value) {
    let types = command_result_types();
    let ty = types
        .get(command)
        .unwrap_or_else(|| panic!("src/core/commands.ts has no wrapper for {command}"));
    assert_ts(value, ty);
}

/// Checks a rejection of a command against the `CommandError` type and
/// returns its kind.
fn error_kind(error: &Value) -> &str {
    assert_ts(error, &binding("CommandError"));
    error["kind"].as_str().unwrap()
}

fn fixture(name: &str) -> Value {
    let path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("tests/fixtures/ipc/{name}.json"));
    serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap()
}

/// Sets `createdAt` of each message to 0. The store sets it to the time of the
/// append. Each time must be a positive number first.
fn without_message_times(mut messages: Value) -> Value {
    for message in messages.as_array_mut().unwrap() {
        assert!(message["createdAt"].as_i64().unwrap() > 0, "{message}");
        message["createdAt"] = json!(0);
    }
    messages
}

// ---------------------------------------------------------------------------
// A core of the M1 commands with a seeded database.
// ---------------------------------------------------------------------------

const ROOM: &str = "room-1";
const FAKE: &str = "fake";
const HUMAN: &str = "m-human";
const IMPL: &str = "m-impl";
const REVIEWER: &str = "m-reviewer";

/// A task that answers the commands of the hub by hand.
type HubAnswer = Box<dyn FnMut(HubCommand) + Send + 'static>;
/// A task that answers the commands of the supervisor by hand.
type SupervisorAnswer = Box<dyn FnMut(SupervisorCommand) + Send + 'static>;

fn room_row(id: &str, name: &str, brief: &str, repo: Option<&str>, created_at: i64) -> Room {
    Room {
        full_auto: false,
        id: RoomId::from(id),
        name: name.into(),
        brief: brief.into(),
        repo_path: repo.map(str::to_owned),
        state: RoomState::Running,
        next_seq: 1,
        created_at,
        base_branch: None,
        settings: Default::default(),
        pause_reason: None,
        quiet: false,
        read_seq: 0,
        turns_used: 0,
        roster_rev: 0,
        brief_rev: 0,
        close_proposal: None,
        moderator_turns: 0,
    }
}

fn human_row(id: &str, room: &str) -> Member {
    Member {
        about: String::new(),
        id: MemberId::from(id),
        room_id: RoomId::from(room),
        name: "human".into(),
        kind: MemberKind::Human,
        role: String::new(),
        is_moderator: false,
        provider: None,
        model: None,
        effort: None,
        prompt: String::new(),
        permission_preset: None,
        launch_env: LaunchEnv::Native,
        cwd: None,
        status: MemberStatus::new(MemberState::Idle),
        joined_seq: 0,
        removed_at: None,
        worktree_path: None,
        branch: None,
        catch_up: Default::default(),
        seen: Default::default(),
        context_policy: ai_chatrooms::model::ContextPolicy::Compact,
        compact_threshold: ai_chatrooms::model::DEFAULT_COMPACT_THRESHOLD,
        prompt_rev: 0,
        adopt_session: None,
        replace_count: 0,
        roster_at: 0,
    }
}

fn agent_row(id: &str, name: &str, role: &str, status: MemberStatus) -> Member {
    Member {
        about: String::new(),
        id: MemberId::from(id),
        room_id: RoomId::from(ROOM),
        name: name.into(),
        kind: MemberKind::Agent,
        role: role.into(),
        is_moderator: false,
        provider: Some(ProviderId::from(FAKE)),
        model: None,
        effort: Some(Effort::High),
        prompt: format!("You are the {role}."),
        permission_preset: Some(PermissionPreset::FullAuto),
        launch_env: LaunchEnv::Native,
        cwd: Some("/repo".into()),
        status,
        joined_seq: 0,
        removed_at: None,
        worktree_path: None,
        branch: None,
        catch_up: Default::default(),
        seen: Default::default(),
        context_policy: ai_chatrooms::model::ContextPolicy::Compact,
        compact_threshold: ai_chatrooms::model::DEFAULT_COMPACT_THRESHOLD,
        prompt_rev: 0,
        adopt_session: None,
        replace_count: 0,
        roster_at: 0,
    }
}

fn new_message(
    room: &str,
    from: &str,
    to: &[&str],
    kind: MessageKind,
    body: &str,
    reply_to: Option<i64>,
    depth: u32,
) -> NewMessage {
    NewMessage {
        room_id: RoomId::from(room),
        from: MemberId::from(from),
        to: to.iter().map(|id| MemberId::from(*id)).collect(),
        kind,
        body: body.into(),
        reply_to,
        depth,
        urgent: false,
        routing_state: RoutingState::Addressed,
        sent_in_turn: None,
    }
}

/// Lets each delivery of `member` fail, as the hub does after the last
/// attempt of a turn.
async fn fail_deliveries(writer: &mut HubWriter, member: &str) {
    let member = MemberId::from(member);
    for attempt in 0..MAX_DELIVERY_ATTEMPTS {
        let input = InputId::from(format!("input-{member}-{attempt}").as_str());
        writer.claim_deliveries(&member, &input).await.unwrap();
        writer
            .finish_inputs(
                &member,
                &[input],
                None,
                InputOutcome::Retry {
                    count_attempt: true,
                },
            )
            .await
            .unwrap();
    }
}

/// Writes the rooms, members and messages of the fixtures. Message 2 has a
/// failed delivery to the reviewer. The implementer has two pending
/// deliveries, and the reviewer one.
async fn seed(writer: &mut HubWriter) {
    let reviewer_status = MemberStatus {
        process_preset: None,
        state: MemberState::Error,
        error: Some(MemberError {
            kind: MemberErrorKind::LoginNeeded,
            message: "Log in to the fake CLI.".into(),
        }),
        route: None,
        hold: None,
        context: None,
        queued: None,
    };
    let impl_status = MemberStatus {
        route: Some(Route::Subscription),
        ..MemberStatus::new(MemberState::Idle)
    };
    writer
        .create_room(
            &room_row(ROOM, "billing", "Fix the bill.", Some("/repo"), 1000),
            &[
                human_row(HUMAN, ROOM),
                agent_row(IMPL, "impl", "implementer", impl_status),
                agent_row(REVIEWER, "reviewer", "reviewer", reviewer_status),
            ],
        )
        .await
        .unwrap();
    writer
        .create_room(&room_row("room-2", "docs", "", None, 2000), &[])
        .await
        .unwrap();

    let first = new_message(
        ROOM,
        HUMAN,
        &[IMPL],
        MessageKind::Message,
        "Write the parser.",
        None,
        0,
    );
    writer
        .append_message(&first, &first.to.clone())
        .await
        .unwrap();
    let second = new_message(
        ROOM,
        IMPL,
        &[REVIEWER],
        MessageKind::Task,
        "Review the parser.",
        Some(1),
        1,
    );
    writer
        .append_message(&second, &second.to.clone())
        .await
        .unwrap();
    fail_deliveries(writer, REVIEWER).await;
    let third = NewMessage {
        urgent: true,
        ..new_message(
            ROOM,
            HUMAN,
            &[IMPL, REVIEWER],
            MessageKind::Question,
            "What is the status?",
            None,
            0,
        )
    };
    writer
        .append_message(&third, &third.to.clone())
        .await
        .unwrap();
}

/// The hub of a test core.
enum HubMode {
    /// A handle with no task behind it: each call returns "stopped".
    Stopped,
    /// A task that answers each command by hand.
    Answer(HubAnswer),
    /// The real hub actor (`spawn_hub`) on the seeded store.
    Real,
}

/// A core with the seeded database. `None` for the hub or the supervisor
/// gives a handle with no task behind it: each call returns "stopped".
struct Harness {
    /// The app lives as long as the harness. No test reads it: each listener
    /// is registered in `Harness::listening`, before the core starts.
    #[allow(dead_code, reason = "The harness keeps the app alive.")]
    app: App<MockRuntime>,
    window: WebviewWindow<MockRuntime>,
    core: Arc<Core>,
    /// The writer of the store. `None` when the real hub holds it.
    writer: Option<HubWriter>,
    dir: TempDir,
}

impl Harness {
    fn new(hub: Option<HubAnswer>, supervisor: Option<SupervisorAnswer>) -> Self {
        Self::with(hub.map_or(HubMode::Stopped, HubMode::Answer), supervisor)
    }

    fn with(hub: HubMode, supervisor: Option<SupervisorAnswer>) -> Self {
        Self::listening(hub, supervisor, |_| ()).0
    }

    /// A harness whose listeners `setup` registers before the core and the
    /// thread of its sink exist. Each test that listens registers here.
    ///
    /// Tauri 2.13 adds a listener with `try_lock`. While another thread
    /// emits, the new listener goes to a pending queue that only a later
    /// emit with a handler drains, so the next event of its name can be lost.
    /// The provider service sends `providers://changed` at its first
    /// `refresh`, from the thread of the sink, while the core starts (review
    /// of PR #85, round 4). The harness then waits until that start event has
    /// passed, so each test starts with no emit in flight. A listener of
    /// `providers://changed` gets the start event first.
    fn listening<T>(
        hub: HubMode,
        supervisor: Option<SupervisorAnswer>,
        setup: impl FnOnce(&Unstarted) -> T,
    ) -> (Self, T) {
        Self::start(hub, supervisor, None, setup)
    }

    /// A harness with the real hub whose git runner has `git_env`.
    fn with_git_env(git_env: Arc<AgentEnv>) -> Self {
        Self::start(HubMode::Real, None, Some(git_env), |_| ()).0
    }

    fn start<T>(
        hub: HubMode,
        supervisor: Option<SupervisorAnswer>,
        git_env: Option<Arc<AgentEnv>>,
        setup: impl FnOnce(&Unstarted) -> T,
    ) -> (Self, T) {
        let early = Unstarted::new();
        let listeners = setup(&early);
        let start = listen(&early, PROVIDERS_CHANGED);
        let (app, window) = early.into_app();
        let (core, writer, dir) = build_core_with_git(&app, hub, supervisor, git_env);
        start
            .recv_timeout(LIMIT)
            .expect("the provider service sends its statuses at the start");
        app.state::<CoreState>().set_ready(Arc::clone(&core));
        let harness = Self {
            app,
            window,
            core,
            writer,
            dir,
        };
        (harness, listeners)
    }

    fn writer(&mut self) -> &mut HubWriter {
        self.writer.as_mut().expect("the real hub holds the writer")
    }

    fn invoke(&self, cmd: &str, args: Value) -> Result<Value, Value> {
        invoke_with(&self.window, cmd, args)
    }

    fn block_on<F: std::future::Future>(&self, future: F) -> F::Output {
        tauri::async_runtime::block_on(future)
    }
}

fn build_core(
    app: &App<MockRuntime>,
    hub: HubMode,
    supervisor: Option<SupervisorAnswer>,
) -> (Arc<Core>, Option<HubWriter>, TempDir) {
    build_core_with_git(app, hub, supervisor, None)
}

/// [`build_core`] with the environment of the git runner. `None`: the
/// environment of the provider service.
fn build_core_with_git(
    app: &App<MockRuntime>,
    hub: HubMode,
    supervisor: Option<SupervisorAnswer>,
    git_env: Option<Arc<AgentEnv>>,
) -> (Arc<Core>, Option<HubWriter>, TempDir) {
    let dir = tempfile::tempdir().unwrap();
    // Phone issue 0.2: the window behind the fan-out point, as in
    // `Core::start_parts`.
    let fanout = Arc::new(FanoutSink::new(Arc::new(TauriSink::new(
        app.handle().clone(),
    ))));
    let events: Arc<dyn EventSink> = Arc::clone(&fanout) as Arc<dyn EventSink>;
    let path = dir.path().join(store::DATABASE_FILE);
    let (core, writer) = tauri::async_runtime::block_on(async move {
        let store = Store::open(&path).await.unwrap();
        let mut writer = store.take_hub_writer().unwrap();
        seed(&mut writer).await;
        let (factory, _control) = FakeProvider::new(FAKE);
        let factories: Vec<Arc<dyn DriverFactory>> = vec![factory];
        let options =
            ProviderOptions::for_fake_providers(BTreeMap::new(), &[ProviderId::from(FAKE)]);
        let providers = ProviderService::start_with(
            factories,
            store.clone(),
            Arc::clone(&events),
            ai_chatrooms::process::ProcessManager::without_watchdog(store.process_log()),
            options,
        )
        .await;

        let (supervisors, mut supervisor_rx) = supervisor_channel();
        let (hub_handle, writer) = match hub {
            HubMode::Stopped => (HubHandle::channel(HUB_CHANNEL_CAPACITY).0, Some(writer)),
            HubMode::Answer(mut answer) => {
                let (handle, mut hub_rx) = HubHandle::channel(HUB_CHANNEL_CAPACITY);
                tauri::async_runtime::spawn(async move {
                    while let Some(command) = hub_rx.recv().await {
                        answer(command);
                    }
                });
                (handle, Some(writer))
            }
            HubMode::Real => {
                let link: Arc<dyn SupervisorLink> = Arc::new(supervisors.clone());
                let (handle, _task) = spawn_hub(writer, store.clone(), link, Arc::clone(&events));
                (handle, None)
            }
        };
        match supervisor {
            Some(mut answer) => {
                tauri::async_runtime::spawn(async move {
                    while let Some(command) = supervisor_rx.recv().await {
                        answer(command);
                    }
                });
            }
            None => drop(supervisor_rx),
        }
        let git = Arc::new(ai_chatrooms::worktree::Git::new(
            git_env.unwrap_or_else(|| providers.env()),
            ai_chatrooms::process::ProcessManager::without_watchdog(store.process_log()),
        ));
        let parts = CoreParts::new(
            "AI Chatrooms test",
            "0.0.0",
            store,
            hub_handle,
            supervisors,
            providers,
            events,
        )
        .with_git(git)
        .with_fanout(fanout);
        (Arc::new(Core::from_parts(parts)), writer)
    });
    (core, writer, dir)
}

/// Valid arguments for each command, with the camelCase names of design 8.2.
fn valid_args(command: &str) -> Value {
    match command {
        "app_info" | "list_rooms" => json!({}),
        "list_providers" => json!({ "refresh": false }),
        "create_room" => json!({ "spec": new_room_spec() }),
        "get_room" => json!({ "roomId": ROOM }),
        "read_messages" => json!({ "roomId": ROOM, "afterSeq": null, "limit": null }),
        "post_message" => json!({ "roomId": ROOM, "draft": draft_json() }),
        "retry_member" => json!({ "memberId": REVIEWER }),
        // M2 (docs/design-m2.md, section 11.1).
        "add_member" => json!({ "roomId": ROOM, "member": {
            "agent": new_room_spec()["agents"][0].clone(),
            "catchUp": { "kind": "none", "count": 0 }
        } }),
        "answer_close" => json!({ "roomId": ROOM, "accept": false }),
        "continue_message" => json!({ "roomId": ROOM, "seq": 1 }),
        "decide_message" => json!({ "roomId": ROOM, "seq": 1,
            "decision": { "action": "refuse", "reason": "done" } }),
        "delete_template" | "get_template" => json!({ "id": "t1" }),
        "delete_worktree" => json!({ "memberId": REVIEWER, "force": false }),
        "inspect_repo" => json!({ "path": "/repo" }),
        "list_models" => json!({ "provider": FAKE, "refresh": false }),
        "list_templates" => json!({}),
        "mark_room_read" => json!({ "roomId": ROOM, "seq": 1 }),
        "read_room_events" => json!({ "roomId": ROOM, "afterId": null, "limit": null }),
        "remove_member" | "worktree_status" => json!({ "memberId": REVIEWER }),
        "room_template" => json!({ "roomId": ROOM }),
        "save_template" => json!({ "name": "t", "spec": new_room_spec(), "replace": false }),
        "set_room_state" => json!({ "roomId": ROOM, "action": "pause" }),
        "update_room" => json!({ "roomId": ROOM, "patch": { "brief": "b", "settings": null } }),
        // #500 (`docs/design-m3.md`, section 19).
        "set_room_full_auto" => json!({ "roomId": ROOM, "on": true, "expected": false }),
        // M3 (`docs/design-m3.md`, section 13.1).
        "answer_approval" => json!({ "approvalId": "a1", "answer": { "kind": "allow_once" } }),
        "compact_member" => json!({ "memberId": REVIEWER, "keep": null }),
        "describe_session" => json!({ "provider": FAKE, "sessionId": "s1" }),
        "edit_member" => json!({ "memberId": REVIEWER, "settings": {
            "role": "r", "prompt": "", "model": null, "effort": null,
            "permissionPreset": "full_auto", "contextPolicy": "compact", "compactThreshold": 75 },
            "expectedPreset": "full_auto" }),
        "get_agent_defaults" | "list_approvals" => json!({}),
        "get_member_settings"
        | "list_approval_rules"
        | "restart_member"
        | "start_fresh"
        | "stop_turn" => {
            json!({ "memberId": REVIEWER })
        }
        "list_sessions" => json!({ "roomId": ROOM, "provider": FAKE }),
        "read_transcript" => json!({ "memberId": REVIEWER, "beforeTurnId": null, "limit": null }),
        "revoke_approval_rule" => json!({ "ruleId": "a1" }),
        "set_agent_defaults" => json!({ "defaults": {
            "permissionPreset": "edit_worktree", "workerPolicy": "compact",
            "moderatorPolicy": "restart", "compactThreshold": 75, "worktree": false },
            "expectedPreset": "edit_worktree" }),
        // M4 (`docs/design-m4.md`, section 14.1).
        "choose_cli_path" | "clear_cli_path" => json!({ "provider": FAKE }),
        "delete_room" => json!({ "roomId": ROOM }),
        "export_room" => json!({ "roomId": ROOM, "format": "markdown" }),
        "get_data_info"
        | "get_notification_settings"
        | "get_provider_settings"
        | "get_room_defaults"
        | "send_test_notification" => json!({}),
        "reveal_data_dir" => json!({ "which": "logs" }),
        "set_notification_settings" => json!({ "settings": {
            "approval": true, "agentError": true, "guardrail": true, "quiet": false,
            "apiKeyRoute": true } }),
        "set_provider_settings" => json!({ "settings": { "apiKeyFallback": {} } }),
        // Issue #357. Off: a known provider, and nothing turns the key on.
        "set_api_key_fallback" => json!({ "provider": FAKE, "on": false }),
        "set_room_defaults" => json!({ "settings": {
            "depthCap": 8, "turnsPerAgentPerHour": 30, "concurrentTurns": 2, "turnBudget": null,
            "duplicateWindowSecs": 60, "routingTimeoutSecs": 120,
            "moderatorTurnsPerHour": 120, "waitingPerAgent": 5 } }),
        // Issue #370.
        "get_repo_trust" => json!({ "path": "/repo" }),
        "set_repo_trust" => json!({ "path": "/repo", "trusted": false }),
        // M5 (`docs/design-m5.md`, section 9.1).
        "set_moderator" => json!({ "roomId": ROOM, "moderator": {
            "name": "moderator",
            "settings": { "provider": FAKE, "model": null, "effort": null,
                "prompt": "Route the work.", "contextPolicy": null, "compactThreshold": null } } }),
        // #459 (`docs/design-agent-view.md`, section 4.1).
        "get_agent" => json!({ "memberId": REVIEWER }),
        "read_turn" => json!({ "memberId": REVIEWER, "turnId": "t1", "afterIdx": null }),
        // #490 (`docs/design-agent-view.md`, section 4.6).
        "read_turn_row" => json!({ "memberId": REVIEWER, "turnId": "t1", "idx": 0 }),
        // #493 (`docs/design-agent-view.md`, section 4.1).
        "send_open_part" => json!({ "memberId": REVIEWER }),
        // The updater (`docs/design-updater.md`, section 4.2).
        "cancel_update"
        | "check_for_update"
        | "delete_database_copies"
        | "dismiss_update_result"
        | "get_update_status"
        | "open_release_page"
        | "start_update" => json!({}),
        "confirm_update" => json!({ "when": "now" }),
        "set_update_settings" => json!({ "autoCheck": true }),
        "skip_update" => json!({ "version": "0.3.0" }),
        // Phone issue 0.2 (`docs/design-phone.md`, sections 5.4 and 15).
        "begin_pairing" | "cancel_pairing" | "get_remote_access" => json!({}),
        "list_folders" => json!({ "query": { "path": null } }),
        "revoke_phone" => json!({ "key": "k1" }),
        "set_remote_access" => json!({ "change": { "kind": "turn_off" } }),
        // #605: the notices file of the package.
        "third_party_notices" => json!({}),
        // #665 (`docs/design-template-files.md`, section 11).
        "import_template_file" => json!({}),
        "export_template_file" => json!({ "id": "t1" }),
        other => panic!("give the arguments of the new command {other} in valid_args"),
    }
}

/// The updater (`docs/design-updater.md`, section 4): the commands that do
/// not wait for the core. The update service is Tauri state of its own and
/// works also when the core did not start or stopped.
const UPDATE_COMMANDS_WITHOUT_CORE: &[&str] = &[
    "cancel_update",
    "check_for_update",
    "confirm_update",
    "dismiss_update_result",
    "get_update_status",
    "open_release_page",
    "skip_update",
    "start_update",
];

/// Phone issue 0.2 (`docs/design-phone.md`, section 5.4): the commands of
/// remote access. They do not wait for the core: remote access keeps its own
/// state. Phone issue 1.1 builds them.
const REMOTE_COMMANDS_WITHOUT_CORE: &[&str] = &[
    "begin_pairing",
    "cancel_pairing",
    "get_remote_access",
    "revoke_phone",
    "set_remote_access",
];

/// #605: the commands that read a file of the package and need no core.
const PACKAGE_COMMANDS_WITHOUT_CORE: &[&str] = &["third_party_notices"];

/// Checks the answer of `third_party_notices`: the text, or `not_found` in a
/// build with no notices file (each test binary).
fn assert_notices_answer(name: &str, answer: Result<Value, Value>) {
    match answer {
        Ok(text) => assert_command_result(name, &text),
        Err(error) => assert_eq!(error_kind(&error), "not_found", "{name}: {error}"),
    }
}

/// Checks the answer of a command of remote access with no service (the
/// core did not start, or starts no remote access): `get_remote_access`
/// gives the state, and each other command `unavailable` (phone issue 1.1).
fn assert_remote_without_service(name: &str, answer: Result<Value, Value>) {
    if name == "get_remote_access" {
        let view = answer.unwrap();
        assert!(view["state"]["kind"].is_string(), "{name}: {view}");
        assert!(view["pairing"].is_null(), "{name}: {view}");
        return;
    }
    let error = answer.unwrap_err();
    assert_eq!(error_kind(&error), "unavailable", "{name}: {error}");
}

/// Checks the answer of a command of [`UPDATE_COMMANDS_WITHOUT_CORE`] when
/// the core did not start (issue U5): the status, a command that needs no
/// core, or a refusal (`unavailable`: no core or not configured; `invalid`:
/// not in this state). Never `startup` or `internal`.
fn assert_update_answer_without_core(name: &str, answer: Result<Value, Value>) {
    match (name, answer) {
        ("get_update_status", Ok(status)) => {
            assert_command_result(name, &status);
            // The switch cannot be read with no core: no request.
            assert_eq!(status["autoCheck"], false, "{status}");
        }
        ("dismiss_update_result" | "open_release_page", Ok(value)) => {
            assert_eq!(value, Value::Null, "{name}");
        }
        ("check_for_update" | "start_update" | "skip_update", Err(error)) => {
            assert_eq!(error_kind(&error), "unavailable", "{name}: {error}");
        }
        ("confirm_update" | "cancel_update", Err(error)) => {
            assert_eq!(error_kind(&error), "invalid", "{name}: {error}");
        }
        (name, answer) => panic!("{name}: an answer that no rule permits: {answer:?}"),
    }
}

/// M5 (`docs/design-m5.md`, section 13.1): a create needs a moderator.
fn new_room_spec() -> Value {
    json!({
        "name": "parser",
        "brief": "Write a parser.",
        "repoPath": "/repo",
        "agents": [{
            "name": "impl", "role": "implementer", "provider": FAKE,
            "model": null, "effort": null, "prompt": "You write code."
        }],
        "moderator": {
            "name": "moderator",
            "settings": {
                "provider": FAKE, "model": null, "effort": null,
                "prompt": "You keep the order."
            }
        }
    })
}

fn draft_json() -> Value {
    json!({ "to": ["impl"], "body": "Start now.", "kind": null, "replyTo": null })
}

/// Listens to the event `name` and gives each payload as JSON.
fn listen(app: &Unstarted, name: &str) -> mpsc::Receiver<Value> {
    let (tx, rx) = mpsc::channel();
    app.on(name.to_owned(), move |event| {
        let payload: Value = serde_json::from_str(event.payload()).unwrap_or(Value::Null);
        // The receiver can be gone at the end of a test. Never panic in a
        // listener: Tauri calls it with its lock held.
        let _ = tx.send(payload);
    });
    rx
}

// ---------------------------------------------------------------------------
// The scaffold: startup, ACL and registration.
// ---------------------------------------------------------------------------

/// `state::start_in` takes the provider options (#58): this test gives the
/// options of the fake providers, so no login shell runs. The other tests use
/// `build_core`.
#[test]
fn startup_sends_core_ready_and_app_info_returns_the_same_value() {
    let early = Unstarted::new();
    let data_dir = tempfile::tempdir().unwrap();

    let ready_rx = listen(&early, CORE_READY);
    let (app, window) = early.into_app();

    tauri::async_runtime::block_on(state::start_in(
        app.handle(),
        data_dir.path(),
        // No login shell in a test: an empty environment, no provider.
        ProviderOptions::for_fake_providers(BTreeMap::new(), &[]),
    ));

    assert!(data_dir.path().join(store::DATABASE_FILE).is_file());

    let event = ready_rx.recv_timeout(Duration::from_secs(5)).unwrap();
    let package = app.package_info();
    let expected = json!({
        "name": package.name,
        "version": package.version.to_string(),
        "schemaVersion": last_migration_version(),
    });
    assert_eq!(event, expected);

    assert_eq!(invoke(&window, "app_info"), Ok(expected));
}

#[test]
fn app_info_returns_a_startup_error_when_the_store_does_not_open() {
    let app = app();
    let window = main_window(&app);

    // A regular file where the data directory must be. The store cannot create
    // its directory there.
    let blocker = tempfile::NamedTempFile::new().unwrap();
    tauri::async_runtime::block_on(state::start_in(
        app.handle(),
        blocker.path(),
        // No login shell in a test: an empty environment, no provider.
        ProviderOptions::for_fake_providers(BTreeMap::new(), &[]),
    ));

    let error = invoke(&window, "app_info").unwrap_err();
    assert_eq!(error["kind"], "startup");
    assert!(error["message"].as_str().unwrap().contains("did not start"));
}

/// The updater, issues U1 and U5 (`docs/design-updater.md`, sections 3,
/// 4.2 and 5.2): the status says that the build is not configured, the
/// switch is real and sends `update://changed` with the state of the
/// service, and each other command answers from the service. No command
/// sends a request or opens a browser.
#[test]
fn the_update_commands_give_the_status_the_switch_and_the_refusals() {
    let early = Unstarted::new();
    let data_dir = tempfile::tempdir().unwrap();
    let changed = listen(&early, UPDATE_CHANGED);
    let (app, window) = early.into_app();

    // Before the start of the core: a status, with the switch off.
    let before = invoke(&window, "get_update_status").unwrap();
    assert_update_answer_without_core("get_update_status", Ok(before));

    tauri::async_runtime::block_on(state::start_in(
        app.handle(),
        data_dir.path(),
        ProviderOptions::for_fake_providers(BTreeMap::new(), &[]),
    ));

    // The service starts after `core://ready`: it reads the switch and
    // sends its state.
    let started = changed.recv_timeout(LIMIT).unwrap();
    assert_eq!(
        started["autoCheck"],
        ai_chatrooms::model::DEFAULT_UPDATE_AUTO_CHECK,
        "{started}"
    );
    let status = invoke(&window, "get_update_status").unwrap();
    assert_eq!(status, started);
    assert_command_result("get_update_status", &status);
    assert_eq!(
        status,
        json!({
            "currentVersion": app.package_info().version.to_string(),
            "configured": false,
            "autoCheck": ai_chatrooms::model::DEFAULT_UPDATE_AUTO_CHECK,
            "lastCheck": null,
            "offer": null,
            "phase": { "kind": "idle" },
            "error": null,
            "lastInstall": null,
            "system": status["system"],
        })
    );
    assert!(
        ["macos", "windows", "linux", "other"].contains(&status["system"].as_str().unwrap()),
        "{status}"
    );

    // The switch keeps the skipped version (section 4.2).
    let core = app.state::<CoreState>().current().unwrap();
    let skipped = UpdateSettings {
        auto_check: true,
        skipped_version: Some("0.3.0".to_owned()),
    };
    tauri::async_runtime::block_on(core.store().set_update_settings(&skipped)).unwrap();

    for on in [false, true, false] {
        assert_eq!(
            invoke_with(&window, "set_update_settings", json!({ "autoCheck": on })),
            Ok(Value::Null)
        );
        let event = changed.recv_timeout(LIMIT).unwrap();
        assert_ts(&event, &event_payload_types()[UPDATE_CHANGED]);
        assert_eq!(event["autoCheck"], on, "{event}");
        let read = invoke(&window, "get_update_status").unwrap();
        assert_eq!(read, event);
        let stored = tauri::async_runtime::block_on(core.store().update_settings()).unwrap();
        assert_eq!(
            stored,
            UpdateSettings {
                auto_check: on,
                ..skipped.clone()
            }
        );
    }

    // With the core: a build that is not configured refuses a check and a
    // download; with no offer and no download the other steps are refused.
    for (name, kind) in [
        ("check_for_update", "unavailable"),
        ("start_update", "unavailable"),
        ("confirm_update", "invalid"),
        ("cancel_update", "invalid"),
        ("skip_update", "invalid"),
    ] {
        let error = invoke_with(&window, name, valid_args(name)).unwrap_err();
        assert_eq!(error_kind(&error), kind, "{name}: {error}");
    }
    assert!(
        changed.try_recv().is_err(),
        "a refusal sent update://changed"
    );
    assert_eq!(invoke(&window, "dismiss_update_result"), Ok(Value::Null));
    let dismissed = changed.recv_timeout(LIMIT).unwrap();
    assert_eq!(dismissed["lastInstall"], Value::Null, "{dismissed}");
    assert_eq!(invoke(&window, "open_release_page"), Ok(Value::Null));
    let calls = app.state::<update_stand_ins::Calls>();
    assert_eq!(
        calls.opened(),
        vec![ai_chatrooms::update::RELEASE_PAGE_URL.to_owned()]
    );
    assert_eq!(calls.source_calls(), 0, "the source got a call");
}

#[test]
fn the_capability_denies_a_command_that_it_does_not_grant() {
    let app = app();
    let window = main_window(&app);

    // The app has an ACL manifest (`build.rs`), so Tauri checks the ACL before
    // it looks for the command. Without the manifest, the command handler runs
    // and the error is only "Command not_a_command not found".
    let error = invoke(&window, "not_a_command").unwrap_err();
    assert!(
        error
            .as_str()
            .unwrap()
            .starts_with("not_a_command not allowed"),
        "the ACL rejects the request: {error}"
    );
    assert!(is_tauri_rejection("not_a_command", &error));
}

/// A command with a handler that is not in `command_list.rs`.
#[tauri::command]
fn unlisted_command() -> &'static str {
    "the handler ran"
}

#[test]
fn the_acl_rejects_a_registered_command_that_is_not_in_the_list() {
    // The handler has the command, but `build.rs` made no permission for it.
    // The ACL thus rejects it before the handler runs.
    let app = app_with(tauri::generate_handler![unlisted_command]);
    let window = main_window(&app);
    let error = invoke(&window, "unlisted_command").unwrap_err();
    assert!(is_acl_rejection("unlisted_command", &error), "{error}");
}

/// #605: the command takes no argument and reads the notices file of the
/// resources. A test binary has no notices file next to it, so the answer is
/// `not_found`; a text must have the type of the wrapper.
#[test]
fn third_party_notices_gives_the_text_or_not_found() {
    let app = app();
    let window = main_window(&app);
    assert_notices_answer(
        "third_party_notices",
        invoke(&window, "third_party_notices"),
    );
}

#[test]
fn app_info_payload_matches_the_typescript_binding_fields() {
    // The UI reads these field names (src/bindings/AppInfo.ts).
    let info = AppInfo {
        name: "n".into(),
        version: "v".into(),
        schema_version: 1,
    };
    let value = serde_json::to_value(info).unwrap();
    assert_command_result("app_info", &value);
}

#[test]
fn a_panic_in_the_startup_task_fails_the_startup() {
    let app = app();
    let window = main_window(&app);

    // Without the guard, the status stays "starting" and each command waits
    // forever.
    tauri::async_runtime::block_on(state::run_guarded(app.handle().clone(), async {
        panic!("a startup step failed");
    }));

    let error = invoke(&window, "app_info").unwrap_err();
    assert_eq!(error["kind"], "startup");
    assert!(
        error["message"]
            .as_str()
            .unwrap()
            .contains("the startup task stopped"),
        "{error}"
    );
}

#[test]
fn main_capability_grants_no_app_command() {
    // build.rs grants the app commands in the generated `commands.json`. A grant
    // by hand in `main.json` is a second list that can disagree.
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/capabilities/main.json");
    let capability: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    // An entry is a string, or an object with an `identifier` and a scope.
    let app_permissions: Vec<&str> = capability["permissions"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|permission| {
            permission
                .as_str()
                .or_else(|| permission["identifier"].as_str())
        })
        .filter(|permission| !permission.contains(':'))
        .collect();
    assert!(
        app_permissions.is_empty(),
        "capabilities/main.json must not grant app commands: {app_permissions:?}. Add the command to src/command_list.rs."
    );
}

/// The app has one window. The ACL of Tauri gives each app command to the main
/// window only: a window with another label, also a label of the agent
/// windows of an earlier version (`agent-<member id>`), gets an ACL
/// rejection. The core failed at its start, so a command that the ACL lets
/// through answers `startup` and changes nothing.
#[test]
fn only_the_main_window_can_call_an_app_command() {
    let app = app();
    let main = main_window(&app);
    let others = ["agent-m1", "other"].map(|label| {
        WebviewWindowBuilder::new(&app, label, Default::default())
            .build()
            .unwrap()
    });
    app.state::<CoreState>().set_failed("the disk is full");
    for name in commands::COMMAND_NAMES {
        for other in &others {
            let error = invoke_with(other, name, valid_args(name)).unwrap_err();
            assert!(
                is_acl_rejection(name, &error),
                "window {}, {name}: {error}",
                other.label()
            );
        }
        if UPDATE_COMMANDS_WITHOUT_CORE.contains(name) {
            assert_update_answer_without_core(name, invoke_with(&main, name, valid_args(name)));
            continue;
        }
        if REMOTE_COMMANDS_WITHOUT_CORE.contains(name) {
            assert_remote_without_service(name, invoke_with(&main, name, valid_args(name)));
            continue;
        }
        if PACKAGE_COMMANDS_WITHOUT_CORE.contains(name) {
            assert_notices_answer(name, invoke_with(&main, name, valid_args(name)));
            continue;
        }
        let error = invoke_with(&main, name, valid_args(name)).unwrap_err();
        assert_eq!(
            error_kind(&error),
            "startup",
            "main window, {name}: {error}"
        );
    }
}

#[test]
fn each_listed_command_is_registered_and_granted() {
    // The core of `build_core` uses the options of the fake providers, so no
    // login shell runs.
    let harness = Harness::new(None, None);
    let window = &harness.window;

    // Each command runs with no arguments against a core in a temporary
    // directory, so it has no effect outside this test. A command with
    // arguments fails on the missing arguments, and a command can fail on its
    // own, for example with "room not found". Only a rejection by Tauri itself
    // shows a missing grant or a missing handler.
    for name in commands::COMMAND_NAMES {
        if let Err(error) = invoke(window, name) {
            assert!(
                !is_tauri_rejection(name, &error),
                "command {name} is not granted or not registered: {error}"
            );
        }
    }
}

#[test]
fn the_handler_build_rs_and_commands_ts_have_the_same_commands() {
    let handler: BTreeSet<String> = commands::COMMAND_NAMES
        .iter()
        .map(|name| (*name).to_owned())
        .collect();

    // build.rs makes its list from command_list.rs, as `handler()` does, and
    // writes a grant for each command into the generated capability.
    let build = fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/build.rs")).unwrap();
    assert!(
        build.contains("include!(\"src/command_list.rs\")"),
        "build.rs does not read command_list.rs"
    );
    let generated: Value = serde_json::from_str(
        &fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/capabilities/commands.json"
        ))
        .unwrap(),
    )
    .unwrap();
    let granted: BTreeSet<String> = generated["permissions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|permission| {
            permission
                .as_str()
                .unwrap()
                .strip_prefix("allow-")
                .unwrap()
                .replace('-', "_")
        })
        .collect();
    assert_eq!(
        granted, handler,
        "build.rs grants other commands than handler() registers"
    );

    let code = strip_comments(&read_repo_file("src/core/commands.ts"));
    let wrapped: BTreeSet<String> = ts_const_object(&code, "COMMANDS").into_values().collect();
    assert_eq!(
        wrapped, handler,
        "COMMANDS in src/core/commands.ts differs from handler()"
    );

    // Each command has a typed wrapper whose result type the tests check.
    let typed: BTreeSet<String> = command_result_types().into_keys().collect();
    assert_eq!(
        typed, handler,
        "a command has no `call<T>` wrapper in src/core/commands.ts"
    );
}

/// M2 wave 0 (issue #213): each new command calls its body. The issues
/// #215, #218 and #219 built the steps, so each command gives its real
/// answer. A later M2 issue changes the case of its command here.
#[test]
fn each_m2_command_gives_the_answer_of_wave_0() {
    let harness = Harness::with(HubMode::Real, None);
    let core = &*harness.core;
    let room = || RoomId::from(ROOM);
    let reviewer = || MemberId::from(REVIEWER);
    let mut spec: NewRoom = serde_json::from_value(new_room_spec()).unwrap();
    // The check of a template reads the repository path.
    spec.repo_path = harness.dir.path().to_string_lossy().into_owned();
    harness.block_on(async {
        // #218: the lifecycle commands answer from the real hub
        // (`tests/hub_lifecycle.rs` tests each rule).
        let patch = RoomPatch {
            brief: Some("b".into()),
            settings: None,
        };
        let summary = commands::update_room_with(core, room(), patch)
            .await
            .unwrap();
        assert_eq!(summary.brief, "b");
        let paused = commands::set_room_state_with(core, room(), RoomAction::Pause)
            .await
            .unwrap();
        assert_eq!(paused.state, RoomState::Paused);
        let error = commands::set_room_state_with(core, room(), RoomAction::Pause)
            .await
            .unwrap_err();
        assert_eq!(error.kind, ErrorKind::Invalid, "{error:?}");
        commands::set_room_state_with(core, room(), RoomAction::Resume)
            .await
            .unwrap();
        // A name of the room is refused with `invalid`.
        let taken = NewMember {
            agent: NewAgent {
                name: "reviewer".into(),
                ..spec.agents[0].clone()
            },
            catch_up: CatchUp::default(),
            adopt: None,
        };
        let error = commands::add_member_with(core, room(), taken)
            .await
            .unwrap_err();
        assert_eq!(error.kind, ErrorKind::Invalid, "{error:?}");
        let member = NewMember {
            agent: NewAgent {
                name: "docs".into(),
                ..spec.agents[0].clone()
            },
            catch_up: CatchUp::default(),
            adopt: None,
        };
        let docs = commands::add_member_with(core, room(), member)
            .await
            .unwrap();
        assert_eq!(docs.name, "docs");
        let docs_id = docs.id;
        commands::remove_member_with(core, docs_id.clone())
            .await
            .unwrap();
        let error = commands::remove_member_with(core, docs_id.clone())
            .await
            .unwrap_err();
        assert_eq!(error.kind, ErrorKind::NotFound, "{error:?}");
        commands::mark_room_read_with(core, room(), 1)
            .await
            .unwrap();
        // #219 builds the moderator flow. Message 1 of the room is
        // addressed, and the room has no close proposal.
        let decision = DecisionDraft::Refuse {
            reason: Some("done".into()),
        };
        let refused = [
            (
                "decide_message",
                commands::decide_message_with(core, room(), 1, decision)
                    .await
                    .map(drop),
                // M5 (`docs/design-m5.md`, section 9.4): the new text of
                // `NotUndecided`.
                "does not wait for a decision",
            ),
            (
                "continue_message",
                commands::continue_message_with(core, room(), 1)
                    .await
                    .map(drop),
                "not capped",
            ),
            (
                "answer_close",
                commands::answer_close_with(core, room(), true)
                    .await
                    .map(drop),
                "no open close proposal",
            ),
        ];
        for (name, answer, text) in refused {
            let error = answer.expect_err(name);
            assert_eq!(error.kind, ErrorKind::Invalid, "{name}: {error:?}");
            assert!(error.message.contains(text), "{name}: {error:?}");
        }
        // #215 builds the store: the room events of the lifecycle commands
        // above, in order.
        let all = commands::read_room_events_with(core, room(), None, None, None)
            .await
            .unwrap();
        // #260: `beforeId` gives the page before an event, in `id` order.
        // `afterId` and `beforeId` together are `invalid`.
        let last = all.last().map(|event| event.id);
        let before = commands::read_room_events_with(core, room(), None, last, Some(2))
            .await
            .unwrap();
        assert_eq!(before, all[all.len() - 3..all.len() - 1].to_vec());
        let both = commands::read_room_events_with(core, room(), Some(0), last, None).await;
        assert_eq!(both.unwrap_err().kind, ErrorKind::Invalid);
        let kinds: Vec<RoomEventKind> = all.into_iter().map(|event| event.kind).collect();
        assert_eq!(
            kinds,
            vec![
                RoomEventKind::BriefChanged,
                RoomEventKind::Paused {
                    reason: PauseReason::Human
                },
                RoomEventKind::Resumed,
                RoomEventKind::MemberJoined {
                    member: docs_id.clone(),
                    catch_up: CatchUpKind::None,
                    adopted: false,
                },
                RoomEventKind::MemberLeft { member: docs_id },
            ]
        );
        // #215: the templates.
        assert_eq!(commands::list_templates_with(core).await.unwrap(), vec![]);
        let missing = TemplateId::from("t1");
        for answer in [
            commands::get_template_with(core, missing.clone())
                .await
                .map(drop),
            commands::delete_template_with(core, missing).await,
        ] {
            assert_eq!(answer.unwrap_err().kind, ErrorKind::NotFound);
        }
        let saved = commands::save_template_with(core, " t ".into(), spec.clone(), false)
            .await
            .unwrap();
        assert_eq!(saved.name, "t");
        assert_eq!(
            commands::list_templates_with(core).await.unwrap(),
            vec![saved.clone()]
        );
        let template = commands::get_template_with(core, saved.id.clone())
            .await
            .unwrap();
        assert_eq!(template.spec, spec);
        // The same name with another case: `invalid` with no replace.
        let error = commands::save_template_with(core, "T".into(), spec.clone(), false)
            .await
            .unwrap_err();
        assert_eq!(error.kind, ErrorKind::Invalid, "{error:?}");
        let error = commands::save_template_with(core, "  ".into(), spec.clone(), false)
            .await
            .unwrap_err();
        assert_eq!(error.kind, ErrorKind::Invalid, "{error:?}");
        commands::delete_template_with(core, saved.id)
            .await
            .unwrap();
        // `save_template` checks the spec before the store.
        let mut bad = spec.clone();
        bad.agents.clear();
        let error = commands::save_template_with(core, "t".into(), bad, false)
            .await
            .unwrap_err();
        assert_eq!(error.kind, ErrorKind::Invalid, "{error:?}");

        // A template saves also when its folder is missing. `create_room`
        // refuses the same spec.
        let missing = NewRoom {
            name: "gone".into(),
            repo_path: harness.dir.path().join("gone").to_string_lossy().into(),
            ..spec.clone()
        };
        let saved = commands::save_template_with(core, "gone".into(), missing.clone(), false)
            .await
            .unwrap();
        let template = commands::get_template_with(core, saved.id).await.unwrap();
        assert_eq!(template.spec, missing);
        let error = commands::create_room_with(core, template.spec)
            .await
            .unwrap_err();
        assert_eq!(error.kind, ErrorKind::Invalid, "{error:?}");
        assert!(error.message.contains("does not exist"), "{error:?}");

        // `room_template` reads the store only.
        let template = commands::room_template_with(core, room()).await.unwrap();
        assert_eq!(template.name, "billing");
        let names: Vec<&str> = template.agents.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, ["impl", "reviewer"]);

        // The git stubs: a folder is not a repository, and a member of M1 has
        // no worktree.
        let repo = commands::inspect_repo_with(core, "/repo".into())
            .await
            .unwrap();
        assert!(!repo.is_git);
        assert!(repo.missing);
        assert!(repo.error.is_some());
        for answer in [
            commands::worktree_status_with(core, reviewer())
                .await
                .map(drop),
            commands::delete_worktree_with(core, reviewer(), false).await,
        ] {
            let error = answer.unwrap_err();
            assert_eq!(error.kind, ErrorKind::Invalid, "{error:?}");
            assert!(error.message.contains("has no worktree"), "{error:?}");
        }

        // The harness has no supervisor task. The manager answers
        // `NotImplemented` (tests/supervisor.rs).
        let error = commands::list_models_with(core, ProviderId::from(FAKE), false)
            .await
            .unwrap_err();
        assert_eq!(error.kind, ErrorKind::Unavailable, "{error:?}");
    });
}

/// Issue #225: `create_room` and `add_member` refuse an agent with a
/// worktree when the repository path is not a git repository, before the
/// hub gets the agent (`docs/design-m2.md`, section 10). The unit test in
/// `commands/worktrees.rs` tests the top-level rule.
#[test]
fn a_worktree_needs_a_git_repository_before_the_hub_gets_the_agent() {
    let harness = Harness::with(HubMode::Real, None);
    let core = &*harness.core;
    let mut spec: NewRoom = serde_json::from_value(new_room_spec()).unwrap();
    // A temporary folder that is not a git repository.
    spec.repo_path = harness.dir.path().to_string_lossy().into_owned();
    harness.block_on(async {
        let mut with_tree = spec.clone();
        with_tree.agents[0].worktree = true;
        let error = commands::create_room_with(core, with_tree)
            .await
            .unwrap_err();
        assert_eq!(error.kind, ErrorKind::Invalid, "{error:?}");
        assert!(error.message.contains("not a git repository"), "{error:?}");
        // With no worktree, the same folder is accepted.
        commands::create_room_with(core, spec.clone())
            .await
            .unwrap();

        // The room of the seed has the path /repo, which is not a folder.
        let member = |worktree: bool| NewMember {
            agent: NewAgent {
                name: "docs".into(),
                worktree,
                ..spec.agents[0].clone()
            },
            catch_up: CatchUp::default(),
            adopt: None,
        };
        // On Windows `/repo` is not an absolute path. The hub does not
        // check the stored path of a room again, so the command refuses it
        // with the same text.
        let error = commands::add_member_with(core, RoomId::from(ROOM), member(true))
            .await
            .unwrap_err();
        assert_eq!(error.kind, ErrorKind::Invalid, "{error:?}");
        assert!(
            error.message.contains("not a folder that exists"),
            "{error:?}"
        );
        // The refused agent did not take its name.
        let docs = commands::add_member_with(core, RoomId::from(ROOM), member(false))
            .await
            .unwrap();
        assert_eq!(docs.name, "docs");
    });
}

/// The variables of a git run with no configuration of the user: a throwaway
/// `HOME`, no system or global configuration, and `GIT_CEILING_DIRECTORIES`
/// at `root`, so that a temporary folder inside a repository cannot change
/// the result (as `worktree/tests.rs`).
fn isolated_git_vars(root: &Path) -> BTreeMap<std::ffi::OsString, std::ffi::OsString> {
    let home = root.join("home");
    fs::create_dir_all(&home).unwrap();
    let global = root.join("gitconfig");
    fs::write(&global, "").unwrap();
    [
        ("PATH", std::env::var_os("PATH").unwrap_or_default()),
        ("HOME", home.into_os_string()),
        ("GIT_CONFIG_NOSYSTEM", "1".into()),
        ("GIT_CONFIG_GLOBAL", global.into_os_string()),
        ("GIT_CEILING_DIRECTORIES", root.as_os_str().to_owned()),
    ]
    .into_iter()
    .map(|(name, value)| (name.into(), value))
    .collect()
}

/// Review of PR #251, P2-3: the check of `create_room` with a real git
/// repository. The top-level folder and a symbolic link to it are accepted
/// (the rule of `Git::ensure`). A folder inside the repository and the
/// `.git` folder are refused.
#[test]
fn a_worktree_is_accepted_only_in_the_top_level_folder_of_a_real_repository() {
    let scratch = tempfile::tempdir().unwrap();
    let root = ai_chatrooms::process::platform::canonicalize(scratch.path()).unwrap();
    let vars = isolated_git_vars(&root);
    let repo = root.join("repo");
    fs::create_dir_all(repo.join("src")).unwrap();
    let init = std::process::Command::new("git")
        .arg("-C")
        .arg(&repo)
        .args(["init", "--quiet"])
        .env_clear()
        .envs(&vars)
        .status()
        .unwrap();
    assert!(init.success(), "git init failed");

    let harness = Harness::with_git_env(Arc::new(AgentEnv::from_vars(vars)));
    let core = &*harness.core;
    let spec_at = |path: &Path, name: &str| {
        let mut spec: NewRoom = serde_json::from_value(new_room_spec()).unwrap();
        name.clone_into(&mut spec.name);
        spec.repo_path = path.to_string_lossy().into_owned();
        spec.agents[0].worktree = true;
        spec
    };
    harness.block_on(async {
        commands::create_room_with(core, spec_at(&repo, "top"))
            .await
            .unwrap();
        let link = root.join("link");
        // A link to a folder: on Windows a junction, which each user can make.
        platform::dir_link(&repo, &link).unwrap();
        {
            commands::create_room_with(core, spec_at(&link, "link"))
                .await
                .unwrap();
        }
        for (path, name, text) in [
            (repo.join("src"), "inner", "top-level folder"),
            (repo.join(".git"), "git-dir", "not a git repository"),
        ] {
            let error = commands::create_room_with(core, spec_at(&path, name))
                .await
                .unwrap_err();
            assert_eq!(error.kind, ErrorKind::Invalid, "{name}: {error:?}");
            assert!(error.message.contains(text), "{name}: {error:?}");
        }
    });
}

// ---------------------------------------------------------------------------
// The state of the core: starting, failed, stopping.
// ---------------------------------------------------------------------------

#[test]
fn a_command_waits_until_the_core_is_ready() {
    let app = app();
    let window = main_window(&app);
    let (tx, rx) = mpsc::channel();
    let caller = window.clone();
    std::thread::spawn(move || {
        let _ = tx.send(invoke_with(&caller, "list_rooms", json!({})));
    });
    // The core is still starting: no answer.
    assert!(rx.recv_timeout(Duration::from_millis(300)).is_err());

    let (core, _writer, _dir) = build_core(&app, HubMode::Stopped, None);
    app.state::<CoreState>().set_ready(core);
    let rooms = rx.recv_timeout(LIMIT).unwrap().unwrap();
    assert_eq!(rooms, fixture("list_rooms"));
}

#[test]
fn each_command_rejects_with_startup_when_the_startup_failed() {
    let app = app();
    let window = main_window(&app);
    app.state::<CoreState>().set_failed("the disk is full");
    for name in commands::COMMAND_NAMES {
        if UPDATE_COMMANDS_WITHOUT_CORE.contains(name) {
            assert_update_answer_without_core(name, invoke_with(&window, name, valid_args(name)));
            continue;
        }
        if REMOTE_COMMANDS_WITHOUT_CORE.contains(name) {
            assert_remote_without_service(name, invoke_with(&window, name, valid_args(name)));
            continue;
        }
        if PACKAGE_COMMANDS_WITHOUT_CORE.contains(name) {
            assert_notices_answer(name, invoke_with(&window, name, valid_args(name)));
            continue;
        }
        let error = invoke_with(&window, name, valid_args(name)).unwrap_err();
        assert_eq!(error_kind(&error), "startup", "{name}: {error}");
        assert!(
            error["message"]
                .as_str()
                .unwrap()
                .contains("the disk is full"),
            "{name}: {error}"
        );
    }
}

#[test]
fn during_shutdown_each_command_gets_a_defined_error() {
    // No hub task and no supervisor task: both stopped. The store is closed,
    // as at the exit of the app.
    let harness = Harness::new(None, None);
    harness.block_on(harness.core.store().close());

    for name in [
        "app_info",
        "list_rooms",
        "get_room",
        "read_messages",
        "create_room",
        "post_message",
        "retry_member",
    ] {
        let error = harness.invoke(name, valid_args(name)).unwrap_err();
        assert_eq!(error_kind(&error), "unavailable", "{name}: {error}");
        // A read of the closed store says why. A stopped actor keeps the
        // text of its error.
        if !["create_room", "post_message", "retry_member"].contains(&name) {
            assert_eq!(error["message"], "the core is stopping", "{name}: {error}");
        }
    }
    // The provider service holds its statuses in memory.
    assert!(
        harness
            .invoke("list_providers", valid_args("list_providers"))
            .is_ok()
    );
}

/// M4 (`docs/design-m4.md`, sections 4.3 and 14.1): the settings keys of
/// the room defaults and of the notifications. A read with no row gives the
/// default; a write reads back. A room default out of its range is
/// `invalid` and writes nothing.
#[test]
fn the_m4_settings_commands_read_back_what_they_write() {
    let harness = Harness::new(None, None);
    let defaults = harness.invoke("get_room_defaults", json!({})).unwrap();
    let written = valid_args("set_room_defaults")["settings"].clone();
    assert_ne!(defaults, written);
    harness
        .invoke("set_room_defaults", valid_args("set_room_defaults"))
        .unwrap();
    assert_eq!(
        harness.invoke("get_room_defaults", json!({})).unwrap(),
        written
    );
    // Issue #447: `null` is no limit, for each count limit, and it reads
    // back. A negative number (also -1) is no value of the type: Tauri
    // refuses the arguments before the command runs, and nothing is written.
    let mut unlimited = written.clone();
    for key in [
        "depthCap",
        "turnsPerAgentPerHour",
        "concurrentTurns",
        "turnBudget",
        "moderatorTurnsPerHour",
        "waitingPerAgent",
    ] {
        unlimited[key] = serde_json::Value::Null;
        for negative in [-1, -2] {
            let mut bad = written.clone();
            bad[key] = json!(negative);
            let error = harness
                .invoke("set_room_defaults", json!({ "settings": bad }))
                .unwrap_err();
            let text = error.as_str().unwrap_or_default();
            assert!(
                text.starts_with("invalid args `settings`"),
                "{key} {negative}: {error}"
            );
            assert_eq!(
                harness.invoke("get_room_defaults", json!({})).unwrap(),
                written
            );
        }
    }
    harness
        .invoke("set_room_defaults", json!({ "settings": unlimited }))
        .unwrap();
    assert_eq!(
        harness.invoke("get_room_defaults", json!({})).unwrap(),
        unlimited
    );
    harness
        .invoke("set_room_defaults", valid_args("set_room_defaults"))
        .unwrap();
    let mut bad = written.clone();
    bad["depthCap"] = json!(0);
    let error = harness
        .invoke("set_room_defaults", json!({ "settings": bad }))
        .unwrap_err();
    assert_eq!(error_kind(&error), "invalid", "{error}");
    assert_eq!(
        harness.invoke("get_room_defaults", json!({})).unwrap(),
        written
    );
    // A stored value out of its range (an edit by hand) reads as the
    // default.
    harness
        .block_on(
            harness
                .core
                .store()
                .set_room_defaults(&ai_chatrooms::model::RoomSettings {
                    depth_cap: Some(0),
                    ..Default::default()
                }),
        )
        .unwrap();
    assert_eq!(
        harness.invoke("get_room_defaults", json!({})).unwrap(),
        defaults
    );

    let mut notices = valid_args("set_notification_settings")["settings"].clone();
    notices["quiet"] = json!(true);
    harness
        .invoke("set_notification_settings", json!({ "settings": notices }))
        .unwrap();
    assert_eq!(
        harness
            .invoke("get_notification_settings", json!({}))
            .unwrap(),
        notices
    );
    assert_eq!(
        harness.invoke("get_provider_settings", json!({})).unwrap(),
        json!({ "apiKeyFallback": {} })
    );
}

#[test]
fn a_database_error_rejects_with_database_and_a_text_with_no_internals() {
    let harness = Harness::new(None, None);
    // A second connection breaks the schema under the store.
    let path = harness.dir.path().join(store::DATABASE_FILE);
    harness.block_on(async {
        use sqlx::Connection;
        let options = sqlx::sqlite::SqliteConnectOptions::new().filename(&path);
        let mut connection = sqlx::SqliteConnection::connect_with(&options)
            .await
            .unwrap();
        for statement in [
            "ALTER TABLE rooms RENAME TO rooms_moved",
            "ALTER TABLE _sqlx_migrations RENAME TO migrations_moved",
        ] {
            sqlx::query(statement)
                .execute(&mut connection)
                .await
                .unwrap();
        }
        connection.close().await.unwrap();
    });
    let dir = harness.dir.path().to_string_lossy().into_owned();
    for name in ["app_info", "list_rooms", "get_room", "read_messages"] {
        let error = harness.invoke(name, valid_args(name)).unwrap_err();
        assert_eq!(error_kind(&error), "database", "{name}: {error}");
        let message = error["message"].as_str().unwrap();
        assert!(!message.contains(&dir), "{name}: {message}");
        assert!(!message.contains("rooms"), "{name}: {message}");
        assert!(!message.contains("no such table"), "{name}: {message}");
        assert!(!message.contains("migrations"), "{name}: {message}");
    }
}

// ---------------------------------------------------------------------------
// The reads.
// ---------------------------------------------------------------------------

#[test]
fn list_rooms_returns_each_room_as_the_fixture() {
    let harness = Harness::new(None, None);
    let rooms = harness.invoke("list_rooms", json!({})).unwrap();
    assert_command_result("list_rooms", &rooms);
    assert_eq!(rooms, fixture("list_rooms"));
}

#[test]
fn get_room_returns_the_members_with_their_pending_counts() {
    let harness = Harness::new(None, None);
    let snapshot = harness
        .invoke("get_room", json!({ "roomId": ROOM }))
        .unwrap();
    assert_command_result("get_room", &snapshot);
    assert_eq!(snapshot, fixture("get_room"));
}

#[test]
fn get_room_rejects_an_unknown_room_with_not_found() {
    let harness = Harness::new(None, None);
    let error = harness
        .invoke("get_room", json!({ "roomId": "room-x" }))
        .unwrap_err();
    assert_eq!(error_kind(&error), "not_found");
    assert_eq!(error["message"], "unknown room room-x");
}

#[test]
fn a_command_reads_its_arguments_by_the_camel_case_names() {
    let harness = Harness::new(None, None);
    // The snake_case name of Rust is not the name of the IPC argument.
    let error = harness
        .invoke("get_room", json!({ "room_id": ROOM }))
        .unwrap_err();
    assert!(error.as_str().unwrap().contains("roomId"), "{error}");
}

#[test]
fn read_messages_returns_the_last_messages_in_order_with_failed_for() {
    let harness = Harness::new(None, None);
    let messages = harness
        .invoke(
            "read_messages",
            json!({ "roomId": ROOM, "afterSeq": null, "limit": null }),
        )
        .unwrap();
    assert_command_result("read_messages", &messages);
    let messages = without_message_times(messages);
    assert_eq!(messages, fixture("read_messages"));
    // Message 2 has a failed delivery to the reviewer.
    assert_eq!(messages[1]["failedFor"], json!([REVIEWER]));
}

#[test]
fn read_messages_after_a_seq_returns_only_the_later_messages() {
    let harness = Harness::new(None, None);
    let all = fixture("read_messages");
    for after in 0..=3_usize {
        let messages = harness
            .invoke(
                "read_messages",
                json!({ "roomId": ROOM, "afterSeq": after, "limit": null }),
            )
            .unwrap();
        let expected = Value::Array(all.as_array().unwrap()[after..].to_vec());
        assert_eq!(
            without_message_times(messages),
            expected,
            "afterSeq {after}"
        );
    }
    // The last `limit` messages, in order.
    let messages = harness
        .invoke(
            "read_messages",
            json!({ "roomId": ROOM, "afterSeq": null, "limit": 2 }),
        )
        .unwrap();
    let expected = Value::Array(all.as_array().unwrap()[1..].to_vec());
    assert_eq!(without_message_times(messages), expected);
}

#[test]
fn read_messages_returns_at_most_the_limit_of_the_core() {
    let mut harness = Harness::new(None, None);
    let count = i64::from(READ_MESSAGES_LIMIT) + 5;
    let writer = harness.writer();
    tauri::async_runtime::block_on(async {
        writer
            .create_room(
                &room_row("room-3", "load", "", None, 3000),
                &[human_row("m-human-3", "room-3")],
            )
            .await
            .unwrap();
        for _ in 0..count {
            let message = new_message("room-3", "m-human-3", &[], MessageKind::Fyi, "x", None, 0);
            writer.append_message(&message, &[]).await.unwrap();
        }
    });
    let limit = i64::from(READ_MESSAGES_LIMIT);
    for asked in [Value::Null, json!(limit + 1), json!(u32::MAX)] {
        let messages = harness
            .invoke(
                "read_messages",
                json!({ "roomId": "room-3", "afterSeq": null, "limit": asked }),
            )
            .unwrap();
        let seqs: Vec<i64> = messages
            .as_array()
            .unwrap()
            .iter()
            .map(|message| message["seq"].as_i64().unwrap())
            .collect();
        assert_eq!(
            seqs,
            (count - limit + 1..=count).collect::<Vec<_>>(),
            "limit {asked}"
        );
    }
    let messages = harness
        .invoke(
            "read_messages",
            json!({ "roomId": "room-3", "afterSeq": 0, "limit": null }),
        )
        .unwrap();
    assert_eq!(
        messages.as_array().unwrap().len(),
        READ_MESSAGES_LIMIT as usize
    );
    assert_eq!(messages[0]["seq"], 1);
}

#[test]
fn read_messages_rejects_an_unknown_room_with_not_found() {
    let harness = Harness::new(None, None);
    let error = harness
        .invoke(
            "read_messages",
            json!({ "roomId": "room-x", "afterSeq": null, "limit": null }),
        )
        .unwrap_err();
    assert_eq!(error_kind(&error), "not_found");
}

#[test]
fn list_providers_returns_the_statuses_and_refresh_runs_a_refresh() {
    let harness = Harness::new(None, None);
    let before = serde_json::to_value(harness.core.providers().statuses()).unwrap();
    let statuses = harness
        .invoke("list_providers", json!({ "refresh": false }))
        .unwrap();
    assert_command_result("list_providers", &statuses);
    assert_eq!(statuses, before);
    assert_eq!(statuses[0]["id"], FAKE);

    let refreshed = harness
        .invoke("list_providers", json!({ "refresh": true }))
        .unwrap();
    assert_command_result("list_providers", &refreshed);
    assert_eq!(
        refreshed,
        serde_json::to_value(harness.core.providers().statuses()).unwrap()
    );
}

// ---------------------------------------------------------------------------
// The writes: the hub and the supervisor.
// ---------------------------------------------------------------------------

/// Makes the error that the hub task of a test answers. `HubError` is not
/// `Clone`, so each answer makes a new one.
type MakeHubError = fn() -> HubError;

/// A hub task that answers `CreateRoom` with `answer` and reports each spec.
fn create_room_hub(
    mut answer: impl FnMut() -> Result<RoomSnapshot, HubError> + Send + 'static,
) -> (HubAnswer, mpsc::Receiver<NewRoom>) {
    let (seen_tx, seen_rx) = mpsc::channel();
    let hub: HubAnswer = Box::new(move |command| match command {
        HubCommand::CreateRoom { spec, reply } => {
            let _ = seen_tx.send(spec);
            let _ = reply.send(answer());
        }
        // Any other command gets no answer: the caller sees "stopped".
        other => drop(other),
    });
    (hub, seen_rx)
}

/// A hub task that answers `Post` with `answer` and reports each origin and
/// draft.
fn post_hub(
    mut answer: impl FnMut() -> Result<PostReceipt, HubError> + Send + 'static,
) -> (HubAnswer, mpsc::Receiver<(PostOrigin, MessageDraft)>) {
    let (seen_tx, seen_rx) = mpsc::channel();
    let hub: HubAnswer = Box::new(move |command| match command {
        HubCommand::Post {
            origin,
            draft,
            reply,
        } => {
            let _ = seen_tx.send((origin, draft));
            let _ = reply.send(answer());
        }
        other => drop(other),
    });
    (hub, seen_rx)
}

#[test]
fn create_room_forwards_the_spec_and_returns_the_snapshot_of_the_hub() {
    let snapshot: RoomSnapshot = serde_json::from_value(fixture("create_room")).unwrap();
    let answer = snapshot.clone();
    let (hub, seen) = create_room_hub(move || Ok(answer.clone()));
    let harness = Harness::new(Some(hub), None);

    let result = harness
        .invoke("create_room", json!({ "spec": new_room_spec() }))
        .unwrap();
    assert_command_result("create_room", &result);
    assert_eq!(result, fixture("create_room"));
    let spec = seen.recv_timeout(LIMIT).unwrap();
    assert_eq!(
        spec,
        serde_json::from_value::<NewRoom>(new_room_spec()).unwrap()
    );
}

#[test]
fn create_room_maps_each_hub_error() {
    let cases: Vec<(MakeHubError, &str, Option<&str>)> = vec![
        (
            || HubError::InvalidRoom("a room with the name parser exists".into()),
            "invalid",
            Some("a room with the name parser exists"),
        ),
        (
            || HubError::Store(StoreError::Database(sqlx::Error::PoolTimedOut)),
            "database",
            Some("the room cannot store the message now; try one more time"),
        ),
        (|| HubError::Stopped, "unavailable", None),
    ];
    for (make, kind, text) in cases {
        let (hub, _seen) = create_room_hub(move || Err(make()));
        let harness = Harness::new(Some(hub), None);
        let error = harness
            .invoke("create_room", json!({ "spec": new_room_spec() }))
            .unwrap_err();
        assert_eq!(error_kind(&error), kind, "{error}");
        if let Some(text) = text {
            assert_eq!(error["message"], text);
        }
    }
    // No hub task at all.
    let harness = Harness::new(None, None);
    let error = harness
        .invoke("create_room", json!({ "spec": new_room_spec() }))
        .unwrap_err();
    assert_eq!(error_kind(&error), "unavailable");
}

#[test]
fn post_message_sends_human_origin_with_the_room_and_returns_the_receipt() {
    let receipt: PostReceipt = serde_json::from_value(fixture("post_message")).unwrap();
    let (hub, seen) = post_hub(move || Ok(receipt.clone()));
    let harness = Harness::new(Some(hub), None);

    // The UI cannot name the sender: a `from` or a member ID in the request
    // has no effect.
    let mut draft = draft_json();
    draft["from"] = json!(IMPL);
    let result = harness
        .invoke(
            "post_message",
            json!({ "roomId": ROOM, "draft": draft, "from": IMPL, "memberId": IMPL }),
        )
        .unwrap();
    assert_command_result("post_message", &result);
    assert_eq!(result, fixture("post_message"));

    let (origin, sent) = seen.recv_timeout(LIMIT).unwrap();
    assert_eq!(
        origin,
        PostOrigin::Human {
            room: RoomId::from(ROOM)
        }
    );
    assert_eq!(
        sent,
        serde_json::from_value::<MessageDraft>(draft_json()).unwrap()
    );
}

#[test]
fn post_message_maps_each_hub_error() {
    let unknown = || HubError::UnknownMember {
        name: "reviwer".into(),
        members: vec!["impl".into(), "reviewer".into(), "human".into()],
    };
    let cases: Vec<(MakeHubError, &str)> = vec![
        (|| HubError::NoRecipient, "invalid"),
        (unknown, "invalid"),
        (|| HubError::RoomClosed, "invalid"),
        (|| HubError::EmptyBody, "invalid"),
        (
            || HubError::RoomNotFound(RoomId::from("room-x")),
            "not_found",
        ),
        (
            || HubError::Store(StoreError::Database(sqlx::Error::PoolTimedOut)),
            "database",
        ),
        (|| HubError::Stopped, "unavailable"),
    ];
    for (make, kind) in cases {
        let text = make().to_string();
        let (hub, _seen) = post_hub(move || Err(make()));
        let harness = Harness::new(Some(hub), None);
        let error = harness
            .invoke("post_message", valid_args("post_message"))
            .unwrap_err();
        assert_eq!(error_kind(&error), kind, "{error}");
        // The text of the hub error, as the UI shows it near the composer.
        assert_eq!(error["message"], text.as_str());
    }
    assert_eq!(
        HubError::NoRecipient.to_string(),
        "name at least one recipient"
    );
}

/// A supervisor task that answers `Retry` with `answer` and reports each member.
fn retry_supervisor(
    mut answer: impl FnMut(MemberId) -> Result<(), SupervisorError> + Send + 'static,
) -> (SupervisorAnswer, mpsc::Receiver<MemberId>) {
    let (seen_tx, seen_rx) = mpsc::channel();
    let supervisor: SupervisorAnswer = Box::new(move |command| {
        if let SupervisorCommand::Retry { member, reply } = command {
            let _ = seen_tx.send(member.clone());
            let _ = reply.send(answer(member));
        }
    });
    (supervisor, seen_rx)
}

#[test]
fn retry_member_forwards_to_the_supervisor() {
    let (supervisor, seen) = retry_supervisor(|_| Ok(()));
    let harness = Harness::new(None, Some(supervisor));
    let result = harness
        .invoke("retry_member", json!({ "memberId": REVIEWER }))
        .unwrap();
    assert_command_result("retry_member", &result);
    assert_eq!(result, Value::Null);
    assert_eq!(seen.recv_timeout(LIMIT).unwrap(), MemberId::from(REVIEWER));
}

#[test]
fn retry_member_maps_each_supervisor_error() {
    let (supervisor, _seen) =
        retry_supervisor(|member| Err(SupervisorError::UnknownMember(member)));
    let harness = Harness::new(None, Some(supervisor));
    let error = harness
        .invoke("retry_member", json!({ "memberId": "m-x" }))
        .unwrap_err();
    assert_eq!(error_kind(&error), "not_found");
    assert_eq!(error["message"], "no agent runs for member m-x");

    let harness = Harness::new(None, None);
    let error = harness
        .invoke("retry_member", json!({ "memberId": REVIEWER }))
        .unwrap_err();
    assert_eq!(error_kind(&error), "unavailable");
}

// ---------------------------------------------------------------------------
// The event sink.
// ---------------------------------------------------------------------------

fn sample_activity(seq: usize) -> ActivityEvent {
    ActivityEvent {
        room_id: RoomId::from(ROOM),
        member_id: MemberId::from(IMPL),
        turn_id: Some(TurnId::from("turn-1")),
        kind: ActivityKind::TurnCompleted,
        text: Some(format!("text {seq}")),
        tool: None,
        ok: None,
        stop: Some(StopReason::Completed),
        whole: false,
        skipped: None,
        lost: None,
    }
}

/// One event of each kind, with the payloads of the seeded database.
fn one_event_of_each_kind(harness: &Harness) -> Vec<UiEvent> {
    let store = harness.core.store();
    let room = harness
        .block_on(store.room(&RoomId::from(ROOM)))
        .unwrap()
        .unwrap();
    let member = harness
        .block_on(store.member(&MemberId::from(REVIEWER)))
        .unwrap()
        .unwrap();
    let messages = harness
        .block_on(store.messages(&RoomId::from(ROOM), None, 10, None))
        .unwrap();
    let members = harness
        .block_on(store.members(&RoomId::from(ROOM)))
        .unwrap();
    vec![
        UiEvent::RoomChanged(RoomSummary::from_room(&room, &members, 0)),
        UiEvent::MemberChanged(MemberView::from_member(&member, 1)),
        UiEvent::MessageAppended(MessageView::from_message(
            &messages[1],
            vec![MemberId::from(REVIEWER)],
        )),
        UiEvent::Activity(sample_activity(0)),
        UiEvent::ProvidersChanged(harness.core.providers().statuses()),
        UiEvent::RoomEvent(RoomEventView {
            id: 1,
            room_id: RoomId::from(ROOM),
            at_seq: 2,
            kind: RoomEventKind::BriefChanged,
            created_at: 7,
        }),
        UiEvent::ApprovalChanged(ai_chatrooms::model::ApprovalView {
            id: ai_chatrooms::model::ApprovalId::from("approval-1"),
            room_id: RoomId::from(ROOM),
            member_id: MemberId::from(REVIEWER),
            member_name: Some(REVIEWER.to_owned()),
            room_name: Some("Review loop".to_owned()),
            tool: "Bash".to_owned(),
            input: "{}".to_owned(),
            cwd: None,
            note: None,
            state: ai_chatrooms::model::ApprovalState::Open,
            reason: None,
            remember: false,
            created_at: 8,
            answered_at: None,
            choices: Vec::new(),
            unsandboxed: false,
        }),
        // M4 (`docs/design-m4.md`, section 3.4).
        UiEvent::RoomDeleted(ai_chatrooms::model::RoomDeleted {
            room_id: RoomId::from(ROOM),
        }),
        // Phone issue 0.2 (`docs/design-phone.md`, sections 5.3 and 11.1).
        UiEvent::DataChanged(DataChanged {
            part: DataPart::Templates,
        }),
        UiEvent::RemoteChanged(Box::new(remote_off())),
    ]
}

/// The view of remote access that is off.
fn remote_off() -> aichatrooms_remote::view::RemoteAccessView {
    aichatrooms_remote::view::RemoteAccessView {
        state: aichatrooms_remote::view::RemoteState::Off,
        checked: false,
        system_warning: None,
        start_at_login: false,
        start_at_login_unknown: false,
        stay_awake: aichatrooms_remote::view::StayAwake::default(),
        own_relay: None,
        phones: Vec::new(),
        pairing: None,
    }
}

/// The JSON of the payload of an event.
fn payload_json(event: &UiEvent) -> Value {
    match event {
        UiEvent::RoomChanged(room) => serde_json::to_value(room),
        UiEvent::MemberChanged(member) => serde_json::to_value(member),
        UiEvent::MessageAppended(message) => serde_json::to_value(message),
        UiEvent::Activity(activity) => serde_json::to_value(activity),
        UiEvent::ProvidersChanged(providers) => serde_json::to_value(providers),
        UiEvent::RoomEvent(event) => serde_json::to_value(event),
        UiEvent::ApprovalChanged(approval) => serde_json::to_value(approval),
        UiEvent::RoomDeleted(deleted) => serde_json::to_value(deleted),
        UiEvent::DataChanged(changed) => serde_json::to_value(changed),
        UiEvent::RemoteChanged(view) => serde_json::to_value(view),
    }
    .unwrap()
}

#[test]
fn the_tauri_sink_sends_each_event_with_its_name_and_typed_payload() {
    let kinds = [
        ROOM_CHANGED,
        MEMBER_CHANGED,
        MESSAGE_APPENDED,
        MEMBER_ACTIVITY,
        PROVIDERS_CHANGED,
        ROOM_EVENT,
        APPROVAL_CHANGED,
        ROOM_DELETED,
        DATA_CHANGED,
        REMOTE_CHANGED,
    ];
    let (harness, mut listeners) = Harness::listening(HubMode::Stopped, None, |app| {
        kinds
            .iter()
            .map(|name| (*name, listen(app, name)))
            .collect::<BTreeMap<&str, mpsc::Receiver<Value>>>()
    });
    // The start event of the provider service came first.
    listeners[PROVIDERS_CHANGED].recv_timeout(LIMIT).unwrap();
    let events = one_event_of_each_kind(&harness);
    let payload_types = event_payload_types();
    let receivers: Vec<(String, mpsc::Receiver<Value>)> = events
        .iter()
        .map(|event| {
            let name = event.name();
            (name.to_owned(), listeners.remove(name).unwrap())
        })
        .collect();

    // Each `UiEvent` name is a constant of events.rs and an event of
    // src/core/events.ts.
    let names: BTreeSet<&str> = events.iter().map(UiEvent::name).collect();
    assert_eq!(
        names,
        BTreeSet::from([
            ROOM_CHANGED,
            MEMBER_CHANGED,
            MESSAGE_APPENDED,
            MEMBER_ACTIVITY,
            PROVIDERS_CHANGED,
            ROOM_EVENT,
            APPROVAL_CHANGED,
            ROOM_DELETED,
            DATA_CHANGED,
            REMOTE_CHANGED
        ])
    );

    for event in &events {
        harness.core.events().emit(event.clone());
    }
    for (event, (name, receiver)) in events.iter().zip(&receivers) {
        let payload = receiver
            .recv_timeout(LIMIT)
            .unwrap_or_else(|_| panic!("no {name} event"));
        assert_eq!(payload, payload_json(event), "{name}");
        let ty = payload_types
            .get(name)
            .unwrap_or_else(|| panic!("src/core/events.ts has no payload type for {name}"));
        assert_ts(&payload, ty);
        // Exactly one event for each emit.
        assert!(
            receiver.recv_timeout(Duration::from_millis(50)).is_err(),
            "{name}"
        );
    }
}

#[test]
fn the_tauri_sink_keeps_the_order_of_the_events_of_each_room() {
    let (harness, received) =
        Harness::listening(HubMode::Stopped, None, |app| listen(app, MESSAGE_APPENDED));
    let store = harness.core.store();
    let template = harness
        .block_on(store.messages(&RoomId::from(ROOM), None, 1, None))
        .unwrap();
    let count = 200;
    for seq in 1..=count {
        for room in [ROOM, "room-2"] {
            let mut message = template[0].clone();
            message.room_id = RoomId::from(room);
            message.seq = seq;
            harness
                .core
                .events()
                .emit(UiEvent::MessageAppended(MessageView::from_message(
                    &message,
                    Vec::new(),
                )));
        }
    }
    let mut seqs: BTreeMap<String, Vec<i64>> = BTreeMap::new();
    for _ in 0..count * 2 {
        let payload = received.recv_timeout(LIMIT).unwrap();
        seqs.entry(payload["roomId"].as_str().unwrap().to_owned())
            .or_default()
            .push(payload["seq"].as_i64().unwrap());
    }
    for (room, seqs) in seqs {
        assert_eq!(seqs, (1..=count).collect::<Vec<_>>(), "{room}");
    }
}

#[test]
fn a_slow_listener_does_not_block_the_caller_of_emit() {
    let (gate_tx, gate_rx) = mpsc::channel::<()>();
    let (seen_tx, seen_rx) = mpsc::channel::<i64>();
    // A listener that waits on the gate at the first event, as a webview that
    // does not run the script of the event.
    let (harness, ()) = Harness::listening(HubMode::Stopped, None, |app| {
        app.on(MEMBER_ACTIVITY, move |event| {
            let payload: Value = serde_json::from_str(event.payload()).unwrap_or(Value::Null);
            let text = payload["text"].as_str().unwrap_or_default().to_owned();
            if text == "text 0" {
                let _ = gate_rx.recv_timeout(LIMIT);
            }
            let index = text.trim_start_matches("text ").parse().unwrap_or(-1);
            let _ = seen_tx.send(index);
        });
    });

    // The caller emits in its own thread. If emit waited for the listener,
    // the thread would not end before the gate opens.
    let sink = Arc::clone(harness.core.events());
    let (done_tx, done_rx) = mpsc::channel();
    std::thread::spawn(move || {
        for index in 0..20 {
            sink.emit(UiEvent::Activity(sample_activity(index)));
        }
        let _ = done_tx.send(());
    });
    done_rx
        .recv_timeout(LIMIT)
        .expect("emit waited for a slow listener");
    assert!(
        seen_rx.try_recv().is_err(),
        "the listener is still at the gate"
    );

    gate_tx.send(()).unwrap();
    let seen: Vec<i64> = (0..20)
        .map(|_| seen_rx.recv_timeout(LIMIT).unwrap())
        .collect();
    assert_eq!(seen, (0..20).collect::<Vec<_>>());
}

/// The state of the UI that a snapshot and the later events give, as the
/// reducer of design 8.3 builds it.
#[derive(Debug, PartialEq)]
struct UiCache {
    rooms: BTreeMap<String, Value>,
    members: BTreeMap<String, Value>,
    messages: Vec<Value>,
    providers: Value,
}

impl UiCache {
    fn read(window: &WebviewWindow<MockRuntime>) -> Self {
        let rooms = invoke_with(window, "list_rooms", json!({})).unwrap();
        let snapshot = invoke_with(window, "get_room", json!({ "roomId": ROOM })).unwrap();
        let messages = invoke_with(
            window,
            "read_messages",
            json!({ "roomId": ROOM, "afterSeq": null, "limit": null }),
        )
        .unwrap();
        let providers = invoke_with(window, "list_providers", json!({ "refresh": false })).unwrap();
        Self {
            rooms: by_id(&rooms),
            members: by_id(&snapshot["members"]),
            messages: messages.as_array().unwrap().clone(),
            providers,
        }
    }

    /// Applies one event as the reducer does.
    fn apply(&mut self, name: &str, payload: Value) {
        match name {
            ROOM_CHANGED => {
                self.rooms
                    .insert(payload["id"].as_str().unwrap().to_owned(), payload);
            }
            MEMBER_CHANGED => {
                self.members
                    .insert(payload["id"].as_str().unwrap().to_owned(), payload);
            }
            MESSAGE_APPENDED => {
                let seq = payload["seq"].as_i64().unwrap();
                let last = self
                    .messages
                    .last()
                    .map_or(0, |message| message["seq"].as_i64().unwrap());
                if let Some(known) = self
                    .messages
                    .iter_mut()
                    .find(|message| message["seq"] == seq)
                {
                    *known = payload;
                } else {
                    assert_eq!(seq, last + 1, "a gap in the messages");
                    self.messages.push(payload);
                }
            }
            PROVIDERS_CHANGED => self.providers = payload,
            other => panic!("the cache does not keep {other}"),
        }
    }
}

/// The rooms of a cache with no `lastSeq`. `lastSeq` of a room summary is
/// the value at the time of the read. No event keeps it current (design 8.2).
fn without_last_seq(cache: &UiCache) -> BTreeMap<String, Value> {
    let mut rooms = cache.rooms.clone();
    for room in rooms.values_mut() {
        room["lastSeq"] = Value::Null;
    }
    rooms
}

fn by_id(list: &Value) -> BTreeMap<String, Value> {
    list.as_array()
        .unwrap()
        .iter()
        .map(|item| (item["id"].as_str().unwrap().to_owned(), item.clone()))
        .collect()
}

#[test]
fn a_snapshot_and_the_later_events_give_the_state_that_the_commands_read() {
    // Listen first, then read.
    let (mut harness, events) = Harness::listening(HubMode::Stopped, None, |app| {
        listen_all(
            app,
            &[
                ROOM_CHANGED,
                MEMBER_CHANGED,
                MESSAGE_APPENDED,
                PROVIDERS_CHANGED,
            ],
        )
    });
    // The start event of the provider service came first.
    assert_eq!(events.recv_timeout(LIMIT).unwrap().0, PROVIDERS_CHANGED);
    let mut cache = UiCache::read(&harness.window);

    // The test does what the hub does: it commits, then it emits the view
    // from the store.
    let room_id = RoomId::from(ROOM);
    let impl_id = MemberId::from(IMPL);
    let sink = Arc::clone(harness.core.events());
    let store = harness.core.store().clone();
    // A field borrow: the block below also reads `harness.core`.
    let writer = harness.writer.as_mut().unwrap();
    let emitted = tauri::async_runtime::block_on(async {
        let mut emitted = 0;
        let message = new_message(
            ROOM,
            HUMAN,
            &[IMPL],
            MessageKind::Message,
            "Next step.",
            Some(3),
            0,
        );
        let message = writer
            .append_message(&message, &message.to.clone())
            .await
            .unwrap();
        sink.emit(UiEvent::MessageAppended(MessageView::from_message(
            &message,
            Vec::new(),
        )));
        emitted += 1;
        let pending = |counts: Vec<(MemberId, u32)>| {
            counts
                .into_iter()
                .find(|(id, _)| *id == impl_id)
                .map_or(0, |(_, count)| count)
        };
        let member = store.member(&impl_id).await.unwrap().unwrap();
        let count = pending(store.pending_counts(&room_id).await.unwrap());
        sink.emit(UiEvent::MemberChanged(MemberView::from_member(
            &member, count,
        )));
        emitted += 1;

        // Each pending delivery to the implementer (messages 1, 3 and 4)
        // fails. The hub sends each of these messages again with `failedFor`,
        // and the member with its new count.
        fail_deliveries(writer, IMPL).await;
        let failed = store
            .failed_deliveries(&room_id, 1, message.seq)
            .await
            .unwrap();
        let mut failed_for: BTreeMap<i64, Vec<MemberId>> = BTreeMap::new();
        for (seq, member) in failed {
            failed_for.entry(seq).or_default().push(member);
        }
        for row in store.messages(&room_id, None, 10, None).await.unwrap() {
            let failed = failed_for.remove(&row.seq).unwrap_or_default();
            if failed.contains(&impl_id) {
                sink.emit(UiEvent::MessageAppended(MessageView::from_message(
                    &row, failed,
                )));
                emitted += 1;
            }
        }
        let status = MemberStatus {
            state: MemberState::Running,
            ..member.status.clone()
        };
        writer.set_member_status(&impl_id, &status).await.unwrap();
        let member = store.member(&impl_id).await.unwrap().unwrap();
        let count = pending(store.pending_counts(&room_id).await.unwrap());
        sink.emit(UiEvent::MemberChanged(MemberView::from_member(
            &member, count,
        )));
        emitted += 1;

        let room = store.room(&room_id).await.unwrap().unwrap();
        let members = store.members(&room_id).await.unwrap();
        sink.emit(UiEvent::RoomChanged(RoomSummary::from_room(
            &room, &members, 0,
        )));
        sink.emit(UiEvent::ProvidersChanged(
            harness.core.providers().statuses(),
        ));
        emitted + 2
    });

    for _ in 0..emitted {
        let (name, payload) = events.recv_timeout(LIMIT).unwrap();
        cache.apply(&name, payload);
    }
    assert_eq!(cache, UiCache::read(&harness.window));
    let failed: Vec<&Value> = cache
        .messages
        .iter()
        .map(|message| &message["failedFor"])
        .collect();
    assert_eq!(
        failed,
        [
            &json!([IMPL]),
            &json!([REVIEWER]),
            &json!([IMPL]),
            &json!([IMPL])
        ]
    );
    assert_eq!(cache.members[IMPL]["pendingDeliveries"], 0);
    assert_eq!(cache.rooms[ROOM]["lastSeq"], 4);
}

#[test]
fn the_typescript_check_rejects_json_that_does_not_match() {
    let summary = binding("RoomSummary");
    let good = fixture("list_rooms")[0].clone();
    assert!(check_ts(&good, &summary, "$").is_ok());

    let mut extra = good.clone();
    extra["repo_path"] = json!("/repo");
    assert!(
        check_ts(&extra, &summary, "$").is_err(),
        "a field that the type does not have"
    );
    let mut missing = good.clone();
    missing.as_object_mut().unwrap().remove("lastSeq");
    assert!(
        check_ts(&missing, &summary, "$").is_err(),
        "a missing field"
    );
    let mut state = good.clone();
    state["state"] = json!("Running");
    assert!(
        check_ts(&state, &summary, "$").is_err(),
        "a value that the union does not have"
    );
    let mut seq = good;
    seq["lastSeq"] = json!("3");
    assert!(
        check_ts(&seq, &summary, "$").is_err(),
        "a string for a number"
    );

    let install = binding("ProviderInstall");
    assert!(check_ts(&json!({ "state": "not_found" }), &install, "$").is_ok());
    assert!(
        check_ts(
            &json!({ "state": "installed", "path": "/x" }),
            &install,
            "$"
        )
        .is_err()
    );
    assert!(
        check_ts(
            &json!([1, null]),
            &TsParser::parse("Array<number | null>"),
            "$"
        )
        .is_ok()
    );
    assert!(check_ts(&json!({ "a": 1 }), &TsParser::parse("number[]"), "$").is_err());
}

// ---------------------------------------------------------------------------
// Event loss: the lanes of the sink and `core://resync`.
// ---------------------------------------------------------------------------

/// Listens to each event of `names`. Gives each one as (name, payload), in
/// the order in which the sink sent them.
fn listen_all(app: &Unstarted, names: &[&'static str]) -> mpsc::Receiver<(String, Value)> {
    let (tx, rx) = mpsc::channel();
    for &name in names {
        let tx = tx.clone();
        app.on(name, move |event| {
            let payload: Value = serde_json::from_str(event.payload()).unwrap_or(Value::Null);
            let _ = tx.send((name.to_owned(), payload));
        });
    }
    rx
}

/// A listener that stops the thread of the sink, as a webview that does not
/// run the scripts of the events. Only `room://changed` with the room ID
/// `gate` stops it.
struct Gate {
    inside: mpsc::Receiver<()>,
    open: mpsc::Sender<()>,
}

const GATE_ROOM: &str = "gate";

impl Gate {
    fn install(app: &Unstarted) -> Self {
        let (inside_tx, inside) = mpsc::channel();
        let (open, open_rx) = mpsc::channel::<()>();
        app.on(ROOM_CHANGED, move |event| {
            let payload: Value = serde_json::from_str(event.payload()).unwrap_or(Value::Null);
            if payload["id"] == GATE_ROOM {
                let _ = inside_tx.send(());
                let _ = open_rx.recv_timeout(LIMIT);
            }
        });
        Self { inside, open }
    }

    /// Sends the gate event and returns when the thread of the sink waits in
    /// it. Each later event waits in the queue.
    fn close(&self, sink: &dyn EventSink) {
        let room = RoomSummary {
            full_auto_ending: false,
            full_auto: false,
            id: RoomId::from(GATE_ROOM),
            name: GATE_ROOM.into(),
            brief: String::new(),
            repo_path: None,
            state: RoomState::Running,
            last_seq: 0,
            created_at: 0,
            base_branch: None,
            settings: Default::default(),
            pause_reason: None,
            quiet: false,
            needs_routing: 0,
            read_seq: 0,
            close_proposal: None,
            has_moderator: false,
            needs_approval: 0,
            moderator_turns: 0,
            turns_used: 0,
            waiting: 0,
        };
        sink.emit(UiEvent::RoomChanged(room));
        self.inside.recv_timeout(LIMIT).unwrap();
    }

    fn open(&self) {
        self.open.send(()).unwrap();
    }
}

/// A message view of `room` with this `seq`, from message 1 of the store.
fn message_view(harness: &Harness, room: &str, seq: i64) -> UiEvent {
    let mut rows = harness
        .block_on(
            harness
                .core
                .store()
                .messages(&RoomId::from(ROOM), None, 1, None),
        )
        .unwrap();
    let mut message = rows.remove(0);
    message.room_id = RoomId::from(room);
    message.seq = seq;
    UiEvent::MessageAppended(MessageView::from_message(&message, Vec::new()))
}

fn activity_of(room: &str, text: &str) -> UiEvent {
    UiEvent::Activity(ActivityEvent {
        room_id: RoomId::from(room),
        member_id: MemberId::from(IMPL),
        turn_id: None,
        kind: ActivityKind::Text,
        text: Some(text.to_owned()),
        tool: None,
        ok: None,
        stop: None,
        whole: false,
        skipped: None,
        lost: None,
    })
}

#[test]
fn a_full_state_queue_gives_one_resync_after_the_kept_events() {
    let (harness, (gate, events)) = Harness::listening(HubMode::Stopped, None, |app| {
        (
            Gate::install(app),
            listen_all(app, &[MESSAGE_APPENDED, CORE_RESYNC]),
        )
    });
    let sink = harness.core.events();
    let views: Vec<UiEvent> = (1..=1100)
        .map(|seq| message_view(&harness, ROOM, seq))
        .collect();
    let total = views.len();

    gate.close(sink.as_ref());
    for view in views {
        sink.emit(view);
    }
    gate.open();

    // The kept events arrive in order. Then one resync comes with the count
    // of the lost events.
    let mut seqs = Vec::new();
    let resync = loop {
        let (name, payload) = events.recv_timeout(LIMIT).unwrap();
        if name == CORE_RESYNC {
            break payload;
        }
        seqs.push(payload["seq"].as_i64().unwrap());
    };
    let kept = seqs.len();
    assert!(kept > 0 && kept < total, "kept {kept} of {total}");
    assert_eq!(seqs, (1..=kept as i64).collect::<Vec<_>>());
    assert_ts(&resync, &event_payload_types()[CORE_RESYNC]);
    assert_eq!(resync["lost"], json!(total - kept));

    // The stall is over: the next event comes, and no second resync.
    sink.emit(message_view(&harness, ROOM, total as i64 + 1));
    let (name, payload) = events.recv_timeout(LIMIT).unwrap();
    assert_eq!(
        (name.as_str(), payload["seq"].clone()),
        (MESSAGE_APPENDED, json!(total + 1))
    );
    assert!(events.recv_timeout(Duration::from_millis(100)).is_err());
}

#[test]
fn activity_never_pushes_out_a_state_event_and_each_room_keeps_its_order() {
    let (harness, (gate, events)) = Harness::listening(HubMode::Stopped, None, |app| {
        (
            Gate::install(app),
            listen_all(app, &[MESSAGE_APPENDED, MEMBER_ACTIVITY, CORE_RESYNC]),
        )
    });
    let sink = harness.core.events();
    let rooms = [ROOM, "room-2"];
    let count = 300;
    let mut emitted = Vec::new();
    for seq in 1..=count {
        for room in rooms {
            emitted.push(activity_of(room, &seq.to_string()));
            emitted.push(message_view(&harness, room, seq));
        }
    }

    gate.close(sink.as_ref());
    for event in emitted {
        sink.emit(event);
    }
    gate.open();

    let mut seqs: BTreeMap<String, Vec<i64>> = BTreeMap::new();
    let mut texts: BTreeMap<String, Vec<i64>> = BTreeMap::new();
    // #515: the count of the dropped activities that the marks give.
    let mut lost = 0;
    // The last emitted event is the message `count` of the last room.
    loop {
        let (name, payload) = events.recv_timeout(LIMIT).unwrap();
        let room = payload["roomId"].as_str().unwrap_or_default().to_owned();
        match name.as_str() {
            MESSAGE_APPENDED => {
                let seq = payload["seq"].as_i64().unwrap();
                seqs.entry(room.clone()).or_default().push(seq);
                if room == rooms[1] && seq == count {
                    break;
                }
            }
            MEMBER_ACTIVITY => {
                if let Some(count) = payload["lost"].as_u64() {
                    // A mark has no text.
                    assert_eq!(payload["text"], Value::Null);
                    lost += usize::try_from(count).unwrap();
                    continue;
                }
                let text = payload["text"].as_str().unwrap().parse().unwrap();
                texts.entry(room).or_default().push(text);
            }
            other => panic!("unexpected event {other}: {payload}"),
        }
    }
    // Each state event arrives, in order, in each room. No resync.
    for room in rooms {
        assert_eq!(seqs[room], (1..=count).collect::<Vec<_>>(), "{room}");
    }
    assert!(events.recv_timeout(Duration::from_millis(100)).is_err());
    // Some activity is dropped. What arrives is the newest, in order.
    let arrived: usize = texts.values().map(Vec::len).sum();
    assert!(
        arrived > 0 && arrived < rooms.len() * count as usize,
        "{arrived}"
    );
    // #515: each dropped activity is in the count of a mark.
    assert_eq!(arrived + lost, rooms.len() * count as usize);
    for room in rooms {
        let texts = &texts[room];
        let first = texts[0];
        assert_eq!(*texts, (first..=count).collect::<Vec<_>>(), "{room}");
    }
}

#[test]
fn events_during_a_read_applied_after_the_snapshot_give_the_state_of_the_commands() {
    // The real hub commits and emits while the UI reads in another thread.
    // As the UI does (design 8.2), the test holds each event that arrives
    // during the read and applies it after the snapshot.
    let (harness, events) = Harness::listening(HubMode::Real, None, |app| {
        listen_all(
            app,
            &[
                ROOM_CHANGED,
                MEMBER_CHANGED,
                MESSAGE_APPENDED,
                PROVIDERS_CHANGED,
                CORE_RESYNC,
            ],
        )
    });
    // The start event of the provider service came first.
    assert_eq!(events.recv_timeout(LIMIT).unwrap().0, PROVIDERS_CHANGED);
    let hub = harness.core.hub().clone();
    let sink = Arc::clone(harness.core.events());
    let impl_id = MemberId::from(IMPL);

    for round in 0..8 {
        let window = harness.window.clone();
        let reader = std::thread::spawn(move || UiCache::read(&window));

        // The human posts, the supervisor claims and retries, and the state of
        // the member changes. Each delivery to `impl` fails after its third
        // attempt, and the hub then sends its message again.
        let draft = json!({ "to": ["impl"], "body": format!("Round {round}."), "kind": null, "replyTo": null });
        harness
            .invoke("post_message", json!({ "roomId": ROOM, "draft": draft }))
            .unwrap();
        harness.block_on(async {
            let input = InputId::from(format!("input-{round}").as_str());
            if hub
                .claim_deliveries(impl_id.clone(), input.clone())
                .await
                .unwrap()
                .is_batch()
            {
                hub.finish_inputs(
                    impl_id.clone(),
                    vec![input],
                    None,
                    InputOutcome::Retry {
                        count_attempt: true,
                    },
                )
                .await
                .unwrap();
            }
            let state = if round % 2 == 0 {
                MemberState::Running
            } else {
                MemberState::Idle
            };
            hub.set_member_status(impl_id.clone(), MemberStatus::new(state))
                .await
                .unwrap();
        });

        let mut cache = reader.join().unwrap();
        // The hub sent each event of its commands before it answered. A last
        // event of the test marks the end of this round. No core code of this
        // harness sends it: the provider service of `build_core` has one fake
        // provider, so it sends `providers://changed` with one status, and the
        // marker has an empty list. The marker is not applied. A core from
        // `state::start_in` has no provider and sends an empty list at its
        // start: do not use this marker with such a core.
        sink.emit(UiEvent::ProvidersChanged(Vec::new()));
        loop {
            let (name, payload) = events.recv_timeout(LIMIT).unwrap();
            if name == PROVIDERS_CHANGED && payload == json!([]) {
                break;
            }
            cache.apply(&name, payload);
        }
        let read = UiCache::read(&harness.window);
        assert_eq!(
            without_last_seq(&cache),
            without_last_seq(&read),
            "round {round}"
        );
        assert_eq!(cache.members, read.members, "round {round}");
        assert_eq!(cache.messages, read.messages, "round {round}");
        assert_eq!(cache.providers, read.providers, "round {round}");
    }
    // The rounds failed deliveries, and the cache shows them.
    let read = UiCache::read(&harness.window);
    assert!(
        read.messages
            .iter()
            .any(|message| message["failedFor"] == json!([IMPL]))
    );
}

/// The UI of the consistency tests: it applies each event that arrives, and
/// on `core://resync` it starts a new read of each snapshot (design 8.2).
fn apply_until_quiet(
    harness: &Harness,
    cache: &mut UiCache,
    events: &mpsc::Receiver<(String, Value)>,
) -> usize {
    let mut resyncs = 0;
    while let Ok((name, payload)) = events.recv_timeout(Duration::from_millis(300)) {
        if name == CORE_RESYNC {
            resyncs += 1;
            *cache = UiCache::read(&harness.window);
        } else if name == ROOM_CHANGED && payload["id"] == GATE_ROOM {
            // The event of the gate is not a room of the core.
        } else {
            cache.apply(&name, payload);
        }
    }
    resyncs
}

const STATE_EVENTS: [&str; 5] = [
    ROOM_CHANGED,
    MEMBER_CHANGED,
    MESSAGE_APPENDED,
    PROVIDERS_CHANGED,
    CORE_RESYNC,
];

/// The hub work of one step: the human posts, the supervisor claims and
/// retries, and the state of the member changes.
fn hub_step(harness: &Harness, step: usize) {
    let draft =
        json!({ "to": ["impl"], "body": format!("Step {step}."), "kind": null, "replyTo": null });
    harness
        .invoke("post_message", json!({ "roomId": ROOM, "draft": draft }))
        .unwrap();
    let hub = harness.core.hub().clone();
    let impl_id = MemberId::from(IMPL);
    harness.block_on(async {
        let input = InputId::from(format!("input-{step}").as_str());
        if hub
            .claim_deliveries(impl_id.clone(), input.clone())
            .await
            .unwrap()
            .is_batch()
        {
            hub.finish_inputs(
                impl_id.clone(),
                vec![input],
                None,
                InputOutcome::Retry {
                    count_attempt: true,
                },
            )
            .await
            .unwrap();
        }
        let state = if step.is_multiple_of(2) {
            MemberState::Running
        } else {
            MemberState::Idle
        };
        hub.set_member_status(impl_id, MemberStatus::new(state))
            .await
            .unwrap();
    });
}

#[test]
fn forced_interleavings_of_a_read_and_hub_commits_converge() {
    // The gate holds the events of the hub until the test opens it. So the
    // events of commits before and after the read arrive after the snapshot,
    // as the hold rule of design 8.2 makes them.
    let (harness, (gate, events)) = Harness::listening(HubMode::Real, None, |app| {
        (Gate::install(app), listen_all(app, &STATE_EVENTS))
    });
    let sink = Arc::clone(harness.core.events());
    let mut step = 0;
    // Each case: the hub steps before the read, then the hub steps after it.
    for (before, after) in [(1, 0), (0, 1), (1, 1), (2, 2), (3, 0)] {
        gate.close(sink.as_ref());
        for _ in 0..before {
            hub_step(&harness, step);
            step += 1;
        }
        let mut cache = UiCache::read(&harness.window);
        for _ in 0..after {
            hub_step(&harness, step);
            step += 1;
        }
        gate.open();
        assert_eq!(apply_until_quiet(&harness, &mut cache, &events), 0);
        let read = UiCache::read(&harness.window);
        assert_eq!(
            without_last_seq(&cache),
            without_last_seq(&read),
            "before {before}, after {after}"
        );
        assert_eq!(
            cache.members, read.members,
            "before {before}, after {after}"
        );
        assert_eq!(
            cache.messages, read.messages,
            "before {before}, after {after}"
        );
    }
}

#[test]
fn the_real_hub_through_a_stall_a_resync_and_a_new_read_converges() {
    let (harness, (gate, events)) = Harness::listening(HubMode::Real, None, |app| {
        (Gate::install(app), listen_all(app, &STATE_EVENTS))
    });
    let sink = Arc::clone(harness.core.events());
    let mut cache = UiCache::read(&harness.window);

    // The webview stops. Events of no value fill the state lane, so that the
    // events of the hub are lost.
    gate.close(sink.as_ref());
    let statuses = harness.core.providers().statuses();
    for _ in 0..2000 {
        sink.emit(UiEvent::ProvidersChanged(statuses.clone()));
    }
    for step in 0..4 {
        hub_step(&harness, step);
    }
    // Without the resync, the cache would stay old.
    let stale = UiCache::read(&harness.window);
    assert_ne!(cache.members, stale.members);
    gate.open();

    assert_eq!(apply_until_quiet(&harness, &mut cache, &events), 1);
    let read = UiCache::read(&harness.window);
    assert_eq!(without_last_seq(&cache), without_last_seq(&read));
    assert_eq!(cache.members, read.members);
    assert_eq!(cache.messages, read.messages);
    assert_eq!(cache.providers, read.providers);
}

#[test]
fn a_hub_command_after_the_store_closes_is_unavailable() {
    let harness = Harness::with(HubMode::Real, None);
    harness.block_on(harness.core.store().close());
    let error = harness
        .invoke("post_message", valid_args("post_message"))
        .unwrap_err();
    assert_eq!(error_kind(&error), "unavailable", "{error}");
    assert_eq!(error["message"], "the core is stopping");
}

/// Each listener goes through `early::Unstarted`, which exists only before
/// the core starts. The check reads this file with all white space removed
/// and finds each direct call of a listen method of Tauri, and each use of
/// its trait, outside the module `early` (issue #139). The trait is only
/// imported in `early`, so a direct call does not compile either.
#[test]
fn each_listener_goes_through_the_unstarted_app() {
    let source = include_str!("ipc.rs");
    let start = source.find("mod early {").unwrap();
    let mut depth = 0usize;
    let mut end = start;
    for (offset, c) in source[start..].char_indices() {
        match c {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    end = start + offset + 1;
                    break;
                }
            }
            _ => {}
        }
    }
    let outside: String = format!("{}{}", &source[..start], &source[end..])
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    for call in [
        concat!(".listen", "_any"),
        concat!(".once", "_any"),
        concat!(".listen", "("),
        concat!(".listen", "::<"),
        concat!(".once", "("),
        // The trait of the listen methods: an import or a path.
        concat!("Listen", "er"),
    ] {
        assert!(
            !outside.contains(call),
            "a test calls `{call}` outside the module `early`"
        );
    }
}

// ---------------------------------------------------------------------------
// Phone issue 0.2: `data://changed`, the stubs of remote access and the
// preview of a tool result (`docs/design-phone.md`, sections 5.4, 6.5, 11.1
// and 15).
// ---------------------------------------------------------------------------

/// The JSON name of a part of the data.
fn part_name(part: DataPart) -> String {
    serde_json::to_value(part)
        .unwrap()
        .as_str()
        .unwrap()
        .to_owned()
}

/// A harness that listens to `data://changed`.
fn data_harness(hub: HubMode, git_env: Option<Arc<AgentEnv>>) -> (Harness, mpsc::Receiver<Value>) {
    Harness::start(hub, None, git_env, |app| listen(app, DATA_CHANGED))
}

/// The next `data://changed` is the one of `part`, and the surface entry of
/// `command` names the event in its `tells` (review of PR #559, P3-4).
fn assert_data_event(received: &mpsc::Receiver<Value>, part: DataPart, command: &str) {
    let payload = received
        .recv_timeout(LIMIT)
        .unwrap_or_else(|_| panic!("no data://changed for {}", part_name(part)));
    assert_eq!(payload, json!({ "part": part_name(part) }));
    let rule = aichatrooms_remote::surface::command(command)
        .unwrap_or_else(|| panic!("{command} has no surface entry"));
    assert!(
        rule.tells.contains(&DATA_CHANGED),
        "the surface entry of {command} does not tell {DATA_CHANGED}"
    );
}

/// No `data://changed` came since the last check. The test sends a fence
/// event of another part through the sink of the core: the lane of the
/// window keeps the order of emit, and a command sends its event before it
/// answers, so the fence comes first only when the command sent nothing.
fn assert_no_data_event(harness: &Harness, received: &mpsc::Receiver<Value>, part: DataPart) {
    let fence = if part == DataPart::Templates {
        DataPart::Worktrees
    } else {
        DataPart::Templates
    };
    harness
        .core
        .events()
        .emit(UiEvent::DataChanged(DataChanged { part: fence }));
    let payload = received.recv_timeout(LIMIT).unwrap();
    assert_eq!(
        payload,
        json!({ "part": part_name(fence) }),
        "a failed write of {} sent data://changed",
        part_name(part)
    );
}

/// Makes each write of `table` fail (`on`), or lets it go again. A second
/// connection to the database of the harness adds a trigger for each kind of
/// write: the reads of the command still work, and only its write fails
/// (review of PR #559, P1-1).
fn fail_writes(harness: &Harness, table: &str, on: bool) {
    use sqlx::ConnectOptions;
    let path = harness.dir.path().join(store::DATABASE_FILE);
    harness.block_on(async {
        let mut connection = sqlx::sqlite::SqliteConnectOptions::new()
            .filename(&path)
            .busy_timeout(LIMIT)
            .connect()
            .await
            .unwrap();
        for kind in ["INSERT", "UPDATE", "DELETE"] {
            let name = format!("test_fail_{table}_{}", kind.to_lowercase());
            let sql = if on {
                format!(
                    "CREATE TRIGGER {name} BEFORE {kind} ON {table} \
                     BEGIN SELECT RAISE(ABORT, 'the test makes this write fail'); END"
                )
            } else {
                format!("DROP TRIGGER IF EXISTS {name}")
            };
            // The names come from the test itself, not from a user.
            sqlx::query(sqlx::AssertSqlSafe(sql))
                .execute(&mut connection)
                .await
                .unwrap();
        }
    });
}

/// The command fails at its write: `table` refuses each write. Then no
/// `data://changed` comes.
fn assert_failed_write_sends_none(
    harness: &Harness,
    received: &mpsc::Receiver<Value>,
    part: DataPart,
    table: &str,
    command: &str,
    args: Value,
) {
    fail_writes(harness, table, true);
    let answer = harness.invoke(command, args);
    fail_writes(harness, table, false);
    // The failure must be the one of the write: an error of another kind
    // (an argument that the command refuses first) proves nothing.
    let error = match answer {
        Ok(value) => panic!("{command} did not fail: {value}"),
        Err(error) => error,
    };
    assert_eq!(error_kind(&error), "database", "{command}: {error}");
    assert_no_data_event(harness, received, part);
}

#[test]
fn the_write_of_the_agent_defaults_sends_data_changed_and_a_failed_write_sends_none() {
    let (harness, received) = data_harness(HubMode::Stopped, None);
    let part = DataPart::AgentDefaults;
    let command = "set_agent_defaults";
    let mut bad = valid_args(command);
    bad["defaults"]["compactThreshold"] = json!(5);
    let error = harness.invoke(command, bad).unwrap_err();
    assert_eq!(error_kind(&error), "invalid", "{error}");
    assert_no_data_event(&harness, &received, part);
    assert_failed_write_sends_none(
        &harness,
        &received,
        part,
        "app_meta",
        command,
        valid_args(command),
    );
    harness.invoke(command, valid_args(command)).unwrap();
    assert_data_event(&received, part, command);
    assert_no_data_event(&harness, &received, part);
}

/// Phone issue 1.3 (`docs/design-phone.md`, section 11.2): the argument
/// `expectedPreset` of the window. A form that loaded another preset than
/// the stored one gets `conflict` with the text of the design, the core
/// writes nothing and sends no `data://changed`. Then the form that loaded
/// the stored preset saves, also Full auto.
#[test]
fn a_stale_set_agent_defaults_gives_conflict_and_writes_nothing() {
    let (harness, received) = data_harness(HubMode::Stopped, None);
    let part = DataPart::AgentDefaults;
    let command = "set_agent_defaults";
    let mut full_auto = valid_args(command);
    full_auto["defaults"]["permissionPreset"] = json!("full_auto");
    full_auto["expectedPreset"] = json!("ask");
    let error = harness.invoke(command, full_auto.clone()).unwrap_err();
    assert_eq!(error_kind(&error), "conflict", "{error}");
    assert!(
        error
            .to_string()
            .contains("This changed in the meantime. Look at the new values and try again."),
        "{error}"
    );
    assert_no_data_event(&harness, &received, part);
    let stored = harness.invoke("get_agent_defaults", json!({})).unwrap();
    assert_eq!(stored["permissionPreset"], json!("edit_worktree"));

    // A call with no `expectedPreset` is refused by the IPC layer.
    let mut missing = full_auto.clone();
    missing.as_object_mut().unwrap().remove("expectedPreset");
    assert!(harness.invoke(command, missing).is_err());
    assert_no_data_event(&harness, &received, part);

    full_auto["expectedPreset"] = json!("edit_worktree");
    harness.invoke(command, full_auto).unwrap();
    assert_data_event(&received, part, command);
    let stored = harness.invoke("get_agent_defaults", json!({})).unwrap();
    assert_eq!(stored["permissionPreset"], json!("full_auto"));
}

/// Phone issue 1.3 (`docs/design-phone.md`, section 11.2): `edit_member`
/// through the Tauri command compares `expectedPreset` with the stored preset
/// of the agent. A stale preset gives `conflict` and writes nothing; the
/// command with no `expectedPreset` is refused; the stored preset saves.
#[test]
fn a_stale_edit_member_gives_conflict_and_writes_nothing() {
    let harness = Harness::with(HubMode::Real, None);
    let command = "edit_member";
    let read = |harness: &Harness| {
        harness
            .invoke("get_member_settings", json!({ "memberId": REVIEWER }))
            .unwrap()
    };
    // The seeded reviewer runs on Full auto.
    assert_eq!(read(&harness)["permissionPreset"], json!("full_auto"));
    let mut ask = valid_args(command);
    ask["settings"]["permissionPreset"] = json!("ask");
    ask["settings"]["prompt"] = json!("A new prompt.");
    ask["expectedPreset"] = json!("edit_worktree");
    let error = harness.invoke(command, ask.clone()).unwrap_err();
    assert_eq!(error_kind(&error), "conflict", "{error}");
    assert!(
        error
            .to_string()
            .contains("This changed in the meantime. Look at the new values and try again."),
        "{error}"
    );
    let stored = read(&harness);
    assert_eq!(stored["permissionPreset"], json!("full_auto"));
    assert_eq!(stored["prompt"], json!("You are the reviewer."));

    // A call with no `expectedPreset` is refused by the IPC layer.
    let mut missing = ask.clone();
    missing.as_object_mut().unwrap().remove("expectedPreset");
    assert!(harness.invoke(command, missing).is_err());
    assert_eq!(read(&harness)["permissionPreset"], json!("full_auto"));

    // The expected preset is the stored preset, not the preset of the form.
    ask["expectedPreset"] = json!("full_auto");
    let view = harness.invoke(command, ask).unwrap();
    assert_eq!(view["permissionPreset"], json!("ask"));
    let stored = read(&harness);
    assert_eq!(stored["permissionPreset"], json!("ask"));
    assert_eq!(stored["prompt"], json!("A new prompt."));
}

#[test]
fn the_write_of_the_room_defaults_sends_data_changed_and_a_failed_write_sends_none() {
    let (harness, received) = data_harness(HubMode::Stopped, None);
    let part = DataPart::RoomDefaults;
    let command = "set_room_defaults";
    let mut bad = valid_args(command);
    bad["settings"]["depthCap"] = json!(0);
    let error = harness.invoke(command, bad).unwrap_err();
    assert_eq!(error_kind(&error), "invalid", "{error}");
    assert_no_data_event(&harness, &received, part);
    assert_failed_write_sends_none(
        &harness,
        &received,
        part,
        "app_meta",
        command,
        valid_args(command),
    );
    harness.invoke(command, valid_args(command)).unwrap();
    assert_data_event(&received, part, command);
    assert_no_data_event(&harness, &received, part);
}

#[test]
fn the_write_of_the_notifications_sends_data_changed_and_a_failed_write_sends_none() {
    let (harness, received) = data_harness(HubMode::Stopped, None);
    let part = DataPart::Notifications;
    let command = "set_notification_settings";
    let args = valid_args(command);
    assert_failed_write_sends_none(&harness, &received, part, "app_meta", command, args.clone());
    harness.invoke(command, args.clone()).unwrap();
    assert_data_event(&received, part, command);
    // A closed store: the write fails.
    harness.block_on(harness.core.store().close());
    let error = harness.invoke(command, args).unwrap_err();
    assert_eq!(error_kind(&error), "unavailable", "{error}");
    assert_no_data_event(&harness, &received, part);
}

#[test]
fn the_write_of_the_provider_settings_sends_data_changed_and_a_failed_write_sends_none() {
    let (harness, received) = data_harness(HubMode::Stopped, None);
    let part = DataPart::Providers;
    // An unknown provider, and a map that turns an opt-in on: no write.
    let error = harness
        .invoke(
            "set_api_key_fallback",
            json!({ "provider": "nobody", "on": true }),
        )
        .unwrap_err();
    assert_eq!(error_kind(&error), "not_found", "{error}");
    assert_no_data_event(&harness, &received, part);
    let on = json!({ "settings": { "apiKeyFallback": { FAKE: true } } });
    let error = harness
        .invoke("set_provider_settings", on.clone())
        .unwrap_err();
    assert_eq!(error_kind(&error), "invalid", "{error}");
    assert_no_data_event(&harness, &received, part);
    // The store refuses the write of each command.
    let turn_on = json!({ "provider": FAKE, "on": true });
    assert_failed_write_sends_none(
        &harness,
        &received,
        part,
        "app_meta",
        "set_api_key_fallback",
        turn_on.clone(),
    );
    assert_failed_write_sends_none(
        &harness,
        &received,
        part,
        "app_meta",
        "set_provider_settings",
        valid_args("set_provider_settings"),
    );
    // The switch turns the opt-in on, and the map keeps it on. Neither
    // releases a key route, so no supervisor is needed.
    harness.invoke("set_api_key_fallback", turn_on).unwrap();
    assert_data_event(&received, part, "set_api_key_fallback");
    harness.invoke("set_provider_settings", on).unwrap();
    assert_data_event(&received, part, "set_provider_settings");
    assert_no_data_event(&harness, &received, part);
}

#[test]
fn the_write_of_a_repository_trust_sends_data_changed_and_a_failed_write_sends_none() {
    let (harness, received) = data_harness(HubMode::Stopped, None);
    let part = DataPart::RepoTrust;
    let command = "set_repo_trust";
    let error = harness
        .invoke(
            command,
            json!({ "path": "relative/folder", "trusted": true }),
        )
        .unwrap_err();
    assert_eq!(error_kind(&error), "invalid", "{error}");
    assert_no_data_event(&harness, &received, part);
    // A folder that does not exist has no root: "not trusted" writes
    // nothing, so no event.
    let missing = harness.dir.path().join("gone");
    harness
        .invoke(
            command,
            json!({ "path": missing.to_string_lossy(), "trusted": false }),
        )
        .unwrap();
    assert_no_data_event(&harness, &received, part);
    let folder = harness.dir.path().join("repo");
    fs::create_dir_all(&folder).unwrap();
    let trust = json!({ "path": folder.to_string_lossy(), "trusted": true });
    assert_failed_write_sends_none(
        &harness,
        &received,
        part,
        "trusted_repos",
        command,
        trust.clone(),
    );
    let info = harness.invoke(command, trust).unwrap();
    assert_eq!(info["trusted"], true, "{info}");
    assert_data_event(&received, part, command);
    assert_no_data_event(&harness, &received, part);
}

#[test]
fn a_new_or_revoked_approval_rule_sends_data_changed_and_a_failed_write_sends_none() {
    // The supervisor answers each request. While `refuse` is on, it answers
    // with the error of a failed write of the rule (#577).
    let refuse = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let supervisor: SupervisorAnswer = {
        let refuse = Arc::clone(&refuse);
        Box::new(move |command| {
            if let SupervisorCommand::AnswerApproval { reply, .. } = command {
                let answer = if refuse.load(std::sync::atomic::Ordering::SeqCst) {
                    Err(SupervisorError::NotRecorded { rule: true })
                } else {
                    Ok(())
                };
                let _ = reply.send(answer);
            }
        })
    };
    let (harness, received) = Harness::start(HubMode::Stopped, Some(supervisor), None, |app| {
        listen(app, DATA_CHANGED)
    });
    let part = DataPart::ApprovalRules;
    let always =
        json!({ "approvalId": "a1", "answer": { "kind": "always_allow", "choice": "exact" } });
    harness
        .invoke(
            "answer_approval",
            json!({ "approvalId": "a1", "answer": { "kind": "allow_once" } }),
        )
        .unwrap();
    assert_no_data_event(&harness, &received, part);
    refuse.store(true, std::sync::atomic::Ordering::SeqCst);
    let error = harness
        .invoke("answer_approval", always.clone())
        .unwrap_err();
    assert_eq!(error_kind(&error), "database", "{error}");
    assert_no_data_event(&harness, &received, part);
    refuse.store(false, std::sync::atomic::Ordering::SeqCst);
    harness.invoke("answer_approval", always).unwrap();
    assert_data_event(&received, part, "answer_approval");

    // A rule in the store, as the supervisor writes it.
    let store = harness.core.store().supervisor();
    let rule = harness.block_on(async {
        let approval = store
            .open_approval(&ai_chatrooms::model::NewApproval {
                member_id: MemberId::from(IMPL),
                room_id: RoomId::from(ROOM),
                turn_id: None,
                permission_id: ai_chatrooms::model::PermissionId::from("p1"),
                tool: "Bash".into(),
                input_json: "{}".into(),
                match_key: "Bash:ls".into(),
                note: None,
                shell_line: None,
                unsandboxed: false,
            })
            .await
            .unwrap();
        store
            .answer_approval(
                &approval.id,
                ai_chatrooms::model::ApprovalState::Allowed,
                Some(&ai_chatrooms::model::NewRule::Exact),
                None,
            )
            .await
            .unwrap()
    });
    let error = harness
        .invoke("revoke_approval_rule", json!({ "ruleId": "nothing" }))
        .unwrap_err();
    assert_eq!(error_kind(&error), "not_found", "{error}");
    assert_no_data_event(&harness, &received, part);
    let revoke = json!({ "ruleId": rule.id });
    assert_failed_write_sends_none(
        &harness,
        &received,
        part,
        "approvals",
        "revoke_approval_rule",
        revoke.clone(),
    );
    harness.invoke("revoke_approval_rule", revoke).unwrap();
    assert_data_event(&received, part, "revoke_approval_rule");
    assert_no_data_event(&harness, &received, part);
}

#[test]
fn the_write_of_a_template_sends_data_changed_and_a_failed_write_sends_none() {
    let (harness, received) = data_harness(HubMode::Stopped, None);
    let part = DataPart::Templates;
    // The check of a template refuses a repository path that is not
    // absolute. `/repo` is not absolute on Windows: use the temporary folder
    // of the harness, as the other template tests do.
    let mut spec = new_room_spec();
    spec["repoPath"] = json!(harness.dir.path().to_string_lossy());
    let save = json!({ "name": "t", "spec": spec, "replace": false });
    let error = harness
        .invoke(
            "save_template",
            json!({ "name": "  ", "spec": spec, "replace": false }),
        )
        .unwrap_err();
    assert_eq!(error_kind(&error), "invalid", "{error}");
    assert_no_data_event(&harness, &received, part);
    assert_failed_write_sends_none(
        &harness,
        &received,
        part,
        "templates",
        "save_template",
        save.clone(),
    );
    let saved = harness.invoke("save_template", save).unwrap();
    assert_data_event(&received, part, "save_template");
    let error = harness
        .invoke("delete_template", json!({ "id": "nothing" }))
        .unwrap_err();
    assert_eq!(error_kind(&error), "not_found", "{error}");
    assert_no_data_event(&harness, &received, part);
    let delete = json!({ "id": saved["id"] });
    assert_failed_write_sends_none(
        &harness,
        &received,
        part,
        "templates",
        "delete_template",
        delete.clone(),
    );
    harness.invoke("delete_template", delete).unwrap();
    assert_data_event(&received, part, "delete_template");
    assert_no_data_event(&harness, &received, part);
}

#[test]
fn the_delete_of_a_worktree_sends_data_changed_and_a_failed_delete_sends_none() {
    let scratch = tempfile::tempdir().unwrap();
    let root = platform::canonicalize(scratch.path()).unwrap();
    let vars = isolated_git_vars(&root);
    let repo = root.join("repo");
    fs::create_dir_all(&repo).unwrap();
    let git = |args: &[&str]| {
        let status = std::process::Command::new("git")
            .arg("-C")
            .arg(&repo)
            .args(args)
            .env_clear()
            .envs(&vars)
            .status()
            .unwrap();
        assert!(status.success(), "git {args:?} failed");
    };
    git(&["init", "--quiet", "-b", "main"]);
    git(&[
        "-c",
        "user.name=test",
        "-c",
        "user.email=test@example.invalid",
        "commit",
        "--quiet",
        "--allow-empty",
        "-m",
        "first",
    ]);
    let env = Arc::new(AgentEnv::from_vars(vars.clone()));
    let (mut harness, received) = data_harness(HubMode::Stopped, Some(env));
    let part = DataPart::Worktrees;
    let command = "delete_worktree";

    // A closed room with an agent that has a worktree.
    let room_id = "room-wt";
    let plan = ai_chatrooms::worktree::plan(
        repo.to_str().unwrap(),
        "wt",
        &RoomId::from(room_id),
        "impl",
        None,
    );
    let room = Room {
        state: RoomState::Closed,
        ..room_row(room_id, "wt", "", repo.to_str(), 3000)
    };
    let agent = Member {
        id: MemberId::from("m-wt"),
        room_id: RoomId::from(room_id),
        worktree_path: Some(plan.path.to_string_lossy().into_owned()),
        branch: Some(plan.branch.clone()),
        ..agent_row(
            "m-wt",
            "impl",
            "implementer",
            MemberStatus::new(MemberState::Idle),
        )
    };
    tauri::async_runtime::block_on(
        harness
            .writer()
            .create_room(&room, std::slice::from_ref(&agent)),
    )
    .unwrap();
    let core_git = Arc::clone(harness.core.git().unwrap());
    harness.block_on(core_git.ensure(&plan, true)).unwrap();
    assert!(plan.path.is_dir());

    // An agent with no worktree: no delete, no event.
    let error = harness
        .invoke(command, json!({ "memberId": REVIEWER, "force": false }))
        .unwrap_err();
    assert_eq!(error_kind(&error), "invalid", "{error}");
    assert_no_data_event(&harness, &received, part);
    // git refuses the remove of a worktree with a change: no event.
    fs::write(plan.path.join("work.txt"), "not committed").unwrap();
    let error = harness
        .invoke(command, json!({ "memberId": "m-wt", "force": false }))
        .unwrap_err();
    assert_eq!(error_kind(&error), "invalid", "{error}");
    assert!(plan.path.is_dir());
    assert_no_data_event(&harness, &received, part);
    harness
        .invoke(command, json!({ "memberId": "m-wt", "force": true }))
        .unwrap();
    assert!(!plan.path.exists());
    assert_data_event(&received, part, command);
    assert_no_data_event(&harness, &received, part);
}

/// The commands of remote access do not wait for the core: with no service
/// (the core is still starting, or a core of the tests that starts no remote
/// access) the state says "off" and each change is `unavailable` (phone
/// issue 1.1). `list_folders` waits for the core and gives the list of the
/// roots (phone issue 3.3; `tests/folders.rs` tests its rules).
#[test]
fn the_commands_of_remote_access_answer_with_no_core_and_the_folder_browser_answers() {
    let app = app();
    let window = main_window(&app);
    // The core is still starting: the commands of remote access answer.
    for name in REMOTE_COMMANDS_WITHOUT_CORE {
        assert_remote_without_service(name, invoke_with(&window, name, valid_args(name)));
    }
    let view = invoke_with(&window, "get_remote_access", json!({})).unwrap();
    assert_eq!(view["state"]["kind"], "off");
    let harness = Harness::new(None, None);
    for name in REMOTE_COMMANDS_WITHOUT_CORE {
        assert_remote_without_service(name, harness.invoke(name, valid_args(name)));
    }
    let roots = harness
        .invoke("list_folders", valid_args("list_folders"))
        .unwrap();
    assert!(roots["path"].is_null(), "{roots}");
    assert!(roots["parent"].is_null(), "{roots}");
    assert!(roots["folders"].is_array(), "{roots}");
    assert_eq!(roots["more"], false, "{roots}");
    // Each change of the settings is one argument of its own.
    for change in [
        json!({ "kind": "turn_on" }),
        json!({ "kind": "start_at_login", "on": true }),
        json!({ "kind": "stay_awake", "value": "while_remote_access_is_on" }),
        json!({ "kind": "own_relay", "url": null }),
        json!({ "kind": "reset" }),
    ] {
        assert_remote_without_service(
            "set_remote_access",
            harness.invoke("set_remote_access", json!({ "change": change })),
        );
    }
}

/// `resultPreviewBytes` (`docs/design-phone.md`, section 6.5): both pages
/// cut a tool result to it, no value and a value over the maximum give the
/// 16 KiB of today, and 0 keeps no byte (review of PR #559, P1-2).
#[test]
fn read_transcript_and_read_turn_cut_a_tool_result_to_the_preview_size() {
    use ai_chatrooms::commands::RESULT_PREVIEW_BYTES;
    use ai_chatrooms::model::{SessionId, SessionOrigin, TurnEventKind, TurnTrigger};
    use ai_chatrooms::store::NewTurn;

    let harness = Harness::new(None, None);
    let length = 20 * 1024;
    let summary = "r".repeat(length);
    let turn = TurnId::from("t-preview");
    harness.block_on(async {
        let store = harness.core.store().supervisor();
        let member = MemberId::from(REVIEWER);
        let session = store
            .open_session(
                &member,
                &SessionId::from("s-preview"),
                SessionOrigin::Started,
                Route::Subscription,
                0,
            )
            .await
            .unwrap();
        store
            .begin_turn(&NewTurn {
                id: turn.clone(),
                member,
                session,
                trigger: TurnTrigger::Delivery,
                input: "input".into(),
            })
            .await
            .unwrap();
        store
            .append_turn_event(
                &turn,
                0,
                TurnEventKind::ToolResult,
                &json!({ "id": "t", "ok": true, "summary": summary }),
            )
            .await
            .unwrap();
    });
    // The bytes of the result that a page keeps, for each command.
    let kept = |preview: Option<u64>| -> Vec<(usize, Value)> {
        let mut transcript = json!({ "memberId": REVIEWER, "beforeTurnId": null, "limit": null });
        let mut one = json!({ "memberId": REVIEWER, "turnId": turn.as_str(), "afterIdx": null });
        if let Some(preview) = preview {
            transcript["resultPreviewBytes"] = json!(preview);
            one["resultPreviewBytes"] = json!(preview);
        }
        let page = harness.invoke("read_transcript", transcript).unwrap();
        assert_command_result("read_transcript", &page);
        let page_event = page[0]["events"][0].clone();
        let one_event = harness.invoke("read_turn", one).unwrap()["events"][0].clone();
        [page_event, one_event]
            .into_iter()
            .map(|event| {
                let payload: Value =
                    serde_json::from_str(event["payload"].as_str().unwrap()).unwrap();
                let summary = payload["summary"].as_str().unwrap();
                let text = summary.rsplit_once('\n').map_or(summary, |(kept, _)| kept);
                (text.len(), event["cutBytes"].clone())
            })
            .collect()
    };
    let default = RESULT_PREVIEW_BYTES;
    for (preview, bytes) in [
        (None, default),
        (Some(2048), 2048),
        (Some(0), 0),
        (Some(u64::from(u32::MAX)), default),
    ] {
        let expected = (bytes, json!(length - bytes));
        assert_eq!(kept(preview), [expected.clone(), expected], "{preview:?}");
    }
}

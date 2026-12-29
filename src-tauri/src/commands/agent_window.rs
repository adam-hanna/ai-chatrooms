//! #459 (`docs/design-agent-view.md`, sections 3 and 4.1): the agent output
//! window. `open_agent_window` makes or focuses the window `agent-<member
//! id>` (main window only). `get_agent` and `read_turn` are in the agent
//! list of `command_list.rs`: each window can call them.
//!
//! **The window check** (section 3.2). Each command of the agent list takes
//! the calling `Webview` and calls [`check_window`] after the core is ready:
//! a window with the label `agent-<X>` reads and stops only the member X.
//! The main window has no such limit. The ACL already refuses each other
//! command to an agent window (`capabilities/agent-commands.json`), and each
//! app command to a window with another label. The check refuses each other
//! label too, so that a later capability cannot widen it by mistake. For the
//! same reason, `open_agent_window` refuses each window but the main window
//! by its own check ([`check_opener`]).

use std::collections::BTreeSet;
use std::sync::{Mutex, PoisonError};

use tauri::{AppHandle, Manager, Runtime, State, Webview, WebviewUrl, WebviewWindowBuilder};

use super::support::{ready, store_error};
use super::transcript::{transcript_event, transcript_turn};
use crate::MAIN_WINDOW;
use crate::error::{CommandError, ErrorKind};
use crate::model::{AgentHeader, Member, MemberId, MemberKind, MemberView, TranscriptTurn, TurnId};
use crate::state::{Core, CoreState};
use crate::store::{StoreError, TurnCursor};

/// The prefix of the label of an agent window. The member ID follows it.
pub const AGENT_WINDOW_PREFIX: &str = "agent-";

/// The size of a new agent window, in logical pixels (section 3.1).
pub const AGENT_WINDOW_SIZE: (f64, f64) = (900.0, 700.0);

/// The smallest size of an agent window, in logical pixels.
pub const AGENT_WINDOW_MIN_SIZE: (f64, f64) = (480.0, 320.0);

/// The error text of a command of a window for another member.
pub const OTHER_MEMBER: &str = "this window shows another agent";

/// The error text of a window that is not the main window or an agent window.
pub const UNKNOWN_WINDOW: &str = "this window cannot call this command";

/// The error text of a member that has no agent window.
pub const NOT_AN_AGENT: &str = "this member is not an agent of a room";

/// Tells if `id` can be a member ID in a window label: at least one
/// character, and only ASCII letters, digits and `-`. The core makes each
/// member ID as UUID v7 text, so each real ID passes. A label can also hold
/// `/`, `:` and `_` (`is_label_valid` of Tauri), so a label with such a
/// character names no member.
fn is_member_id_text(id: &str) -> bool {
    !id.is_empty()
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
}

/// The label of the agent window of `member`, or `None` when the member ID
/// cannot be in a label.
#[must_use]
pub fn agent_window_label(member: &MemberId) -> Option<String> {
    is_member_id_text(member.as_str()).then(|| format!("{AGENT_WINDOW_PREFIX}{}", member.as_str()))
}

/// The member of an agent window label, or `None` when `label` is not the
/// label of an agent window. The inverse of [`agent_window_label`].
#[must_use]
pub fn label_member(label: &str) -> Option<MemberId> {
    label
        .strip_prefix(AGENT_WINDOW_PREFIX)
        .filter(|id| is_member_id_text(id))
        .map(MemberId::from)
}

/// The window check of section 3.2. The main window can name each member.
/// An agent window can name only its own member. Each other label is
/// refused.
///
/// # Errors
///
/// Returns a [`CommandError`] of the kind `invalid`.
pub fn check_window(label: &str, member: &MemberId) -> Result<(), CommandError> {
    if label == MAIN_WINDOW {
        return Ok(());
    }
    match label_member(label) {
        Some(own) if own == *member => Ok(()),
        Some(_) => Err(CommandError::new(ErrorKind::Invalid, OTHER_MEMBER)),
        None => Err(CommandError::new(ErrorKind::Invalid, UNKNOWN_WINDOW)),
    }
}

/// The check of the window that calls `open_agent_window`: only the main
/// window opens an agent window. The ACL already refuses the command to each
/// other window; this check holds also when a later capability widens it.
///
/// # Errors
///
/// Returns a [`CommandError`] of the kind `invalid`.
pub fn check_opener(label: &str) -> Result<(), CommandError> {
    if label == MAIN_WINDOW {
        Ok(())
    } else {
        Err(CommandError::new(ErrorKind::Invalid, UNKNOWN_WINDOW))
    }
}

/// The labels of the agent windows that a call of `open_agent_window` makes
/// now. Tauri inserts a new window in its map only after the main thread
/// made it, so two calls at the same time could both build a window with
/// the same label. The second call sees the label here and does nothing:
/// the first call shows the window. The main thread never takes the lock.
#[derive(Debug, Default)]
pub struct OpeningWindows(Mutex<BTreeSet<String>>);

impl OpeningWindows {
    /// Claims `label` for one build. Returns `None` when another call
    /// builds that window now. The claim ends when the guard is dropped,
    /// also after a failed build.
    pub fn claim(&self, label: &str) -> Option<OpeningClaim<'_>> {
        let mut labels = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        labels.insert(label.to_owned()).then(|| OpeningClaim {
            windows: self,
            label: label.to_owned(),
        })
    }
}

/// The claim of one label of [`OpeningWindows`].
#[derive(Debug)]
pub struct OpeningClaim<'a> {
    windows: &'a OpeningWindows,
    label: String,
}

impl Drop for OpeningClaim<'_> {
    fn drop(&mut self) {
        self.windows
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.label);
    }
}

/// [`check_window`] with a log line for a refusal.
pub(super) fn check_caller<R: Runtime>(
    webview: &Webview<R>,
    command: &'static str,
    member: &MemberId,
) -> Result<(), CommandError> {
    check_window(webview.label(), member).inspect_err(|error| {
        tracing::warn!(
            command,
            window = webview.label(),
            member = %member,
            reason = %error.message,
            "the window check refused the command"
        );
    })
}

/// The member row of an agent of a room that exists, also a removed agent
/// (its history stays). The moderator is an agent.
///
/// # Errors
///
/// Returns a [`CommandError`]: `invalid` for each other member.
pub async fn agent_member_with(
    core: &Core,
    command: &'static str,
    member_id: &MemberId,
) -> Result<Member, CommandError> {
    let member = core
        .store()
        .member(member_id)
        .await
        .map_err(|error| store_error(command, error))?;
    match member {
        Some(member) if member.kind == MemberKind::Agent => Ok(member),
        _ => {
            tracing::debug!(command, member = %member_id, "not an agent");
            Err(CommandError::new(ErrorKind::Invalid, NOT_AN_AGENT))
        }
    }
}

/// The title of the agent window: `<member name> · <productName>`. A member
/// name matches `[a-z0-9-]{1,24}` (`check_agent_name`), so no character of
/// it can change the order of the title.
#[must_use]
pub fn agent_window_title(member_name: &str, product_name: &str) -> String {
    format!("{member_name} · {product_name}")
}

/// Makes the agent window of `member_id`, or focuses it when it exists
/// (section 3.1). An `async` command: it holds no lock while the window is
/// made, because `WebviewWindowBuilder::build` waits for the main thread.
///
/// # Errors
///
/// Returns a [`CommandError`].
#[tauri::command]
pub async fn open_agent_window<R: Runtime>(
    app: AppHandle<R>,
    webview: Webview<R>,
    core: State<'_, CoreState>,
    member_id: MemberId,
) -> Result<(), CommandError> {
    const COMMAND: &str = "open_agent_window";
    let core = ready(&core, COMMAND).await?;
    check_opener(webview.label()).inspect_err(|error| {
        tracing::warn!(
            command = COMMAND,
            window = webview.label(),
            reason = %error.message,
            "the window check refused the command"
        );
    })?;
    tracing::debug!(command = COMMAND, member = %member_id, "command");
    let member = agent_member_with(&core, COMMAND, &member_id).await?;
    let Some(label) = agent_window_label(&member.id) else {
        return Err(CommandError::new(ErrorKind::Invalid, NOT_AN_AGENT));
    };
    if focus(&app, &label) {
        return Ok(());
    }
    // The set is managed at the first open: `manage` does nothing when it
    // exists.
    app.manage(OpeningWindows::default());
    let Some(opening) = app.try_state::<OpeningWindows>() else {
        return Err(CommandError::new(
            ErrorKind::Internal,
            "the app could not open the window",
        ));
    };
    let Some(_claim) = opening.claim(&label) else {
        // Another call builds this window now, and shows it.
        return Ok(());
    };
    // A build that ended between the first look and the claim.
    if focus(&app, &label) {
        return Ok(());
    }
    let title = agent_window_title(&member.name, &app.package_info().name);
    let built = WebviewWindowBuilder::new(&app, &label, WebviewUrl::App("index.html".into()))
        .title(title)
        .inner_size(AGENT_WINDOW_SIZE.0, AGENT_WINDOW_SIZE.1)
        .min_inner_size(AGENT_WINDOW_MIN_SIZE.0, AGENT_WINDOW_MIN_SIZE.1)
        .build();
    match built {
        Ok(_) => Ok(()),
        Err(error) => {
            tracing::warn!(command = COMMAND, %error, "cannot make the agent window");
            Err(CommandError::new(
                ErrorKind::Internal,
                "the app could not open the window",
            ))
        }
    }
}

/// Shows and focuses the window `label`. Returns `false` when it does not
/// exist.
fn focus<R: Runtime>(app: &AppHandle<R>, label: &str) -> bool {
    let Some(window) = app.get_webview_window(label) else {
        return false;
    };
    for (step, result) in [
        ("unminimize", window.unminimize()),
        ("show", window.show()),
        ("focus", window.set_focus()),
    ] {
        if let Err(error) = result {
            tracing::debug!(step, %error, "cannot bring the agent window to the front");
        }
    }
    true
}

/// The header of the agent window: the member and its room (section 4.1).
///
/// # Errors
///
/// Returns a [`CommandError`].
#[tauri::command]
pub async fn get_agent<R: Runtime>(
    webview: Webview<R>,
    core: State<'_, CoreState>,
    member_id: MemberId,
) -> Result<AgentHeader, CommandError> {
    const COMMAND: &str = "get_agent";
    let core = ready(&core, COMMAND).await?;
    check_caller(&webview, COMMAND, &member_id)?;
    get_agent_with(&core, member_id).await
}

/// The body of [`get_agent`]. The room, its members and their pending counts
/// come from one read transaction (`Store::room_snapshot`).
///
/// # Errors
///
/// Returns a [`CommandError`]: `invalid` when the member is not an agent of
/// a room that exists.
pub async fn get_agent_with(core: &Core, member_id: MemberId) -> Result<AgentHeader, CommandError> {
    const COMMAND: &str = "get_agent";
    tracing::debug!(command = COMMAND, member = %member_id, "command");
    let member = agent_member_with(core, COMMAND, &member_id).await?;
    let snapshot = core
        .store()
        .room_snapshot(&member.room_id)
        .await
        .map_err(|error| store_error(COMMAND, error))?;
    let Some(rows) = snapshot else {
        return Err(CommandError::new(ErrorKind::Invalid, NOT_AN_AGENT));
    };
    // The row of the snapshot: the same point in time as the room.
    let Some(member) = rows.members.iter().find(|row| row.id == member_id) else {
        return Err(CommandError::new(ErrorKind::Invalid, NOT_AN_AGENT));
    };
    let pending = rows
        .pending
        .iter()
        .find_map(|(id, count)| (*id == member_id).then_some(*count))
        .unwrap_or(0);
    Ok(AgentHeader {
        member: MemberView::from_member(member, pending),
        room_id: rows.room.id,
        room_name: rows.room.name,
        room_state: rows.room.state,
    })
}

/// One turn of `member_id` with only the rows with `idx > after_idx` (each
/// row when `None`; section 4.1).
///
/// # Errors
///
/// Returns a [`CommandError`].
#[tauri::command]
pub async fn read_turn<R: Runtime>(
    webview: Webview<R>,
    core: State<'_, CoreState>,
    member_id: MemberId,
    turn_id: TurnId,
    after_idx: Option<u32>,
) -> Result<TranscriptTurn, CommandError> {
    const COMMAND: &str = "read_turn";
    let core = ready(&core, COMMAND).await?;
    check_caller(&webview, COMMAND, &member_id)?;
    read_turn_with(&core, member_id, turn_id, after_idx).await
}

/// The error text of a turn that is not a turn of the member, or that the
/// supervisor did not write yet.
pub const NO_SUCH_TURN: &str = "this turn is not a turn of this agent";

/// The body of [`read_turn`].
///
/// # Errors
///
/// Returns a [`CommandError`]: `invalid` when the turn row is not a turn of
/// the member (also when it is not written yet).
pub async fn read_turn_with(
    core: &Core,
    member_id: MemberId,
    turn_id: TurnId,
    after_idx: Option<u32>,
) -> Result<TranscriptTurn, CommandError> {
    const COMMAND: &str = "read_turn";
    tracing::debug!(command = COMMAND, member = %member_id, turn = %turn_id, "command");
    // `idx > after_idx`. No row has the index `u32::MAX + 1`, so a cursor
    // at `u32::MAX` gives no row.
    let (from_idx, to_idx) = match after_idx {
        None => (0, None),
        Some(after) => match after.checked_add(1) {
            Some(from) => (from, None),
            None => (0, Some(0)),
        },
    };
    let pages = core
        .store()
        .turns_map(
            &member_id,
            &TurnCursor::At(turn_id),
            1,
            from_idx,
            to_idx,
            transcript_event,
        )
        .await
        .map_err(|error| match error {
            StoreError::NotFound(detail) => {
                tracing::debug!(command = COMMAND, %detail, "no such turn");
                CommandError::new(ErrorKind::Invalid, NO_SUCH_TURN)
            }
            other => store_error(COMMAND, other),
        })?;
    pages
        .into_iter()
        .next()
        .map(transcript_turn)
        .ok_or_else(|| CommandError::new(ErrorKind::Invalid, NO_SUCH_TURN))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_main_window_opens_an_agent_window() {
        assert!(check_opener(MAIN_WINDOW).is_ok());
        for label in ["agent-m1", "agent-", "other", ""] {
            let error = check_opener(label).unwrap_err();
            assert_eq!(error.kind, ErrorKind::Invalid, "{label}");
            assert_eq!(error.message, UNKNOWN_WINDOW, "{label}");
        }
    }

    #[test]
    fn a_label_that_opens_now_cannot_be_claimed_again_until_the_claim_ends() {
        let opening = OpeningWindows::default();
        let first = opening.claim("agent-m1").unwrap();
        assert!(opening.claim("agent-m1").is_none());
        // Another label is free.
        let other = opening.claim("agent-m2").unwrap();
        drop(first);
        assert!(opening.claim("agent-m1").is_some());
        drop(other);
        assert!(opening.0.lock().unwrap().is_empty());
    }

    #[test]
    fn a_member_id_gives_a_label_and_the_label_gives_the_member_back() {
        for id in ["0193f0c2-7a1b-7c3d-8e4f-0123456789ab", "m-impl", "A1", "x"] {
            let member = MemberId::from(id);
            let label = agent_window_label(&member).unwrap();
            assert_eq!(label, format!("agent-{id}"));
            assert_eq!(label_member(&label), Some(member));
        }
    }

    #[test]
    fn a_text_that_cannot_be_a_member_id_gives_no_label() {
        for id in ["", "a/b", "a:b", "a_b", "a b", "é", "a\nb"] {
            assert_eq!(agent_window_label(&MemberId::from(id)), None, "{id:?}");
        }
        for label in [
            "main",
            "agent-",
            "agent",
            "agentm1",
            "Agent-m1",
            "agent-a/b",
            "agent-a:b",
            "agent-a_b",
            "other-agent-m1",
        ] {
            assert_eq!(label_member(label), None, "{label:?}");
        }
    }

    #[test]
    fn the_main_window_can_name_each_member() {
        for id in ["m1", "m2", "anything"] {
            check_window("main", &MemberId::from(id)).unwrap();
        }
    }

    #[test]
    fn an_agent_window_can_name_only_its_own_member() {
        check_window("agent-m1", &MemberId::from("m1")).unwrap();
        for other in ["m2", "m1x", "m", "M1", ""] {
            let error = check_window("agent-m1", &MemberId::from(other)).unwrap_err();
            assert_eq!(error.kind, ErrorKind::Invalid, "{other:?}");
            assert_eq!(error.message, OTHER_MEMBER);
        }
    }

    #[test]
    fn each_other_label_is_refused() {
        for label in ["", "agent-", "agent-a:b", "agent-a/m1", "other", "mainx"] {
            let error = check_window(label, &MemberId::from("m1")).unwrap_err();
            assert_eq!(error.kind, ErrorKind::Invalid, "{label:?}");
            assert_eq!(error.message, UNKNOWN_WINDOW, "{label:?}");
        }
    }

    #[test]
    fn the_title_puts_the_member_name_first() {
        assert_eq!(
            agent_window_title("impl", "AI Chatrooms"),
            "impl · AI Chatrooms"
        );
    }
}

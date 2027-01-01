//! The session effects of the member actor (`docs/design-m3.md`, sections
//! 9 and 10.1): [`apply`] (`Effect::Apply`), and the first turns `Adopted`
//! ([`adopt_first_turn`]) and `StartFresh` ([`start_fresh_first_turn`]).
//!
//! [`SessionHooks`] holds the state of this file in the actor.
//!
//! - **`apply`** is a pending driver call, as `prompt`: `set_model` when the
//!   model or the effort changed, then `set_permission_preset` when the
//!   preset changed. A part that did not change keeps the value of the
//!   member row (the actor reads the row at each Edit). `RestartNeeded` or
//!   `Unsupported` of `set_model` ends the call: the reload carries each
//!   value. The time limit is the limit of `prompt`.
//! - **The first turns** read the room, the roster and the messages from
//!   the store at the time of the turn. The adopted first turn has the
//!   instruction text (card, brief, prompt) and the catch-up of
//!   `members.catch_up` (design-m2 7.4). The Start fresh first turn has the
//!   last [`START_FRESH_MESSAGES`] messages of the room. The stored copy has
//!   no marker. Each text goes to a log only at debug level.
//!
//! M4 (`docs/design-m4.md`, section 13.1): [`drop_handoff_note`]
//! (`Effect::DropHandoffNote`, #311).

use super::{Actor, CallEnd};
use crate::drivers::DriverError;
use crate::hub::{ItemRouting, RosterEntry, TurnItem};
use crate::model::{CatchUpKind, Effort, MemberKind, PermissionPreset, Room, RoomId, Seq};
use crate::store::Store;
use crate::supervisor::card::render_instructions;
use crate::supervisor::machine::{Effect, Input};
use crate::supervisor::turn_input::{
    CatchUpInput, FirstTurn, TurnMarker, redact_marker_with, render_first_turn,
};

/// The count of messages in the first turn of Start fresh
/// (`docs/design-m3.md`, section 9.4).
pub const START_FRESH_MESSAGES: u32 = 20;

/// The session state of the actor.
#[derive(Debug, Default)]
pub(super) struct SessionHooks {}

/// M4, #311 (`docs/design-m4.md`, section 13.1): `Effect::DropHandoffNote`.
/// `SupervisorStore::drop_handoff_note` of the member. A failure gives
/// `EffectFailed(DropHandoffNote)` with the backoff of design 4.2.
pub(super) async fn drop_handoff_note(actor: &mut Actor) {
    let member = actor.member.id.clone();
    match actor.supervisor_store.drop_handoff_note(&member).await {
        Ok(cleared) => {
            tracing::debug!(member = %actor.id(), cleared, "Start fresh: the waiting handoff note is dropped");
            actor.effect_ok("DropHandoffNote");
        }
        Err(error) => actor.effect_failed(Effect::DropHandoffNote, &error),
    }
}

/// `Effect::Apply`: `set_model` and `set_permission_preset` as a pending
/// call, with the parts that changed. The result is `Input::Applied`.
pub(super) async fn apply(
    actor: &mut Actor,
    model: Option<Option<String>>,
    effort: Option<Option<Effort>>,
    preset: Option<PermissionPreset>,
) {
    let _ = &actor.session_hooks;
    let Some(slot) = actor.driver.clone() else {
        actor
            .ready
            .push_back(Input::Applied(Err(DriverError::NoSession)));
        return;
    };
    if actor.poisoned {
        // Only `shutdown` is valid on this driver; its `Exited` follows.
        actor
            .ready
            .push_back(Input::Applied(Err(DriverError::Exited { code: None })));
        return;
    }
    if actor.pending.is_some() {
        // The machine never gives two calls at a time (design 4.2).
        tracing::error!(member = %actor.id(), "an apply while a call is pending is refused");
        actor
            .ready
            .push_back(Input::Applied(Err(DriverError::Protocol(
                "the supervisor refused an apply while a call was pending".to_owned(),
            ))));
        return;
    }
    // `set_model` takes the model and the effort together: the part that
    // did not change keeps the value of the row.
    let set_model = (model.is_some() || effort.is_some()).then(|| {
        (
            model.unwrap_or_else(|| actor.member.model.clone()),
            effort.unwrap_or(actor.member.effort),
        )
    });
    tracing::debug!(
        member = %actor.id(),
        model = set_model.is_some(),
        preset = preset.is_some(),
        "apply the edited settings"
    );
    let limit = actor.ctx.limits.prompt;
    let sleep = actor.ctx.clock.sleep_until(actor.ctx.clock.now() + limit);
    actor
        .issue_call(Box::pin(async move {
            let mut driver = slot.lock_owned().await;
            let call = async {
                if let Some((model, effort)) = &set_model {
                    driver.set_model(model.as_deref(), *effort).await?;
                }
                if let Some(preset) = preset {
                    driver.set_permission_preset(preset).await?;
                }
                Ok(())
            };
            tokio::select! {
                result = call => CallEnd::done(Input::Applied(result)),
                () = sleep => CallEnd::dropped(Input::Applied(Err(DriverError::Timeout(limit)))),
            }
        }))
        .await;
}

/// A claim gave a batch: an Edit that the hub wrote and answered before
/// this batch goes to the machine first (`docs/design-m3.md`, section
/// 10.1). The actor reads its inbox only when its queue is empty, so the
/// command `Edited` of that Edit is still in the inbox. The hub writes the
/// row before it answers the Edit, and the same hub task answers the claim,
/// so the row has the new settings. The machine then returns the batch
/// with no attempt and applies first. The command `Edited` that comes later
/// finds the same settings and changes nothing. With equal settings this
/// gives no input, so it cannot loop. A failed read gives no input: the
/// command `Edited` still comes.
pub(super) async fn edited_before_batch(actor: &mut Actor) {
    // M5 (`docs/design-m5.md`, section 10.1): the row as the actor keeps it.
    // Issue #500: with the room switch, so a change of the switch also comes
    // before the batch.
    let read =
        super::read_launch_row(&actor.ctx.store, &actor.member.id, &actor.member.room_id).await;
    match read {
        Ok(Some(row)) if row.agent_settings() != actor.member.agent_settings() => {
            tracing::debug!(member = %actor.id(), "an Edit comes before the claimed batch");
            let settings = row.agent_settings();
            actor.member = row;
            actor.ready.push_back(Input::Edited(settings));
        }
        Ok(_) => {}
        Err(error) => {
            tracing::debug!(member = %actor.id(), %error, "cannot read the member before the batch");
        }
    }
}

/// The text of the first turn `Adopted` and its copy for the `turns` row
/// (section 11.5).
pub(super) async fn adopt_first_turn(actor: &mut Actor) -> Result<(String, String), DriverError> {
    let room = read_room(&actor.ctx.store, &actor.room.id).await?;
    let roster = actor
        .ctx
        .store
        .members(&room.id)
        .await
        .map_err(read_failed)?;
    let (instructions, _) = render_instructions(&room, &actor.member, &roster);
    let catch_up = actor.member.catch_up;
    let count = match catch_up.kind {
        CatchUpKind::LastMessages => catch_up.count,
        CatchUpKind::None | CatchUpKind::ModeratorSummary => 0,
    };
    let catch_up = catch_up_input(
        &actor.ctx.store,
        &actor.member,
        &room,
        &roster,
        actor.member.joined_seq,
        count,
        catch_up.kind,
    )
    .await?;
    let first = FirstTurn::Adopted {
        instructions,
        catch_up,
    };
    render(actor, &first, "the first turn of an adopted session")
}

/// The text of the first turn `StartFresh` and its copy for the `turns` row
/// (section 11.5): the last [`START_FRESH_MESSAGES`] messages of the room.
pub(super) async fn start_fresh_first_turn(
    actor: &mut Actor,
) -> Result<(String, String), DriverError> {
    let room = read_room(&actor.ctx.store, &actor.room.id).await?;
    let roster = actor
        .ctx
        .store
        .members(&room.id)
        .await
        .map_err(read_failed)?;
    let catch_up = catch_up_input(
        &actor.ctx.store,
        &actor.member,
        &room,
        &roster,
        room.next_seq,
        START_FRESH_MESSAGES,
        CatchUpKind::LastMessages,
    )
    .await?;
    render(
        actor,
        &FirstTurn::StartFresh(catch_up),
        "the first turn after Start fresh",
    )
}

fn read_failed(error: impl std::fmt::Display) -> DriverError {
    DriverError::Protocol(format!("the first turn cannot be built: {error}"))
}

/// The room row now: its name and its last `seq` can have changed since
/// the actor started.
async fn read_room(store: &Store, id: &RoomId) -> Result<Room, DriverError> {
    store
        .room(id)
        .await
        .map_err(read_failed)?
        .ok_or_else(|| read_failed("the room is gone"))
}

/// The catch-up of the last `count` messages before `before`, with the
/// active members (`docs/design-m2.md`, section 7.4). `reader` is the member
/// that gets it (M5: the reader of `Store::messages_before`).
async fn catch_up_input(
    store: &Store,
    reader: &crate::model::Member,
    room: &Room,
    members: &[crate::model::Member],
    before: Seq,
    count: u32,
    kind: CatchUpKind,
) -> Result<CatchUpInput, DriverError> {
    let messages = if count > 0 {
        store
            .messages_before(&room.id, &reader.id, before, count)
            .await
            .map_err(read_failed)?
    } else {
        Vec::new()
    };
    let roster = members
        .iter()
        .filter(|row| row.removed_at.is_none())
        .map(|row| RosterEntry {
            name: row.name.clone(),
            role: row.role.clone(),
            kind: row.kind,
            is_moderator: row.is_moderator,
            about: None,
            prompt: None,
        })
        .collect();
    let items = messages
        .iter()
        .map(|message| {
            let sender = members.iter().find(|row| row.id == message.from);
            TurnItem {
                seq: message.seq,
                from_name: sender.map_or_else(|| message.from.to_string(), |row| row.name.clone()),
                from_kind: sender.map_or(MemberKind::Agent, |row| row.kind),
                kind: message.kind,
                reply_to: message.reply_to,
                body: message.body.clone(),
                routing: ItemRouting::Plain,
            }
        })
        .collect();
    Ok(CatchUpInput {
        room_name: room.name.clone(),
        recipient_name: reader.name.clone(),
        roster,
        items,
        kind,
    })
}

/// The text with a new marker, and its copy with no marker.
fn render(
    actor: &Actor,
    first: &FirstTurn,
    what: &'static str,
) -> Result<(String, String), DriverError> {
    let marker = TurnMarker::random().map_err(|error| {
        DriverError::Protocol(format!(
            "the first turn cannot be built: no random marker: {error}"
        ))
    })?;
    let text = render_first_turn(first, &marker);
    let stored = redact_marker_with(&text, &marker);
    tracing::debug!(member = %actor.id(), what, text = %stored, "a first turn");
    Ok((text, stored))
}

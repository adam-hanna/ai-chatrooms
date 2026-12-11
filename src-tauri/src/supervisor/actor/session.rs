//! The session effects of the member actor (`docs/design-m3.md`, sections
//! 9 and 10.1): [`apply`] (`Effect::Apply`), and the first turns `Adopted`
//! ([`adopt_first_turn`]) and `StartFresh` ([`start_fresh_first_turn`]).
//!
//! [`SessionHooks`] holds the state of this file in the actor.
//!
//! Wave 0 (#270) gives the stubs. Issue #280 writes them.

use super::Actor;
use crate::drivers::DriverError;
use crate::model::{Effort, PermissionPreset};
use crate::supervisor::machine::Input;

/// The session state of the actor.
#[derive(Debug, Default)]
pub(super) struct SessionHooks {}

/// `Effect::Apply`: `set_model` and `set_permission_preset` as a pending
/// call, with the parts that changed. The result is `Input::Applied`.
pub(super) async fn apply(
    actor: &mut Actor,
    model: Option<Option<String>>,
    effort: Option<Option<Effort>>,
    preset: Option<PermissionPreset>,
) {
    let _ = (model, effort, preset, &actor.session_hooks);
    actor
        .ready
        .push_back(Input::Applied(Err(DriverError::Unsupported(
            "apply (#280)",
        ))));
}

/// The text of the first turn `Adopted` and its copy for the `turns` row
/// (section 11.5).
pub(super) async fn adopt_first_turn(actor: &mut Actor) -> Result<(String, String), DriverError> {
    let _ = actor;
    Err(DriverError::Unsupported("the adopted first turn (#280)"))
}

/// The text of the first turn `StartFresh` and its copy for the `turns` row
/// (section 11.5).
pub(super) async fn start_fresh_first_turn(
    actor: &mut Actor,
) -> Result<(String, String), DriverError> {
    let _ = actor;
    Err(DriverError::Unsupported(
        "the Start fresh first turn (#280)",
    ))
}

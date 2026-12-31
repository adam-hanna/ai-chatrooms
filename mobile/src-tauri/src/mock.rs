//! The mock computer of a debug build (`docs/design-phone.md`, section 20.3):
//! the phone app starts with one paired computer that lives in memory and
//! answers each read with recorded answers (`fixtures/computer.json`). A start
//! on an emulator or a simulator thus contacts no relay and no computer, and
//! the build check of CI can show the screens.
//!
//! Only a debug build with the feature `mock-computer` has this module, and a
//! release build with the feature does not compile (`src/lib.rs`). The app
//! starts unlocked with it, because nobody can answer a prompt in CI.
//!
//! The recorded answers come from the invented data of the phone preview in a
//! browser (`src/phone/dev/fakeData.ts`), not from a real computer: PR #600
//! (the bridge) was not merged when this module was written. The answers are
//! data for the screens only; the mock computer has no ledger, no lanes and
//! does no change.

use std::path::Path;
use std::sync::Arc;

use aichatrooms_remote::hex;
use aichatrooms_remote::paired::{ComputerEntry, PairedList};
use aichatrooms_remote::wire::{Call, Reply};
use serde::Deserialize;
use serde_json::{Map, Value};

use crate::phone::NetworkMaker;
use crate::standin::{self, StandIn};

/// The recorded answers.
pub const FIXTURE: &str = include_str!("../fixtures/computer.json");

/// The key of the mock computer: obviously not a real key.
pub const MOCK_KEY: [u8; 32] = [0x11; 32];

/// The version of the mock computer: the version of this app.
pub const MOCK_VERSION: &str = env!("CARGO_PKG_VERSION");

/// The sentence of each change.
pub const NO_CHANGE: &str = "The mock computer of this debug build does no changes.";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Fixture {
    computer_name: String,
    answers: Map<String, Value>,
}

/// The answer of the mock computer to one call.
pub fn answer(answers: &Map<String, Value>, call: &Call) -> Reply {
    match answers.get(&call.command) {
        Some(value) => Reply::Done {
            value: value.clone(),
        },
        None if call.command == "mark_room_read" => Reply::Done { value: Value::Null },
        None => Reply::Failed {
            kind: "unavailable".to_owned(),
            message: NO_CHANGE.to_owned(),
        },
    }
}

/// The mock computer, with its recorded answers.
///
/// # Errors
///
/// A sentence when the fixture does not read.
pub fn computer() -> Result<StandIn, String> {
    let fixture: Fixture = serde_json::from_str(FIXTURE)
        .map_err(|error| format!("the fixture of the mock computer does not read: {error}"))?;
    let standin = StandIn::new(MOCK_KEY, &fixture.computer_name, MOCK_VERSION);
    let answers = Arc::new(fixture.answers);
    standin.answer_with(Arc::new(move |call| Some(answer(&answers, call))));
    Ok(standin)
}

/// Puts the mock computer in the list of the data folder, and gives the
/// network toward it. The mock computer takes each device key.
///
/// # Errors
///
/// A sentence when the fixture or the list does not read.
pub fn prepare(data_dir: &Path) -> Result<Arc<dyn NetworkMaker>, String> {
    let standin = computer()?;
    let list = PairedList::in_dir(data_dir);
    let key = hex::encode(&MOCK_KEY);
    let file = list.read().map_err(|error| error.to_string())?;
    if !file.computers.iter().any(|entry| entry.key == key) {
        list.add(ComputerEntry {
            key: key.clone(),
            relay: Some(standin::RELAY.to_owned()),
            computer_name: Some("Mock computer".to_owned()),
            name: None,
            paired_at: 0,
            last_seen: None,
        })
        .map_err(|error| error.to_string())?;
        list.set_current(Some(&key))
            .map_err(|error| error.to_string())?;
    }
    Ok(Arc::new(MockMaker(standin)))
}

/// The network toward the mock computer, which takes each device key.
struct MockMaker(StandIn);

impl NetworkMaker for MockMaker {
    fn make<'a>(
        &'a self,
        key: &'a aichatrooms_remote::identity::DeviceKey,
    ) -> aichatrooms_remote::client::BoxFuture<
        'a,
        Result<Arc<dyn aichatrooms_remote::client::Network>, String>,
    > {
        self.0.pair_device(standin::public_key(key));
        self.0.make(key)
    }
}

#[cfg(test)]
mod tests {
    use aichatrooms_remote::surface::{self, Effect};

    use super::*;

    #[test]
    fn each_recorded_answer_is_a_read_that_a_phone_may_call() {
        let fixture: Fixture = serde_json::from_str(FIXTURE).unwrap();
        assert!(!fixture.answers.is_empty());
        for command in fixture.answers.keys() {
            let rule = surface::command(command).unwrap_or_else(|| panic!("{command}"));
            assert!(surface::phone_may_call(command), "{command}");
            assert_eq!(rule.effect, Effect::Read, "{command} is not a read");
        }
    }

    #[test]
    fn a_change_gets_a_clear_refusal() {
        let fixture: Fixture = serde_json::from_str(FIXTURE).unwrap();
        let call = Call {
            command: "post_message".to_owned(),
            args: Value::Null,
            request_id: Some("a".repeat(32)),
            confirmation: None,
        };
        assert_eq!(
            answer(&fixture.answers, &call),
            Reply::Failed {
                kind: "unavailable".to_owned(),
                message: NO_CHANGE.to_owned()
            }
        );
    }
}

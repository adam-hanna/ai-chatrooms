//! IDs (`docs/design.md`, section 2.1).
//!
//! Each ID is a newtype of `String`. serde writes a newtype struct as its inner
//! value, so each ID is a plain string in JSON and in TypeScript. (ts-rs does
//! not read `#[serde(transparent)]`, so the types do not use it.) The core
//! makes `RoomId`, `MemberId`, `SessionRowId` and `InputId` as UUID v7 text. A
//! driver makes or reports `SessionId` (the vendor session), `TurnId` and
//! `PermissionId`. A `TurnId` is unique in the database: each driver returns a
//! UUID.

use std::fmt;

use serde::{Deserialize, Serialize};

/// A `seq` value: 1, 2, 3, ... in one room.
pub type Seq = i64;

/// Milliseconds since the Unix epoch.
pub type UnixMillis = i64;

/// Adds the common methods of an ID type.
macro_rules! id_impls {
    ($($name:ident),* $(,)?) => {$(
        impl $name {
            /// Makes a new ID from a UUID v7. The text sorts by creation time.
            pub fn new_v7() -> Self {
                Self(uuid::Uuid::now_v7().to_string())
            }

            /// Returns the ID as text.
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }

        impl From<String> for $name {
            fn from(value: String) -> Self {
                Self(value)
            }
        }

        impl From<&str> for $name {
            fn from(value: &str) -> Self {
                Self(value.to_owned())
            }
        }
    )*};
}

/// The ID of a room.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
pub struct RoomId(pub String);

/// The ID of a member of a room.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
pub struct MemberId(pub String);

/// The ID of a row of the table `sessions`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct SessionRowId(pub String);

/// The ID of a session of a CLI, as the vendor reports it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
pub struct SessionId(pub String);

/// The ID of a turn. Unique in the database.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
pub struct TurnId(pub String);

/// The ID of one turn input. The supervisor makes it before it calls `prompt`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct InputId(pub String);

/// The ID of a permission request of a CLI (M3).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct PermissionId(pub String);

/// The ID of a provider. It comes from the database or from a
/// `ProviderDescriptor`. Code outside `drivers/` never compares it with a
/// literal.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
pub struct ProviderId(pub String);

/// The ID of a room template (`docs/design-m2.md`, section 10).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
pub struct TemplateId(pub String);

/// The ID of a row of `approvals` (M3, `docs/design-m3.md`, section 3.3).
/// The core makes it as UUID v7 text.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
pub struct ApprovalId(pub String);

id_impls!(
    ApprovalId,
    TemplateId,
    RoomId,
    MemberId,
    SessionRowId,
    SessionId,
    TurnId,
    InputId,
    PermissionId,
    ProviderId,
);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_id_serializes_as_a_plain_string() {
        let id = RoomId::from("r1");
        assert_eq!(serde_json::to_value(&id).unwrap(), serde_json::json!("r1"));
        let back: RoomId = serde_json::from_value(serde_json::json!("r1")).unwrap();
        assert_eq!(back, id);
    }

    #[test]
    fn new_v7_gives_a_uuid_v7_and_a_new_value_each_time() {
        let a = MemberId::new_v7();
        let b = MemberId::new_v7();
        assert_ne!(a, b);
        let parsed = uuid::Uuid::parse_str(a.as_str()).unwrap();
        assert_eq!(parsed.get_version_num(), 7);
    }
}

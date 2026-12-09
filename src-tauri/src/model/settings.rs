//! The guardrail limits of a room and the hold of a member
//! (`docs/design-m2.md`, section 3.2; PRD 7.5, PRD 8.1).

use serde::{Deserialize, Serialize};

use super::{HoldReason, UnixMillis};

/// The guardrail limits of one room (PRD 7.5): the column
/// `rooms.settings_json`. Each field has a default, so an M1 row `{}` reads
/// as [`RoomSettings::default`]. [`SETTINGS_LIMITS`] gives the range of each
/// field.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "camelCase", default)]
pub struct RoomSettings {
    /// A message with a depth over the cap is stored `capped`, with no
    /// delivery.
    pub depth_cap: u32,
    pub turns_per_agent_per_hour: u32,
    pub concurrent_turns: u32,
    /// `None`: no budget.
    pub turn_budget: Option<u32>,
    /// 0: no duplicate check.
    pub duplicate_window_secs: u32,
    /// The time after which a message that the moderator did not decide goes
    /// to the human.
    pub routing_timeout_secs: u32,
}

impl Default for RoomSettings {
    /// The defaults of PRD 7.5.
    fn default() -> Self {
        Self {
            depth_cap: 12,
            turns_per_agent_per_hour: 30,
            concurrent_turns: 3,
            turn_budget: None,
            duplicate_window_secs: 60,
            routing_timeout_secs: 300,
        }
    }
}

/// The permitted values of one field of [`RoomSettings`], both ends included.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "camelCase")]
pub struct SettingRange {
    pub min: u32,
    pub max: u32,
}

impl SettingRange {
    /// `true` when `value` is in the range.
    pub fn contains(&self, value: u32) -> bool {
        (self.min..=self.max).contains(&value)
    }
}

/// The range of each field of [`RoomSettings`]. `turn_budget` is the range of
/// a value that is set: `None` is always permitted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "camelCase")]
pub struct SettingsLimits {
    pub depth_cap: SettingRange,
    pub turns_per_agent_per_hour: SettingRange,
    pub concurrent_turns: SettingRange,
    pub turn_budget: SettingRange,
    pub duplicate_window_secs: SettingRange,
    pub routing_timeout_secs: SettingRange,
}

/// The ranges of the room settings: one source for the hub and the UI
/// (`src/features/roomSettings/limits.ts` has the same values, and a test
/// there compares them with this text).
pub const SETTINGS_LIMITS: SettingsLimits = SettingsLimits {
    depth_cap: SettingRange { min: 1, max: 100 },
    turns_per_agent_per_hour: SettingRange { min: 1, max: 600 },
    concurrent_turns: SettingRange { min: 1, max: 16 },
    turn_budget: SettingRange {
        min: 1,
        max: 100_000,
    },
    duplicate_window_secs: SettingRange { min: 0, max: 3600 },
    routing_timeout_secs: SettingRange {
        min: 30,
        max: 86_400,
    },
};

/// Why a member does not get its deliveries now (PRD 8.1, `held`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "camelCase")]
pub struct Hold {
    pub reason: HoldReason,
    /// `TurnLimit`: always set. `RateLimited`: set when the CLI gives the
    /// reset time.
    pub until: Option<UnixMillis>,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn an_m1_row_reads_as_the_defaults() {
        let settings: RoomSettings = serde_json::from_str("{}").unwrap();
        assert_eq!(settings, RoomSettings::default());
        let partial: RoomSettings = serde_json::from_value(json!({ "depthCap": 4 })).unwrap();
        assert_eq!(
            partial,
            RoomSettings {
                depth_cap: 4,
                ..RoomSettings::default()
            }
        );
    }

    #[test]
    fn the_defaults_are_in_the_ranges() {
        let d = RoomSettings::default();
        let l = SETTINGS_LIMITS;
        assert!(l.depth_cap.contains(d.depth_cap));
        assert!(
            l.turns_per_agent_per_hour
                .contains(d.turns_per_agent_per_hour)
        );
        assert!(l.concurrent_turns.contains(d.concurrent_turns));
        assert!(l.duplicate_window_secs.contains(d.duplicate_window_secs));
        assert!(l.routing_timeout_secs.contains(d.routing_timeout_secs));
        assert_eq!(d.turn_budget, None);
    }

    #[test]
    fn settings_and_hold_have_camel_case_fields() {
        assert_eq!(
            serde_json::to_value(RoomSettings::default()).unwrap(),
            json!({
                "depthCap": 12, "turnsPerAgentPerHour": 30, "concurrentTurns": 3,
                "turnBudget": null, "duplicateWindowSecs": 60, "routingTimeoutSecs": 300
            })
        );
        assert_eq!(
            serde_json::to_value(Hold {
                reason: HoldReason::TurnLimit,
                until: Some(5)
            })
            .unwrap(),
            json!({ "reason": "turn_limit", "until": 5 })
        );
    }
}

//! The guardrail limits of a room and the hold of a member
//! (`docs/design-m2.md`, section 3.2; PRD 7.5, PRD 8.1), and the settings of
//! an agent and the defaults for new agents (`docs/design-m3.md`, section
//! 3.2; PRD 11.6, 11.8), and the settings of M4 (`docs/design-m4.md`,
//! section 3.1).

use std::collections::BTreeMap;
use std::ops::RangeInclusive;

use serde::{Deserialize, Serialize};

use super::{ContextPolicy, Effort, HoldReason, PermissionPreset, ProviderId, UnixMillis};

/// The guardrail limits of one room (PRD 7.5): the column
/// `rooms.settings_json`. Each field has a default, so an M1 row `{}` reads
/// as [`RoomSettings::default`]. [`SETTINGS_LIMITS`] gives the range of each
/// field.
///
/// Issue #447: each count limit on the work of the agents is an
/// `Option<u32>`. `None` (JSON `null`) is "no limit": the guardrail never
/// holds. A missing field reads as its default, so an old row keeps its
/// values. The two time limits stay a number.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "camelCase", default)]
pub struct RoomSettings {
    /// A message with a depth over the cap is stored `capped`, with no
    /// delivery. `None`: no cap.
    pub depth_cap: Option<u32>,
    /// `None`: no limit.
    pub turns_per_agent_per_hour: Option<u32>,
    /// `None`: no limit.
    pub concurrent_turns: Option<u32>,
    /// `None`: no budget.
    pub turn_budget: Option<u32>,
    /// 0: no duplicate check.
    pub duplicate_window_secs: u32,
    /// The time after which a message that the moderator did not decide goes
    /// to the human.
    pub routing_timeout_secs: u32,
    /// M5: the turn limit of the moderator in one hour (decision P8 of
    /// `docs/design-m5.md`). An M4 row reads the default. `None`: no limit.
    pub moderator_turns_per_hour: Option<u32>,
    /// M5: the most undecided messages of one agent (decision P8). An M4 row
    /// reads the default. `None`: no limit.
    pub waiting_per_agent: Option<u32>,
}

impl Default for RoomSettings {
    /// The defaults of PRD 7.5.
    fn default() -> Self {
        Self {
            depth_cap: Some(12),
            turns_per_agent_per_hour: Some(30),
            concurrent_turns: Some(3),
            turn_budget: None,
            duplicate_window_secs: 60,
            routing_timeout_secs: 300,
            moderator_turns_per_hour: Some(120),
            waiting_per_agent: Some(5),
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

/// The range of each field of [`RoomSettings`]. For a limit that can be
/// `None` (no limit), the range of a value that is set: `None` is always
/// permitted.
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
    /// M5.
    pub moderator_turns_per_hour: SettingRange,
    /// M5.
    pub waiting_per_agent: SettingRange,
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
    moderator_turns_per_hour: SettingRange { min: 1, max: 600 },
    waiting_per_agent: SettingRange { min: 1, max: 50 },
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

/// The range of the compaction threshold, in percent of the context window
/// (`docs/design-m3.md`, section 3.2).
pub const COMPACT_THRESHOLD_RANGE: RangeInclusive<u8> = 50..=95;

/// The default compaction threshold, in percent (section 8.7). An M1 or M2
/// member row with `compact_threshold` `NULL` reads as this value.
pub const DEFAULT_COMPACT_THRESHOLD: u8 = 75;

/// #459 (`docs/design-agent-view.md`, section 6.6): the most control
/// actions of the moderator on one agent in one hour. A fixed limit, not a
/// room setting. The human has no such limit.
pub const MAX_CONTROLS_PER_AGENT_HOUR: u32 = 6;

/// #459 (section 6.6): the most control actions of the moderator in one
/// room in one hour.
pub const MAX_CONTROLS_PER_ROOM_HOUR: u32 = 30;

/// Rounds a stored threshold to the nearest integer and clamps it to
/// [`COMPACT_THRESHOLD_RANGE`] (`members.compact_threshold` is `REAL`,
/// section 4.1). A value that is not a number gives the default.
pub fn clamp_compact_threshold(value: f64) -> u8 {
    if value.is_nan() {
        return DEFAULT_COMPACT_THRESHOLD;
    }
    let low = f64::from(*COMPACT_THRESHOLD_RANGE.start());
    let high = f64::from(*COMPACT_THRESHOLD_RANGE.end());
    // The value is a whole number in 50..=95, so the cast is exact.
    value.round().clamp(low, high) as u8
}

/// The editable settings of a running agent (PRD 11.6). `edit_member`
/// replaces all of them (`docs/design-m3.md`, section 10.1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "camelCase")]
pub struct AgentSettings {
    pub role: String,
    /// The description of the agent for the other members (issue #428).
    /// Absent in the JSON of an earlier version: empty.
    #[serde(default)]
    pub about: String,
    pub prompt: String,
    /// `None`: the default of the CLI.
    pub model: Option<String>,
    /// `None`: the default of the CLI.
    pub effort: Option<Effort>,
    pub permission_preset: PermissionPreset,
    pub context_policy: ContextPolicy,
    /// Percent, in [`COMPACT_THRESHOLD_RANGE`].
    pub compact_threshold: u8,
}

impl Default for AgentSettings {
    /// No role, no prompt, the defaults of the CLI, and the defaults of a new
    /// agent ([`AgentDefaults`]).
    fn default() -> Self {
        Self {
            role: String::new(),
            about: String::new(),
            prompt: String::new(),
            model: None,
            effort: None,
            permission_preset: PermissionPreset::EditWorktree,
            context_policy: ContextPolicy::Compact,
            compact_threshold: DEFAULT_COMPACT_THRESHOLD,
        }
    }
}

/// The settings page, group "Defaults for new agents" (PRD 11.8, #52). The
/// `app_meta` key [`AGENT_DEFAULTS_KEY`], as JSON. A missing key or field
/// gives the default.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "camelCase", default)]
pub struct AgentDefaults {
    pub permission_preset: PermissionPreset,
    pub worker_policy: ContextPolicy,
    pub moderator_policy: ContextPolicy,
    pub compact_threshold: u8,
    /// The worktree toggle of a new agent (D10). Only when the room has a
    /// git repository.
    pub worktree: bool,
    /// M4 (PRD 11.8, proposed): the default of each role preset of the agent
    /// form. The key is a role preset name. Old JSON reads with an empty map.
    #[serde(default)]
    pub roles: BTreeMap<String, RoleDefault>,
}

/// The default of one role preset (`docs/design-m4.md`, section 3.1). Each
/// `None` keeps the value that the form has with no default.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "camelCase")]
pub struct RoleDefault {
    #[serde(default)]
    pub provider: Option<ProviderId>,
    /// An ID of `list_models`. The form drops it when the list lacks it.
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub effort: Option<Effort>,
}

/// The settings page, group "Providers" (decision 1 of `docs/design-m4.md`,
/// section 18). Absent or `false`: the provider never uses an API key.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "camelCase")]
pub struct ProviderSettings {
    #[serde(default)]
    pub api_key_fallback: BTreeMap<ProviderId, bool>,
}

/// The settings page, group "Notifications" (decision 6 of
/// `docs/design-m4.md`, section 18). The defaults are in `impl Default`.
/// Old JSON reads with the default of each missing field.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "camelCase", default)]
pub struct NotificationSettings {
    /// A member waits for an approval. Default `true`.
    pub approval: bool,
    /// A member is in `error`. Default `true`.
    pub agent_error: bool,
    /// A guardrail stopped work. Default `true`.
    pub guardrail: bool,
    /// No notice at all. Default `false`.
    pub quiet: bool,
    /// An agent moved to the API-key route (section 6.3). Default `true`.
    pub api_key_route: bool,
}

impl Default for NotificationSettings {
    fn default() -> Self {
        Self {
            approval: true,
            agent_error: true,
            guardrail: true,
            quiet: false,
            api_key_route: true,
        }
    }
}

impl Default for AgentDefaults {
    /// The defaults of `docs/design-m3.md`, section 3.2 (PRD 6.4, 8.5).
    fn default() -> Self {
        Self {
            permission_preset: PermissionPreset::EditWorktree,
            worker_policy: ContextPolicy::Compact,
            moderator_policy: ContextPolicy::Restart,
            compact_threshold: DEFAULT_COMPACT_THRESHOLD,
            worktree: true,
            roles: BTreeMap::new(),
        }
    }
}

/// The `app_meta` key of [`AgentDefaults`].
pub const AGENT_DEFAULTS_KEY: &str = "settings.agent_defaults";

/// The default of the switch "Check for updates" (decision D7 of
/// `docs/design-updater.md`, section 15: on, with no question at the first
/// start). The one place of this default: a missing key or field reads it.
pub const DEFAULT_UPDATE_AUTO_CHECK: bool = true;

/// The settings of the updater (`docs/design-updater.md`, section 5.2): the
/// `app_meta` key `settings.updates`, as JSON. A missing key or field gives
/// the default. A value that does not parse gives [`UpdateSettings::OFF`]:
/// when the switch cannot be read, the app sends no request. The UI reads
/// the switch in [`UpdateStatus`](super::UpdateStatus), so this type has no
/// binding.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct UpdateSettings {
    /// The switch "Check for updates". Off: the app sends no request.
    pub auto_check: bool,
    /// The version of "Skip this version". `None`: no version is skipped.
    pub skipped_version: Option<String>,
}

impl UpdateSettings {
    /// The value of a stored setting that cannot be read: no request.
    pub const OFF: Self = Self {
        auto_check: false,
        skipped_version: None,
    };
}

impl Default for UpdateSettings {
    fn default() -> Self {
        Self {
            auto_check: DEFAULT_UPDATE_AUTO_CHECK,
            skipped_version: None,
        }
    }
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
                depth_cap: Some(4),
                ..RoomSettings::default()
            }
        );
    }

    #[test]
    fn an_m4_row_reads_the_m5_limits_as_their_defaults() {
        // `docs/design-m5.md`, section 8.1: `rooms.settings_json` gets the two
        // new limits by their serde defaults.
        let m4 = json!({
            "depthCap": 4, "turnsPerAgentPerHour": 30, "concurrentTurns": 3,
            "turnBudget": null, "duplicateWindowSecs": 60, "routingTimeoutSecs": 300
        });
        let settings: RoomSettings = serde_json::from_value(m4).unwrap();
        assert_eq!(settings.moderator_turns_per_hour, Some(120));
        assert_eq!(settings.waiting_per_agent, Some(5));
        assert_eq!(settings.depth_cap, Some(4));
    }

    #[test]
    fn a_null_limit_is_no_limit_and_round_trips() {
        // Issue #447: `null` is "no limit"; a missing field is the default.
        let unlimited = json!({
            "depthCap": null, "turnsPerAgentPerHour": null, "concurrentTurns": null,
            "turnBudget": null, "duplicateWindowSecs": 60, "routingTimeoutSecs": 300,
            "moderatorTurnsPerHour": null, "waitingPerAgent": null
        });
        let settings: RoomSettings = serde_json::from_value(unlimited.clone()).unwrap();
        assert_eq!(
            settings,
            RoomSettings {
                depth_cap: None,
                turns_per_agent_per_hour: None,
                concurrent_turns: None,
                turn_budget: None,
                moderator_turns_per_hour: None,
                waiting_per_agent: None,
                ..RoomSettings::default()
            }
        );
        assert_eq!(serde_json::to_value(settings).unwrap(), unlimited);
        // A negative number is no value of the type: serde refuses it.
        assert!(
            serde_json::from_value::<RoomSettings>(json!({ "turnsPerAgentPerHour": -1 })).is_err()
        );
    }

    #[test]
    fn the_defaults_are_in_the_ranges() {
        let d = RoomSettings::default();
        let l = SETTINGS_LIMITS;
        let set = |value: Option<u32>| value.unwrap();
        assert!(l.depth_cap.contains(set(d.depth_cap)));
        assert!(
            l.turns_per_agent_per_hour
                .contains(set(d.turns_per_agent_per_hour))
        );
        assert!(l.concurrent_turns.contains(set(d.concurrent_turns)));
        assert!(l.duplicate_window_secs.contains(d.duplicate_window_secs));
        assert!(l.routing_timeout_secs.contains(d.routing_timeout_secs));
        assert!(
            l.moderator_turns_per_hour
                .contains(set(d.moderator_turns_per_hour))
        );
        assert!(l.waiting_per_agent.contains(set(d.waiting_per_agent)));
        assert_eq!(d.turn_budget, None);
    }

    #[test]
    fn the_threshold_is_rounded_and_clamped() {
        assert_eq!(clamp_compact_threshold(74.6), 75);
        assert_eq!(clamp_compact_threshold(74.4), 74);
        assert_eq!(clamp_compact_threshold(10.0), 50);
        assert_eq!(clamp_compact_threshold(120.0), 95);
        assert_eq!(clamp_compact_threshold(f64::NAN), DEFAULT_COMPACT_THRESHOLD);
        assert!(COMPACT_THRESHOLD_RANGE.contains(&DEFAULT_COMPACT_THRESHOLD));
    }

    #[test]
    fn missing_agent_defaults_read_as_the_default() {
        let defaults: AgentDefaults = serde_json::from_str("{}").unwrap();
        assert_eq!(defaults, AgentDefaults::default());
        assert_eq!(
            serde_json::to_value(AgentDefaults::default()).unwrap(),
            json!({
                "permissionPreset": "edit_worktree", "workerPolicy": "compact",
                "moderatorPolicy": "restart", "compactThreshold": 75, "worktree": true,
                "roles": {}
            })
        );
    }

    #[test]
    fn m3_agent_defaults_read_with_no_role_default() {
        let m3 = json!({
            "permissionPreset": "ask", "workerPolicy": "compact",
            "moderatorPolicy": "restart", "compactThreshold": 80, "worktree": false
        });
        let defaults: AgentDefaults = serde_json::from_value(m3).unwrap();
        assert!(defaults.roles.is_empty());
        assert_eq!(defaults.compact_threshold, 80);
        let with_role = json!({ "roles": { "reviewer": { "provider": "p", "effort": "high" } } });
        let defaults: AgentDefaults = serde_json::from_value(with_role).unwrap();
        assert_eq!(
            defaults.roles["reviewer"],
            RoleDefault {
                provider: Some(ProviderId::from("p")),
                model: None,
                effort: Some(Effort::High),
            }
        );
    }

    #[test]
    fn missing_provider_and_notification_settings_read_as_the_default() {
        let providers: ProviderSettings = serde_json::from_str("{}").unwrap();
        assert_eq!(providers, ProviderSettings::default());
        assert!(providers.api_key_fallback.is_empty());
        let notices: NotificationSettings = serde_json::from_str("{}").unwrap();
        assert_eq!(notices, NotificationSettings::default());
        assert_eq!(
            serde_json::to_value(NotificationSettings::default()).unwrap(),
            json!({ "approval": true, "agentError": true, "guardrail": true, "quiet": false,
                    "apiKeyRoute": true })
        );
        // A value with no `apiKeyRoute` reads with the default `true`.
        let old: NotificationSettings = serde_json::from_value(
            json!({ "approval": false, "agentError": true, "guardrail": true, "quiet": true }),
        )
        .unwrap();
        assert!(old.api_key_route);
        assert!(!old.approval);
    }

    #[test]
    fn settings_and_hold_have_camel_case_fields() {
        assert_eq!(
            serde_json::to_value(RoomSettings::default()).unwrap(),
            json!({
                "depthCap": 12, "turnsPerAgentPerHour": 30, "concurrentTurns": 3,
                "turnBudget": null, "duplicateWindowSecs": 60, "routingTimeoutSecs": 300,
                "moderatorTurnsPerHour": 120, "waitingPerAgent": 5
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

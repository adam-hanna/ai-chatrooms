//! Which event of the window ends a time away of the app lock, on which
//! system (#646; `docs/design-phone.md`, sections 12 and 24). `app.rs`
//! gives each window event to [`crate::phone::Phone::back_from`], and this
//! file decides. The host tests give each system by its name.
//!
//! - Android: `Resumed` (`onResume`) and `Focused(true)` end a time away.
//!   The activity is in front at `onResume`.
//! - iOS, with the scene manifest of `Info.ios.plist`: tao sends `Resumed`
//!   at "will enter foreground" and `Focused(true)` at "did become active".
//!   Only "did become active" ends a time away. After "will enter
//!   foreground" the scene can stay not active (a question of the system is
//!   open), and from that state a trip to the background sends no event:
//!   iOS sends "will resign active" only from the active state, and tao
//!   sends nothing at "did enter background". So `Resumed` keeps the time
//!   away open and the cover on. It locks at once when the time away is
//!   already at the limit.
//! - The answer to a question of the system (the camera question of a
//!   scan) ends a time away only on Android, where the answer comes before
//!   `Resumed`. On iOS the scan waits a short time for "did become active".
//! - iOS can end the one scene of the app in the background. tao then sends
//!   `Destroyed`, and no window comes back for the next scene. On iOS the
//!   app then stops, so that the next open is a new start.

/// The system, for the rules of this file. A run on a computer follows
/// Android.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum System {
    /// Android, and a run on a computer.
    Android,
    /// iOS with the scene manifest.
    Ios,
}

/// The system of this build.
pub const THIS_SYSTEM: System = if cfg!(target_os = "ios") {
    System::Ios
} else {
    System::Android
};

/// A return event of the window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Back {
    /// `Resumed`: Android `onResume`; iOS "will enter foreground".
    Foreground,
    /// `Focused(true)`: the window has the focus again; iOS "did become
    /// active".
    Active,
}

/// `true` when the return event `back` ends a time away on `system`: the
/// return rule of the lock runs, then the cover goes. Else the event only
/// locks when the time away is already at the limit.
pub const fn ends_time_away(system: System, back: Back) -> bool {
    !matches!((system, back), (System::Ios, Back::Foreground))
}

/// `true` when the answer to a question of the system ends a time away on
/// `system` (the return rule, `Phone::sheet_answered`). Else the scan waits
/// for the return event.
pub const fn answer_ends_time_away(system: System) -> bool {
    matches!(system, System::Android)
}

/// `true` when the app stops when its window ends (`Destroyed`) on
/// `system`.
pub const fn stops_when_the_window_ends(system: System) -> bool {
    matches!(system, System::Ios)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_did_become_active_ends_a_time_away_on_ios() {
        assert!(ends_time_away(System::Android, Back::Foreground));
        assert!(ends_time_away(System::Android, Back::Active));
        assert!(!ends_time_away(System::Ios, Back::Foreground));
        assert!(ends_time_away(System::Ios, Back::Active));
        assert!(answer_ends_time_away(System::Android));
        assert!(!answer_ends_time_away(System::Ios));
        assert!(!stops_when_the_window_ends(System::Android));
        assert!(stops_when_the_window_ends(System::Ios));
        assert_eq!(
            THIS_SYSTEM,
            System::Android,
            "the host tests run as Android"
        );
    }
}

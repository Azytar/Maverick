//! A repeat policy filters key events already delivered by X. No timers,
//! polling or extra grabs. A keycode identifies a hold, even when modifiers
//! change before the key comes up. The policy belongs to the resolved chord.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use crate::config::KeyRepeat;
use crate::types::Action;

#[derive(Default)]
pub(super) struct RepeatState {
    pub(super) detectable: bool,
    held: BTreeMap<u8, Hold>,
    // Unconfigured shortcuts retain the original per-chord rate limits.
    last_dispatch: BTreeMap<(u16, u32), Instant>,
}

struct Hold {
    last: u32,
    released_at: Option<u32>,
}

impl RepeatState {
    pub(super) fn clear(&mut self) {
        self.held.clear();
        self.last_dispatch.clear();
    }

    pub(super) fn release(&mut self, code: u8, time: u32) {
        if self.detectable {
            self.held.remove(&code);
        } else if let Some(hold) = self.held.get_mut(&code) {
            // Core autorepeat sends a synthetic release/press pair with the
            // same keycode and timestamp. Defer classification until press.
            hold.released_at = Some(time);
        }
    }

    pub(super) fn accept(
        &mut self,
        code: u8,
        time: u32,
        chord: (u16, u32),
        action: &Action,
        policy: Option<KeyRepeat>,
    ) -> bool {
        // A held layer key must not keep undoing its own action. An explicit
        // TOML policy still takes precedence, including for remapped shortcuts.
        let policy = match policy {
            Some(policy) => policy,
            None if matches!(
                action,
                Action::ToggleFloat | Action::FocusLayer | Action::ToggleFloatVisibility
            ) =>
            {
                KeyRepeat::Once
            }
            None => return self.accept_default(chord, action, Instant::now()),
        };
        if let Some(hold) = self.held.get_mut(&code) {
            if hold.released_at.take().is_none_or(|up| up == time) {
                // X timestamps are wrapping millisecond counters. Measure
                // from the last accepted event, never from a dropped repeat.
                match policy {
                    KeyRepeat::Once => return false,
                    KeyRepeat::Interval(ms) if time.wrapping_sub(hold.last) < ms => return false,
                    KeyRepeat::Interval(_) => {}
                }
            }
        }
        self.held.insert(
            code,
            Hold {
                last: time,
                released_at: None,
            },
        );
        true
    }

    fn accept_default(&mut self, chord: (u16, u32), action: &Action, now: Instant) -> bool {
        let interval = if matches!(action, Action::Spawn(_)) {
            Duration::from_millis(200)
        } else if action.is_repeatable() {
            return true;
        } else {
            Duration::from_millis(60)
        };
        if self
            .last_dispatch
            .get(&chord)
            .is_some_and(|t| now.duration_since(*t) < interval)
        {
            return false;
        }
        self.last_dispatch
            .retain(|_, t| now.duration_since(*t) <= Duration::from_secs(1));
        self.last_dispatch.insert(chord, now);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(state: &mut RepeatState, code: u8, time: u32, policy: KeyRepeat) -> bool {
        state.accept(
            code,
            time,
            (0, 0x1008ff12),
            &Action::Spawn(vec![]),
            Some(policy),
        )
    }

    #[test]
    fn one_shot_waits_for_release_but_allows_fast_taps() {
        let mut state = RepeatState {
            detectable: true,
            ..Default::default()
        };
        assert!(press(&mut state, 17, 0, KeyRepeat::Once));
        assert!(!press(&mut state, 17, 2500, KeyRepeat::Once));
        assert!(press(&mut state, 18, 2500, KeyRepeat::Once));
        state.release(18, 2510);
        assert!(!press(&mut state, 17, 2511, KeyRepeat::Once));
        state.release(17, 2512);
        assert!(press(&mut state, 17, 2512, KeyRepeat::Once));
        state.clear();
        assert!(state.detectable);
        assert!(press(&mut state, 17, 2513, KeyRepeat::Once));
    }

    #[test]
    fn core_repeat_pairs_do_not_rearm_one_shots() {
        let mut state = RepeatState::default();
        assert!(press(&mut state, 44, 10, KeyRepeat::Once));
        for tick in [300, 350, 400] {
            state.release(44, tick);
            assert!(!press(&mut state, 44, tick, KeyRepeat::Once));
        }
        state.release(44, 401);
        assert!(press(&mut state, 44, 402, KeyRepeat::Once));
    }

    #[test]
    fn interval_uses_last_accepted_event_across_timestamp_wrap() {
        let mut state = RepeatState::default();
        let policy = KeyRepeat::Interval(100);
        assert!(press(&mut state, 10, u32::MAX - 49, policy));
        for (time, expected) in [
            (0, false),
            (49, false),
            (50, true),
            (149, false),
            (150, true),
        ] {
            state.release(10, time);
            assert_eq!(press(&mut state, 10, time, policy), expected);
        }
        state.release(10, 154);
        assert!(press(&mut state, 10, 155, policy));
    }

    #[test]
    fn floating_toggles_ignore_holds_but_accept_a_fresh_press() {
        for action in [
            Action::ToggleFloat,
            Action::FocusLayer,
            Action::ToggleFloatVisibility,
        ] {
            let mut state = RepeatState {
                detectable: true,
                ..Default::default()
            };
            let chord = (64, 0x20);
            assert!(state.accept(65, 1, chord, &action, None));
            assert!(!state.accept(65, 500, chord, &action, None));
            state.release(65, 510);
            assert!(state.accept(65, 520, chord, &action, None));
            assert!(state.accept(65, 650, chord, &action, Some(KeyRepeat::Interval(100))));
        }
    }

    #[test]
    fn omitted_policy_keeps_per_chord_limits() {
        let mut state = RepeatState::default();
        let now = Instant::now();
        for (chord, action, ms) in [
            ((0, 1), Action::Spawn(vec![]), 200),
            ((0, 2), Action::ToggleMaximize, 60),
        ] {
            assert!(state.accept_default(chord, &action, now));
            assert!(!state.accept_default(chord, &action, now + Duration::from_millis(ms - 1)));
            assert!(state.accept_default(chord, &action, now + Duration::from_millis(ms)));
        }
        for _ in 0..3 {
            assert!(state.accept_default((0, 3), &Action::ViewNext, now));
        }
    }
}

//! Hold-vs-toggle press tracking for Linux global shortcut portal signals.

use std::time::{Duration, Instant};

/// Presses held longer than this stop recording when released (hold-to-talk),
/// matching Windows. Shorter presses toggle recording on the next tap.
pub const HOLD_THRESHOLD: Duration = Duration::from_millis(350);

/// Minimum spacing between two `Activated` signals when a portal backend does
/// not emit `Deactivated` (guards against accidental key repeat while avoiding
/// permanent latching).
const NO_DEACTIVATE_DEBOUNCE: Duration = Duration::from_millis(150);

/// Safety timeout if a backend that normally emits `Deactivated` drops one.
const STALE_HOLD_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PortalEvent {
    Toggle,
    Stop,
}

#[derive(Debug, Default)]
pub struct PortalPressState {
    press_started: Option<Instant>,
    last_activated: Option<Instant>,
    seen_deactivated: bool,
}

impl PortalPressState {
    pub fn on_activated(&mut self, now: Instant) -> Option<PortalEvent> {
        let since_last = self
            .last_activated
            .map(|last| now.saturating_duration_since(last));
        // Every signal refreshes the stamp, including ignored repeats: a
        // backend that repeats while held must not look stale between
        // repeats merely because none of them was accepted.
        self.last_activated = Some(now);
        if let Some(since_last) = since_last {
            if self.press_started.is_some() {
                if self.seen_deactivated && since_last < STALE_HOLD_TIMEOUT {
                    // Key repeat while held on a backend that emits Deactivated.
                    return None;
                }
                if !self.seen_deactivated && since_last < NO_DEACTIVATE_DEBOUNCE {
                    return None;
                }
            }
        }
        self.press_started = Some(now);
        Some(PortalEvent::Toggle)
    }

    pub fn on_deactivated(&mut self, now: Instant) -> Option<PortalEvent> {
        self.seen_deactivated = true;
        let started = self.press_started.take()?;
        (now.saturating_duration_since(started) > HOLD_THRESHOLD).then_some(PortalEvent::Stop)
    }

    pub fn reset(&mut self) {
        self.press_started = None;
        self.last_activated = None;
        self.seen_deactivated = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_tap_toggles_and_long_hold_stops_on_release() {
        let t0 = Instant::now();
        let mut state = PortalPressState::default();

        // Tap 1: start recording, quick release does not stop.
        assert_eq!(state.on_activated(t0), Some(PortalEvent::Toggle));
        assert_eq!(state.on_deactivated(t0 + Duration::from_millis(100)), None);

        // Tap 2: stop recording.
        let t1 = t0 + Duration::from_secs(1);
        assert_eq!(state.on_activated(t1), Some(PortalEvent::Toggle));
        assert_eq!(state.on_deactivated(t1 + Duration::from_millis(90)), None);

        // Hold: start on press, ignore repeat while held, stop on release after 350ms.
        let t2 = t0 + Duration::from_secs(2);
        assert_eq!(state.on_activated(t2), Some(PortalEvent::Toggle));
        assert_eq!(state.on_activated(t2 + Duration::from_millis(200)), None);
        assert_eq!(
            state.on_deactivated(t2 + Duration::from_millis(600)),
            Some(PortalEvent::Stop)
        );
    }

    #[test]
    fn backend_without_deactivated_never_gets_stuck() {
        let t0 = Instant::now();
        let mut state = PortalPressState::default();

        assert_eq!(state.on_activated(t0), Some(PortalEvent::Toggle));
        // Rapid duplicate is debounced.
        assert_eq!(state.on_activated(t0 + Duration::from_millis(50)), None);
        // Second intentional press toggles even with no Deactivated signal.
        assert_eq!(
            state.on_activated(t0 + Duration::from_millis(500)),
            Some(PortalEvent::Toggle)
        );
    }

    #[test]
    fn held_repeats_without_deactivated_never_toggle_again() {
        let t0 = Instant::now();
        let mut state = PortalPressState::default();

        assert_eq!(state.on_activated(t0), Some(PortalEvent::Toggle));
        // A second intentional press toggles.
        assert_eq!(
            state.on_activated(t0 + Duration::from_millis(500)),
            Some(PortalEvent::Toggle)
        );
        // Repeats every 33 ms while held: each one refreshes the stamp, so
        // none of them is 150 ms after the previous signal.
        let mut at = t0 + Duration::from_millis(500);
        for _ in 0..30 {
            at += Duration::from_millis(33);
            assert_eq!(state.on_activated(at), None);
        }
    }

    #[test]
    fn dropped_deactivated_recovers_after_timeout() {
        let t0 = Instant::now();
        let mut state = PortalPressState::default();

        assert_eq!(state.on_activated(t0), Some(PortalEvent::Toggle));
        assert_eq!(state.on_deactivated(t0 + Duration::from_millis(80)), None);

        // Second press whose Deactivated is lost.
        let t1 = t0 + Duration::from_secs(1);
        assert_eq!(state.on_activated(t1), Some(PortalEvent::Toggle));
        // After timeout, next press still works.
        assert_eq!(
            state.on_activated(t1 + STALE_HOLD_TIMEOUT + Duration::from_millis(1)),
            Some(PortalEvent::Toggle)
        );
        // Resetting (e.g. on ShortcutsChanged) clears an active press immediately.
        state.reset();
        assert_eq!(
            state.on_deactivated(t1 + STALE_HOLD_TIMEOUT + Duration::from_secs(1)),
            None
        );
    }
}

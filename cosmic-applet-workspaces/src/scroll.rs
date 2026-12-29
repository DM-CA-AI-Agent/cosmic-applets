// SPDX-License-Identifier: GPL-3.0-only

//! Turning scrolling into single steps between workspaces.

use std::time::{Duration, Instant};

/// The least time between two steps.
const RATE_LIMIT: Duration = Duration::from_millis(200);

#[derive(Default)]
pub struct Stepper {
    /// Scrolling which has not yet added up to a whole line.
    pending: f32,
    last: Option<Instant>,
}

impl Stepper {
    /// Adds `lines` of scrolling, positive for up. Returns the step it makes:
    /// -1 to the previous workspace, 1 to the next, or nothing.
    pub fn scroll(&mut self, lines: f32, now: Instant) -> Option<isize> {
        if self
            .last
            .is_some_and(|last| now.duration_since(last) < RATE_LIMIT)
        {
            return None;
        }
        self.pending += lines;
        if self.pending.abs() < 1.0 {
            return None;
        }
        let step = if self.pending > 0.0 { -1 } else { 1 };
        self.pending = 0.0;
        self.last = Some(now);
        Some(step)
    }
}

/// The index `step` away from `current`, wrapping around `len`.
pub fn wrap(current: usize, step: isize, len: usize) -> usize {
    (current as isize + step).rem_euclid(len.max(1) as isize) as usize
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_movements_add_up_to_a_step() {
        let (mut stepper, now) = (Stepper::default(), Instant::now());
        assert_eq!(stepper.scroll(0.6, now), None);
        assert_eq!(stepper.scroll(0.6, now), Some(-1));
    }

    #[test]
    fn steps_are_rate_limited() {
        let (mut stepper, now) = (Stepper::default(), Instant::now());
        assert_eq!(stepper.scroll(-3.0, now), Some(1));
        assert_eq!(stepper.scroll(-3.0, now + RATE_LIMIT / 2), None);
        assert_eq!(stepper.scroll(-3.0, now + RATE_LIMIT), Some(1));
    }

    #[test]
    fn wraps_at_both_ends() {
        assert_eq!(wrap(0, -1, 4), 3);
        assert_eq!(wrap(3, 1, 4), 0);
    }
}

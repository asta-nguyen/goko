//! A periodic wake that keeps one deadline.
//!
//! A poll that keeps a check alive with `tx.wake_after(interval)` on every
//! frame plants a new deadline one interval after each frame. Rune keeps every
//! distinct deadline, so each extra frame (a mouse move, a key, a layout pass)
//! comes back one interval later and plants another, and an idle window ends
//! up drawing nonstop. `Cadence` keeps the next due time on the poll clock and
//! asks for that same time until it passes, so however often the poll runs it
//! adds one wake per interval.

use rune::Tx;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Cadence {
    due: Option<f64>,
}

impl Cadence {
    /// The deadline to wake at, `every` seconds after the last one passed.
    /// Polls before then get the same deadline back.
    pub fn next(&mut self, clock: f64, every: f64) -> f64 {
        let due = match self.due {
            Some(due) if due > clock => due,
            _ => clock + every,
        };
        self.due = Some(due);
        due
    }

    /// Keep the window waking every `every` seconds while the poll calls this.
    pub fn arm(&mut self, tx: &mut Tx, every: f64) {
        let due = self.next(tx.clock(), every);
        tx.wake_at(due);
    }
}

#[cfg(test)]
mod tests {
    use super::Cadence;

    #[test]
    fn polls_inside_an_interval_share_one_deadline() {
        let mut cadence = Cadence::default();
        let first = cadence.next(10.0, 5.0);
        assert_eq!(first, 15.0);
        // A poll every frame, as mouse moves cause, asks for the same wake.
        for frame in 1..300 {
            let clock = 10.0 + frame as f64 / 60.0;
            assert_eq!(
                cadence.next(clock, 5.0),
                first,
                "frame {frame} stacked a wake"
            );
        }
    }

    #[test]
    fn the_next_deadline_starts_once_the_last_one_passed() {
        let mut cadence = Cadence::default();
        assert_eq!(cadence.next(0.0, 3.0), 3.0);
        assert_eq!(cadence.next(3.0, 3.0), 6.0);
        assert_eq!(cadence.next(3.2, 3.0), 6.0);
        // After a pause (the check hidden for a while) it starts over from now.
        assert_eq!(cadence.next(40.0, 3.0), 43.0);
    }
}

//! Dragging a list's rows into a new order.

/// Points the pointer travels before a press on a row becomes a drag.
const SLOP: f32 = 4.0;

/// A list's drag to reorder, owned by the app: `Reorder::new().gap(4.0)`. Pass it to each
/// row's `SidebarRow::reorder`. Rows are taken to share one height.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Reorder {
    from: Option<usize>,
    to: usize,
    dy: f32,
    pitch: f32,
    gap: f32,
}

impl Reorder {
    pub fn new() -> Reorder {
        Reorder::default()
    }
    /// Points between the rows (the list's gap), so a row steps aside by its height plus this.
    pub fn gap(mut self, points: f32) -> Self {
        self.gap = points.max(0.0);
        self
    }
    /// The row being dragged, by its index before the drag.
    pub fn dragging(&self) -> Option<usize> {
        self.from
    }
    /// Where the dragged row would land if dropped now.
    pub fn target(&self) -> Option<usize> {
        self.from.map(|_| self.to)
    }

    /// The pointer moved `dy` since the press on row `index`, which is `h` tall. A horizontal
    /// strip passes the travel and width instead.
    pub fn follow(&mut self, index: usize, count: usize, dy: f32, h: f32) {
        if self.from.is_none() {
            if dy.abs() < SLOP {
                return;
            }
            self.from = Some(index);
            self.pitch = (h + self.gap).max(1.0);
        }
        self.dy = dy;
        let to = index as f32 + (dy / self.pitch).round();
        self.to = to.clamp(0.0, count.saturating_sub(1) as f32) as usize;
    }

    /// [`Reorder::follow`] for rows of different sizes (a tab strip whose titles vary):
    /// `sizes` holds every row's height (or width), in order. The dragged row lands past a
    /// neighbour once its travel crosses that neighbour's middle, whatever its size.
    pub fn follow_sized(&mut self, index: usize, sizes: &[f32], dy: f32) {
        let Some(&h) = sizes.get(index) else { return };
        self.follow(index, sizes.len(), dy, h);
        if self.from != Some(index) {
            return;
        }
        let mut to = index;
        let mut passed = 0.0;
        if dy > 0.0 {
            for (j, &w) in sizes.iter().enumerate().skip(index + 1) {
                if dy < passed + (w + self.gap) / 2.0 {
                    break;
                }
                passed += w + self.gap;
                to = j;
            }
        } else {
            for (j, &w) in sizes.iter().enumerate().take(index).rev() {
                if -dy < passed + (w + self.gap) / 2.0 {
                    break;
                }
                passed += w + self.gap;
                to = j;
            }
        }
        self.to = to;
    }

    /// The drag ended: `(from, to)` for a drop that moves a row, `None` for a cancel or a drop
    /// in place.
    pub fn end(&mut self, cancelled: bool) -> Option<(usize, usize)> {
        let from = self.from.take()?;
        self.dy = 0.0;
        (!cancelled && from != self.to).then_some((from, self.to))
    }

    /// How far row `index` sits from its place: the dragged row with the pointer, and the rows
    /// between its place and its target a step toward the gap it left.
    pub fn shift(&self, index: usize) -> f32 {
        let Some(from) = self.from else { return 0.0 };
        if index == from {
            self.dy
        } else if from < index && index <= self.to {
            -self.pitch
        } else if self.to <= index && index < from {
            self.pitch
        } else {
            0.0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_between_the_place_and_the_target_step_aside() {
        let mut r = Reorder::new().gap(4.0);
        r.follow(1, 5, 3.0, 45.0);
        assert_eq!(r.dragging(), None, "inside the slop it's still a press");
        r.follow(1, 5, 100.0, 45.0);
        assert_eq!((r.dragging(), r.target()), (Some(1), Some(3)));
        let shifts: Vec<f32> = (0..5).map(|i| r.shift(i)).collect();
        assert_eq!(shifts, [0.0, 100.0, -49.0, -49.0, 0.0]);
        r.follow(1, 5, -500.0, 45.0);
        assert_eq!(r.target(), Some(0), "clamped to the list");
        assert_eq!(r.shift(0), 49.0);
        assert_eq!(r.end(false), Some((1, 0)));
        assert_eq!(r.shift(0), 0.0);
        r.follow(2, 5, 60.0, 45.0);
        assert_eq!(r.end(true), None, "a cancel moves nothing");
    }

    #[test]
    fn a_drag_past_wide_and_narrow_neighbours_lands_where_the_pointer_is() {
        // A 60 pt tab dragged right past a 160 pt one and a 40 pt one.
        let sizes = [60.0, 160.0, 40.0, 100.0];
        let mut r = Reorder::new().gap(4.0);
        r.follow_sized(0, &sizes, 70.0);
        assert_eq!(r.target(), Some(0), "short of the wide tab's middle (82 pt)");
        r.follow_sized(0, &sizes, 90.0);
        assert_eq!(r.target(), Some(1), "past the wide tab's middle");
        r.follow_sized(0, &sizes, 190.0);
        assert_eq!(r.target(), Some(2), "past the narrow tab's middle (164 + 22)");
        r.follow_sized(0, &sizes, 1000.0);
        assert_eq!(r.target(), Some(3), "clamped to the strip");
        // Neighbours step aside by the dragged tab's own size.
        assert_eq!(r.shift(1), -64.0);
        assert_eq!(r.end(false), Some((0, 3)));
        // Leftwards from the last tab.
        r.follow_sized(3, &sizes, -30.0);
        assert_eq!(r.target(), Some(2), "past the narrow tab's middle (22 pt)");
        r.follow_sized(3, &sizes, -120.0);
        assert_eq!(r.target(), Some(2), "short of the wide tab's middle (44 + 82)");
        r.follow_sized(3, &sizes, -130.0);
        assert_eq!(r.target(), Some(1));
        assert_eq!(r.end(true), None);
    }
}

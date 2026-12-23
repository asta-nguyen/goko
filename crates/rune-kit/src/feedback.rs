//! Spinner (`@opencode/ui` components/spinner).
//!
//! Renderer-owned loops cool through presence on removal; the spinner's run on the wall clock,
//! so every spinner on screen keeps one phase.

use rune::{Color, El, el};

use crate::Kit;

mod radar;

/// Soft Radar, the activity spinner (`Spinner`, `spinner-radar.ts`): a 5×5 grid of 2-unit dots
/// on a 3-unit pitch in a 16-unit box, whose lit head sweeps clockwise around each square ring
/// every 1.8 s, leaving a fading trail, with the centre dot steady at 0.64. Unlit dots rest at
/// 0.2. Every spinner shares the wall clock's phase, so all of them on screen sweep together, and
/// under reduced motion each dot holds the pose a fifth of the way into its loop, as Desktop's
/// do. 18 points by default; Desktop's `ActivityRing` is 14 and its session progress indicator 16,
/// both in `icon_muted`.
pub struct Spinner {
    size: f32,
    color: Option<Color>,
}

impl Spinner {
    pub fn new() -> Spinner {
        Spinner { size: 18.0, color: None }
    }
    pub fn size(mut self, s: f32) -> Self {
        self.size = s;
        self
    }
    /// The dots' ink (CSS `currentColor`); `std_text` by default.
    pub fn color(mut self, c: Color) -> Self {
        self.color = Some(c);
        self
    }
    pub fn build(self, k: &Kit) -> El {
        let ink = self.color.unwrap_or(k.c.std_text);
        let u = self.size / 16.0;
        let mut e = el().role("progressbar").label("Loading").size(self.size, self.size);
        for (i, d) in radar::dots().iter().enumerate() {
            let side = d.size * u;
            let dot = el()
                .key(format!("d{i}"))
                .absolute(d.x * u, d.y * u)
                .size(side, side)
                .radius(side * 0.24)
                .fill(ink)
                .a11y_hidden();
            e = e.child(match d.cycle {
                Some(c) => dot.cycle(c),
                None => dot.opacity(d.still),
            });
        }
        e
    }
}

impl Default for Spinner {
    fn default() -> Self {
        Self::new()
    }
}

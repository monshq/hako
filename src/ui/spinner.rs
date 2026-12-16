//! The sign that something is going on: a D-pad, pressed in one direction after the other.

use rune::{Cycle, DotCycle, DotCycleDot, El, el};
use rune_kit::Kit;

/// Seconds for one round.
const ROUND: f32 = 1.4;
/// How bright a button is that isn't pressed.
const IDLE: f32 = 0.22;
/// A press and its release, as (share of the round, brightness).
const PRESS: &[(f32, f32)] = &[(0.0, 1.0), (0.22, 1.0), (0.3, IDLE), (0.96, IDLE), (1.0, 1.0)];

/// Everything is placed in a box of 16 by 16.
const BOX: f32 = 16.0;
const BUTTON: f32 = 4.5;
const MIDDLE: f32 = (BOX - BUTTON) / 2.0;
const NEAR: f32 = 0.5;
const FAR: f32 = BOX - BUTTON - NEAR;

/// Up, right, down, left, and the part between them.
const PAD: &[DotCycleDot] = &[
    button(MIDDLE, NEAR, 0.0),
    button(FAR, MIDDLE, 0.25),
    button(MIDDLE, FAR, 0.5),
    button(NEAR, MIDDLE, 0.75),
    DotCycleDot { x: MIDDLE, y: MIDDLE, size: BUTTON, radius: 0.8, still: IDLE, cycle: None },
];

const fn button(x: f32, y: f32, phase: f32) -> DotCycleDot {
    let press = Cycle { period: ROUND, phase, stops: PRESS, still: IDLE, fps: 60.0 };
    DotCycleDot { x, y, size: BUTTON, radius: 1.2, still: IDLE, cycle: Some(press) }
}

pub(super) fn spinner(k: &Kit) -> El {
    let size = k.text_size(18.0);
    // It says that work goes on, so it keeps moving for people who otherwise want less motion.
    let pad = DotCycle { view: BOX, color: k.c.text_base, fps: 60.0, dots: PAD, essential: true };
    el().role("progressbar").label("Loading").size(size, size).pixel_snap(false).dot_cycle(pad)
}

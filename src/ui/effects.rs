//! The effects around a cover: electricity while its game starts, a breathing glow once it's there.
//!
//! The view puts effect slots around the covers that need them ([`slot`]), with the moments that
//! drive the animation; [`Effects`] paints the slots as part of the window's frame.

use rune::compose::{Compositor, Frame};
use rune::{El, effect};
use rune_fx::{
    ElectricParams, Fx, FxFrame, FxLayer, FxOptions, FxRenderer, FxSlot, GlowParams, PulseParams, PulseStyle, Rgb,
    Shape, rgb,
};

use super::{Activity, State};

/// The slot under the cover, for the glow, and the one over it, for the rest.
pub(super) const UNDER: u32 = 1;
pub(super) const OVER: u32 = 2;

/// How far the effects reach past the cover, in points.
const REACH: f32 = 44.0;

/// How long the electricity takes to give way to the glow, and the ring of light in between.
const HANDOVER: f32 = 0.6;
const RING: f32 = 1.1;

/// Electricity starts as a storm and calms down to this share of it over `CALM_AFTER` seconds,
/// since Proton can take a minute.
const CALM: f32 = 0.4;
const CALM_AFTER: f32 = 6.0;

const GLOW: u32 = 0x34d399;

/// An effect slot that fills its parent, for a game with this activity.
pub(super) fn slot(mark: u32, activity: &Activity, seed: u32) -> El {
    let at = |time: Option<f64>| time.map_or(f32::NAN, |t| t as f32);
    effect(mark)
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .radius(super::view::RADIUS)
        .effect_bleed(REACH)
        .effect_data([(seed % 4096) as f32, at(activity.started), at(activity.ready), 0.0])
        .inert()
}

#[derive(Default)]
pub(super) struct Effects {
    fx: Option<(rune::compose::DeviceKey, FxRenderer)>,
    animating: bool,
    /// The glow's own clock: it stands still while the window isn't focused.
    breath: f32,
}

impl Compositor<State> for Effects {
    fn animating(&self) -> bool {
        self.animating
    }

    fn release_gpu(&mut self) {
        self.fx = None;
    }

    fn render(&mut self, f: &mut Frame<'_, State>) {
        // Headless snapshots have no focus, but should show the glow at work.
        let focused = f.rt.window_focused() || f.rt.state.frozen;
        if focused {
            // After a rest, `dt` is all the time without frames.
            self.breath += f.dt.min(0.05) as f32;
        }
        let (now, reduced) = (f.rt.t as f32, f.rt.reduced_motion());
        let (mut layers, mut placed) = (Vec::new(), Vec::new());
        // Which layers each slot draws, by the slot's place in the frame.
        let mut slots = Vec::new();
        self.animating = false;
        for s in f.rt.effect_slots() {
            let [x, y, w, h] = s.rect.map(|v| v / s.scale);
            let shape = Shape::rounded(x, y, w, h, super::view::RADIUS);
            let [seed, started, ready, _] = s.data;
            let first = layers.len();
            match s.mark {
                UNDER => layers.extend(glow(shape, now - ready, self.breath)),
                _ => starting(shape, now - started, now - ready, now, &mut layers),
            }
            for layer in &mut layers[first..] {
                *layer = layer.clone().seed(seed as u32).reduced(reduced);
                placed.push(FxSlot::default().scale(s.scale).clip(s.instance.clip, s.instance.fade));
            }
            let steady = s.mark == UNDER && now - ready > RING;
            self.animating |= (!steady || focused) && layers[first..].iter().any(FxLayer::is_animating);
            slots.push((s.index, first..layers.len()));
        }
        if layers.is_empty() {
            f.draw_ui();
            return;
        }

        let key = f.device_key();
        if self.fx.as_ref().is_none_or(|(k, _)| *k != key) {
            self.fx = Some((key, FxRenderer::new(f.device, f.format, FxOptions { dither: true })));
        }
        let Some((_, fx)) = &mut self.fx else { return };
        fx.set_srgb_blend(f.srgb_blend());
        fx.add_format(f.device, f.ui.layer_format());
        let frame = FxFrame { viewport: [f.size.0, f.size.1], scale: 1.0, layers: &layers, backdrop: None, sources: &[] };
        fx.prepare_with_slots(f.device, f.queue, &frame, &placed);
        let clear = f.rt.clear_color();
        f.prepare_ui();
        f.ui.draw_with(f.encoder, f.target, clear, &mut |pass, site| {
            let layers = slots.iter().find(|(index, _)| *index == site.index).map(|(_, l)| l.clone());
            for layer in layers.into_iter().flatten() {
                fx.draw_layer_in(pass, site.format, site.origin, layer);
            }
        });
    }
}

/// `since` is the time since the game showed up (NaN when it hasn't).
fn glow(shape: Shape, since: f32, breath: f32) -> Option<FxLayer> {
    let opacity = ease(since / HANDOVER);
    (opacity > 0.0).then(|| {
        let glow = GlowParams {
            color: rgb(GLOW),
            radius: 8.0,
            intensity: 0.85,
            breathe: 0.5,
            breathe_period: 3.6,
            ..GlowParams::default()
        };
        Fx::glow(glow).on(shape).at(breath).opacity(opacity)
    })
}

/// `age` is the time since the launch, `since` as in [`glow`]. Either is NaN when it doesn't apply.
fn starting(shape: Shape, age: f32, since: f32, now: f32, layers: &mut Vec<FxLayer>) {
    if age.is_nan() {
        return; // Started elsewhere: it was already running when first seen.
    }
    const FLASH: f32 = 0.5;
    if age < FLASH {
        let flash = PulseParams {
            style: PulseStyle::Radar,
            color: rgb(0x60a5fa),
            count: 1,
            period: FLASH,
            reach: REACH * 0.8,
            width: 3.0,
            intensity: 1.6,
            ..PulseParams::default()
        };
        layers.push(Fx::pulse(flash).on(shape).at(age).opacity(1.0 - ease(age / FLASH)));
    }
    let leaving = if since.is_nan() { 0.0 } else { ease(since / HANDOVER) };
    if leaving < 1.0 {
        let storm = CALM + (1.0 - CALM) * (1.0 - ease(age / CALM_AFTER));
        // It turns into the glow's colour on the way out.
        let tint = |from: u32| mix(rgb(from), rgb(GLOW), leaving);
        let arcs = ElectricParams {
            color: tint(0x4f8dff),
            cool: tint(0x7a4dff),
            amplitude: 6.0 * storm,
            intensity: 0.7 + 0.8 * storm,
            glow: 4.0 + 5.0 * storm,
            fork_len: 24.0 * storm,
            gap: 4.0,
            ..ElectricParams::default()
        };
        layers.push(Fx::electric(arcs).on(shape).at(now).opacity(ease(age / 0.15) * (1.0 - leaving)));
    }
    if (0.0..RING).contains(&since) {
        let ring = PulseParams {
            style: PulseStyle::Radar,
            color: rgb(GLOW),
            count: 1,
            period: RING,
            reach: REACH,
            width: 2.5,
            intensity: 1.4,
            ..PulseParams::default()
        };
        layers.push(Fx::pulse(ring).on(shape).at(since).opacity(1.0 - ease(since / RING)));
    }
}

/// Smoothstep; NaN counts as not begun.
fn ease(t: f32) -> f32 {
    let t = if t.is_nan() { 0.0 } else { t.clamp(0.0, 1.0) };
    t * t * (3.0 - 2.0 * t)
}

fn mix(a: Rgb, b: Rgb, t: f32) -> Rgb {
    Rgb(std::array::from_fn(|i| a.0[i] + (b.0[i] - a.0[i]) * t))
}

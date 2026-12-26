use bytemuck::{Pod, Zeroable};
use editor_core::{Effect, EffectKind, TransitionKind};

const MAX_PERCENT: u32 = 100;
const MAX_BLUR_RADIUS: f32 = 56.0;
const GLOW_RADIUS: f32 = 64.0;
const TRANSITION_BLUR_RADIUS: f32 = 90.0;
// the same as in look.wgsl
const SOFT_RADIUS: f32 = 12.0;
const GLOW_LIGHT: f32 = 0.9;
const REFERENCE_UNIT: f32 = 1080.0;

/// The uniform of `look.wgsl`.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub(crate) struct LookParams {
    size: [f32; 2],
    unit: f32,
    amount: f32,
    progress: f32,
    seconds: f32,
    kind: u32,
    padding: u32,
}

/// The kinds of `look.wgsl`, in its order.
#[derive(Clone, Copy)]
#[repr(u32)]
enum LookKind {
    Film,
    Vignette,
    Grain,
    Vhs,
    Glitch,
    Mirror,
    BlurAcross,
    BlurDown,
    GlowAcross,
    GlowDown,
    Dissolve,
    Push,
    Wipe,
    Zoom,
    Flash,
    Cut,
    ThroughBlack,
    ThroughWhite,
    SlideOver,
    ZoomOut,
    Whip,
    Rotate,
    GlitchAcross,
    Pixels,
    Circle,
    Soften,
    Shrink,
    WhipFill,
    RotateFill,
    EffectChannelSplit,
    EffectShake,
    EffectPulse,
    EffectFlash,
    EffectPixels,
    EffectFlare,
    EffectSharpen,
    EffectDuotone,
}

/// One draw of `look.wgsl`: what it does and how much.
#[derive(Clone, Copy)]
pub(crate) struct Look {
    kind: LookKind,
    amount: f32,
    progress: f32,
}

impl Look {
    fn new(kind: LookKind, amount: f32, progress: f32) -> Self {
        Self {
            kind,
            amount,
            progress,
        }
    }

    pub(crate) fn params(self, width: u32, height: u32, seconds: f32) -> LookParams {
        LookParams {
            size: [width as f32, height as f32],
            unit: width.min(height) as f32 / REFERENCE_UNIT,
            amount: self.amount,
            progress: self.progress,
            seconds,
            kind: self.kind as u32,
            padding: 0,
        }
    }
}

/// The draws of an effect. The second one reads the picture and the result of the first.
pub(crate) fn effect(effect: Effect) -> (Look, Option<Look>) {
    let strength = effect.strength_percent.min(MAX_PERCENT) as f32 / MAX_PERCENT as f32;
    let single = |kind| (Look::new(kind, strength, 0.0), None);

    match effect.kind {
        EffectKind::Film => single(LookKind::Film),
        EffectKind::Vignette => single(LookKind::Vignette),
        EffectKind::Grain => single(LookKind::Grain),
        EffectKind::Vhs => single(LookKind::Vhs),
        EffectKind::Glitch => single(LookKind::Glitch),
        EffectKind::Mirror => single(LookKind::Mirror),
        EffectKind::ChannelSplit => single(LookKind::EffectChannelSplit),
        EffectKind::Shake => single(LookKind::EffectShake),
        EffectKind::Pulse => single(LookKind::EffectPulse),
        EffectKind::Flash => single(LookKind::EffectFlash),
        EffectKind::Pixels => single(LookKind::EffectPixels),
        EffectKind::Flare => single(LookKind::EffectFlare),
        EffectKind::Sharpen => single(LookKind::EffectSharpen),
        EffectKind::Duotone => single(LookKind::EffectDuotone),
        EffectKind::Blur => {
            let radius = strength * MAX_BLUR_RADIUS;
            (
                Look::new(LookKind::BlurAcross, radius, 0.0),
                Some(Look::new(LookKind::BlurDown, radius, 0.0)),
            )
        }
        EffectKind::Glow => (
            Look::new(LookKind::GlowAcross, GLOW_RADIUS, 0.0),
            Some(Look::new(
                LookKind::GlowDown,
                GLOW_RADIUS,
                strength * GLOW_LIGHT,
            )),
        ),
    }
}

/// How one picture goes into the other in a single draw. A blur takes `soft_transition`.
pub(crate) fn transition(kind: TransitionKind, progress: f32) -> Look {
    let kind = match kind {
        TransitionKind::Dissolve => LookKind::Dissolve,
        TransitionKind::ThroughBlack => LookKind::ThroughBlack,
        TransitionKind::ThroughWhite => LookKind::ThroughWhite,
        TransitionKind::SlideOver => LookKind::SlideOver,
        TransitionKind::Push => LookKind::Push,
        TransitionKind::Wipe => LookKind::Wipe,
        TransitionKind::Zoom => LookKind::Zoom,
        TransitionKind::ZoomOut => LookKind::ZoomOut,
        TransitionKind::Whip => LookKind::Whip,
        TransitionKind::Rotate => LookKind::Rotate,
        TransitionKind::Blur => LookKind::Cut,
        TransitionKind::Flash => LookKind::Flash,
        TransitionKind::Glitch => LookKind::GlitchAcross,
        TransitionKind::Pixels => LookKind::Pixels,
        TransitionKind::Circle => LookKind::Circle,
    };

    Look::new(kind, 0.0, progress.clamp(0.0, 1.0))
}

/// The second draw of a smear over the result of the first, for the kinds that have one.
pub(crate) fn smear_fill(kind: TransitionKind, progress: f32) -> Option<Look> {
    let kind = match kind {
        TransitionKind::Whip => LookKind::WhipFill,
        TransitionKind::Rotate => LookKind::RotateFill,
        _ => return None,
    };

    Some(Look::new(kind, 0.0, progress.clamp(0.0, 1.0)))
}

/// The blur of a transition, at a part of the size: the draw that shrinks the cut, the two of the
/// blur, the one that lays it over the sharp pictures, and whether it is weak enough to show them.
pub(crate) fn soft_transition(progress: f32) -> ([Look; 4], bool) {
    let progress = progress.clamp(0.0, 1.0);
    let radius = (std::f32::consts::PI * progress).sin() * TRANSITION_BLUR_RADIUS;
    let looks = [
        Look::new(LookKind::Shrink, 0.0, progress),
        Look::new(LookKind::BlurAcross, radius, 0.0),
        Look::new(LookKind::BlurDown, radius, 0.0),
        Look::new(LookKind::Soften, radius, 0.0),
    ];

    (looks, radius < SOFT_RADIUS)
}

const EFFECT_FILM: u32 = 0u;
const EFFECT_VIGNETTE: u32 = 1u;
const EFFECT_GRAIN: u32 = 2u;
const EFFECT_VHS: u32 = 3u;
const EFFECT_GLITCH: u32 = 4u;
const EFFECT_MIRROR: u32 = 5u;
const BLUR_ACROSS: u32 = 6u;
const BLUR_DOWN: u32 = 7u;
const GLOW_ACROSS: u32 = 8u;
const GLOW_DOWN: u32 = 9u;
const MIX_DISSOLVE: u32 = 10u;
const MIX_PUSH: u32 = 11u;
const MIX_WIPE: u32 = 12u;
const MIX_ZOOM: u32 = 13u;
const MIX_FLASH: u32 = 14u;
const MIX_CUT: u32 = 15u;
const MIX_THROUGH_BLACK: u32 = 16u;
const MIX_THROUGH_WHITE: u32 = 17u;
const MIX_SLIDE_OVER: u32 = 18u;
const MIX_ZOOM_OUT: u32 = 19u;
const MIX_WHIP: u32 = 20u;
const MIX_ROTATE: u32 = 21u;
const MIX_GLITCH: u32 = 22u;
const MIX_PIXELS: u32 = 23u;
const MIX_CIRCLE: u32 = 24u;
const MIX_SOFTEN: u32 = 25u;
const MIX_SHRINK: u32 = 26u;
const WHIP_FILL: u32 = 27u;
const ROTATE_FILL: u32 = 28u;
const EFFECT_CHANNEL_SPLIT: u32 = 29u;
const EFFECT_SHAKE: u32 = 30u;
const EFFECT_PULSE: u32 = 31u;
const EFFECT_FLASH: u32 = 32u;
const EFFECT_PIXELS: u32 = 33u;
const EFFECT_FLARE: u32 = 34u;
const EFFECT_SHARPEN: u32 = 35u;
const EFFECT_DUOTONE: u32 = 36u;

const PI: f32 = 3.14159265;
const BLUR_TAPS: i32 = 16;
const ZOOM_TAPS: i32 = 12;
const ZOOM_GROWTH: f32 = 0.9;
const WHIP_TAPS: i32 = 16;
const WHIP_SMEAR: f32 = 0.45;
const ROTATE_TAPS: i32 = 8;
const ROTATE_TURN: f32 = 1.2;
// taps of the second draw of a smear, which fill the gaps between those of the first
const FILL_TAPS: i32 = 8;
const ROTATE_SMEAR: f32 = 0.25;
const GLITCH_BANDS: f32 = 18.0;
// in reference pixels
const PIXEL_BLOCK: f32 = 110.0;
const CIRCLE_EDGE: f32 = 6.0;
// a smaller radius shows partly the sharp picture, in reference pixels
const SOFT_RADIUS: f32 = 12.0;
const SLIDE_SHADOW: f32 = 0.88;
// reference pixels, and a share of the frame
const SPLIT_SHIFT: f32 = 10.0;
const SPLIT_SPREAD: f32 = 0.03;
const SHAKE_RATE: f32 = 15.0;
const SHAKE_REACH: f32 = 0.025;
const PULSE_RATE: f32 = 2.0;
const PULSE_ZOOM: f32 = 0.1;
// flashes a second, under the three that can trigger a seizure
const FLASH_RATE: f32 = 1.0;
const FLASH_LIGHT: f32 = 0.8;
// reference pixels
const MOSAIC_SMALLEST: f32 = 6.0;
const MOSAIC_GROWTH: f32 = 40.0;
const SHARPEN_REACH: f32 = 1.5;
const SHARPEN_GAIN: f32 = 2.0;
const DUOTONE_DARK: vec3f = vec3f(0.11, 0.05, 0.36);
const DUOTONE_LIGHT: vec3f = vec3f(1.0, 0.76, 0.45);
// as a share of the frame width
const SLIDE_SHADOW_REACH: f32 = 0.22;

struct Look {
    size: vec2f,
    // output pixels per pixel of a frame with a short side of 1080
    unit: f32,
    // 0..1, or the blur radius in reference pixels
    amount: f32,
    // 0..1 through a transition
    progress: f32,
    seconds: f32,
    kind: u32,
    padding: u32,
}

@group(0) @binding(0) var first_texture: texture_2d<f32>;
@group(0) @binding(1) var second_texture: texture_2d<f32>;
@group(0) @binding(2) var linear_sampler: sampler;
@group(0) @binding(3) var<uniform> look: Look;

fn first(uv: vec2f) -> vec3f {
    return textureSampleLevel(first_texture, linear_sampler, uv, 0.0).rgb;
}

fn second(uv: vec2f) -> vec3f {
    return textureSampleLevel(second_texture, linear_sampler, uv, 0.0).rgb;
}

fn encoded(uv: vec2f) -> vec3f {
    return srgb_encode(max(first(uv), vec3f(0.0)));
}

// 0..1, the same for the same cell at the same step
fn noise(cell: vec2f, step: f32) -> f32 {
    var state = u32(i32(cell.x)) * 1664525u + u32(i32(cell.y)) * 1013904223u + u32(step) * 747796405u;
    state = ((state >> ((state >> 28u) + 4u)) ^ state) * 277803737u;
    state = (state >> 22u) ^ state;
    return f32(state) / 4294967295.0;
}

fn grain(pixel: vec2f, amount: f32) -> f32 {
    let cell = floor(pixel / max(2.0 * look.unit, 1.0));
    return (noise(cell, look.seconds * 24.0) - 0.5) * amount;
}

fn vignette(uv: vec2f, amount: f32) -> f32 {
    return 1.0 - amount * smoothstep(0.3, 0.95, length(uv - 0.5) * 1.5);
}

fn film(uv: vec2f, pixel: vec2f) -> vec3f {
    let color = encoded(uv);
    let gray = dot(color, LUMA_709);
    var faded = mix(vec3f(gray), color, 0.72) * 0.84 + 0.07;
    faded += mix(vec3f(-0.015, 0.01, 0.025), vec3f(0.05, 0.015, -0.05), gray);

    let aged = mix(color, faded, look.amount) + grain(pixel, 0.12 * look.amount);
    return srgb_decode(max(aged, vec3f(0.0))) * vignette(uv, 0.55 * look.amount);
}

fn grainy(uv: vec2f, pixel: vec2f) -> vec3f {
    let color = encoded(uv);
    let gray = clamp(dot(color, LUMA_709), 0.0, 1.0);
    let visible = 0.35 + 0.65 * sin(PI * gray);
    return srgb_decode(max(color + grain(pixel, 0.5 * look.amount) * visible, vec3f(0.0)));
}

fn vhs(uv: vec2f, pixel: vec2f) -> vec3f {
    let line = floor(pixel.y / max(3.0 * look.unit, 1.0));
    let tape = look.seconds * 30.0;
    let band = smoothstep(0.03, 0.0, abs(fract(uv.y + look.seconds * 0.11) - 0.5));
    let wobble = (noise(vec2f(line, 0.0), tape) - 0.5) * (0.004 + 0.05 * band) * look.amount;
    let at = vec2f(uv.x + wobble, uv.y);
    let shift = vec2f(16.0 * look.unit * look.amount / look.size.x, 0.0);

    let color = vec3f(encoded(at - shift).r, encoded(at).g, encoded(at + shift).b);
    let gray = dot(color, LUMA_709);
    var tape_color = mix(vec3f(gray), color, 1.0 + 0.25 * look.amount) * (1.0 - 0.08 * look.amount);
    tape_color += vec3f(0.03, -0.01, 0.04) * look.amount;
    tape_color *= 1.0 - 0.3 * look.amount * f32(u32(line) % 2u);
    tape_color += (grain(pixel, 0.16) + band * 0.2 * noise(vec2f(floor(uv.x * 90.0), line), tape)) * look.amount;

    return srgb_decode(max(tape_color, vec3f(0.0)));
}

fn glitch(uv: vec2f) -> vec3f {
    let beat = floor(look.seconds * 9.0);
    let block = floor(uv.y * 14.0 + noise(vec2f(3.0, 7.0), beat) * 4.0);
    let is_torn = step(0.62, noise(vec2f(block, 1.0), beat));
    let tear = (noise(vec2f(block, 2.0), beat) - 0.5) * 0.36 * is_torn * look.amount;
    let at = vec2f(fract(uv.x + tear + 1.0), uv.y);
    let split = vec2f((8.0 + 26.0 * is_torn) * look.unit * look.amount / look.size.x, 0.0);

    return vec3f(first(at - split).r, first(at).g, first(at + split).b);
}

// A blur runs across, then down over the result, which is then the second texture.
fn blur(uv: vec2f, direction: vec2f, is_second: bool, is_glow: bool) -> vec3f {
    let reach = direction * look.amount * look.unit / look.size / f32(BLUR_TAPS);
    var sum = vec3f(0.0);
    var total = 0.0;

    for (var tap = -BLUR_TAPS; tap <= BLUR_TAPS; tap++) {
        let distance = 2.2 * f32(tap) / f32(BLUR_TAPS);
        let weight = exp(-0.5 * distance * distance);
        let at = uv + reach * f32(tap);

        var color = select(first(at), second(at), is_second);
        if is_glow {
            color *= smoothstep(0.35, 1.0, dot(color, LUMA_709));
        }
        sum += color * weight;
        total += weight;
    }

    return sum / total;
}

fn push(uv: vec2f) -> vec3f {
    let x = uv.x + smoothstep(0.0, 1.0, look.progress);
    if x < 1.0 {
        return first(vec2f(x, uv.y));
    }
    return second(vec2f(x - 1.0, uv.y));
}

fn wipe(uv: vec2f) -> vec3f {
    let softness = 0.01;
    let edge = smoothstep(0.0, 1.0, look.progress) * (1.0 + softness) - softness;
    return mix(second(uv), first(uv), smoothstep(edge, edge + softness, uv.y));
}

// A dissolve mixes what is seen, not the light.
fn crossed(leaving: vec3f, arriving: vec3f, amount: f32) -> vec3f {
    let from_color = srgb_encode(max(leaving, vec3f(0.0)));
    let to_color = srgb_encode(max(arriving, vec3f(0.0)));
    return srgb_decode(mix(from_color, to_color, amount));
}

fn through(uv: vec2f, tone: f32) -> vec3f {
    let step = look.progress * 2.0;
    if step < 1.0 {
        return crossed(first(uv), vec3f(tone), step);
    }
    return crossed(vec3f(tone), second(uv), step - 1.0);
}

fn slide_over(uv: vec2f) -> vec3f {
    let x = uv.x - 1.0 + smoothstep(0.0, 1.0, look.progress);
    if x < 0.0 {
        let shade = smoothstep(-SLIDE_SHADOW_REACH, 0.0, x) * max(sin(PI * look.progress), 0.0);
        return first(uv) * (1.0 - SLIDE_SHADOW * shade);
    }
    return second(vec2f(x, uv.y));
}

// Folds a position past an edge back into the picture.
fn mirrored(uv: vec2f) -> vec2f {
    return 1.0 - abs(1.0 - 2.0 * fract(uv * 0.5));
}

// Both pictures fly towards the viewer or away, and the second one lands at its own size.
fn zoom(uv: vec2f, is_out: bool) -> vec3f {
    let away = uv - 0.5;
    let speed = sin(PI * look.progress);
    let blend = smoothstep(0.35, 0.65, look.progress);
    let direction = select(-1.0, 1.0, is_out);
    let leaving_scale = pow(1.0 + ZOOM_GROWTH * look.progress, direction);
    let arriving_scale = pow(1.0 + ZOOM_GROWTH * (1.0 - look.progress), direction);
    var sum = vec3f(0.0);

    for (var tap = 0; tap < ZOOM_TAPS; tap++) {
        let trail = 1.0 - 0.22 * speed * f32(tap) / f32(ZOOM_TAPS);
        let leaving = first(mirrored(0.5 + away * trail * leaving_scale));
        let arriving = second(mirrored(0.5 + away * trail * arriving_scale));
        sum += mix(leaving, arriving, blend);
    }

    return sum / f32(ZOOM_TAPS);
}

// A push that is slow at both ends and smeared where it is fast.
fn cut(uv: vec2f) -> vec3f {
    return mix(first(uv), second(uv), smoothstep(0.3, 0.7, look.progress));
}

// The cut at a quarter of its size: four bilinear taps average all 4 x 4 pixels under one.
fn shrunk_cut(uv: vec2f) -> vec3f {
    let step = 0.25 / look.size;
    return 0.25 * (cut(uv - step) + cut(uv + step) + cut(uv + vec2f(step.x, -step.y)) + cut(uv + vec2f(-step.x, step.y)));
}

fn whip_reach() -> f32 {
    return WHIP_SMEAR * pow(max(sin(PI * look.progress), 0.0), 2.0);
}

fn whip_fill(uv: vec2f) -> vec3f {
    let gap = whip_reach() / f32(WHIP_TAPS - 1);
    var sum = vec3f(0.0);

    for (var tap = 0; tap < FILL_TAPS; tap++) {
        sum += first(uv + vec2f(((f32(tap) + 0.5) / f32(FILL_TAPS) - 0.5) * gap, 0.0));
    }

    return sum / f32(FILL_TAPS);
}

fn whip(uv: vec2f) -> vec3f {
    let p = look.progress;
    let eased = select(1.0 - 4.0 * pow(1.0 - p, 3.0), 4.0 * p * p * p, p < 0.5);
    let reach = whip_reach();
    var sum = vec3f(0.0);

    for (var tap = 0; tap < WHIP_TAPS; tap++) {
        let x = uv.x + eased + (f32(tap) / f32(WHIP_TAPS - 1) - 0.5) * reach;
        if x < 1.0 {
            sum += first(vec2f(x, uv.y));
        } else {
            sum += second(vec2f(x - 1.0, uv.y));
        }
    }

    return sum / f32(WHIP_TAPS);
}

fn turned(uv: vec2f, angle: f32) -> vec2f {
    let from_middle = (uv - 0.5) * look.size;
    let c = cos(angle);
    let s = sin(angle);
    let spun = vec2f(c * from_middle.x - s * from_middle.y, s * from_middle.x + c * from_middle.y);
    return mirrored(spun / look.size + 0.5);
}

fn rotate_smear() -> f32 {
    return ROTATE_SMEAR * max(sin(PI * look.progress), 0.0);
}

fn rotate_fill(uv: vec2f) -> vec3f {
    let gap = rotate_smear() / f32(ROTATE_TAPS);
    var sum = vec3f(0.0);

    for (var tap = 0; tap < FILL_TAPS; tap++) {
        sum += first(turned(uv, ((f32(tap) + 0.5) / f32(FILL_TAPS) - 0.5) * gap));
    }

    return sum / f32(FILL_TAPS);
}

fn rotate(uv: vec2f) -> vec3f {
    let eased = smoothstep(0.0, 1.0, look.progress);
    let smear = rotate_smear();
    let blend = smoothstep(0.4, 0.6, look.progress);
    var sum = vec3f(0.0);

    for (var tap = 0; tap < ROTATE_TAPS; tap++) {
        let lag = smear * f32(tap) / f32(ROTATE_TAPS);
        let leaving = first(turned(uv, eased * ROTATE_TURN - lag));
        let arriving = second(turned(uv, (eased - 1.0) * ROTATE_TURN - lag));
        sum += mix(leaving, arriving, blend);
    }

    return sum / f32(ROTATE_TAPS);
}

// Torn bands that go over to the second picture one by one, with split colours.
fn torn(uv: vec2f) -> vec3f {
    let strength = max(sin(PI * look.progress), 0.0);
    let band = vec2f(floor(uv.y * GLITCH_BANDS), 11.0);
    let chance = noise(band, floor(look.progress * 14.0)) - 0.5;
    let at = vec2f(fract(uv.x + chance * 0.35 * strength + 1.0), uv.y);
    let split = vec2f(0.03 * strength, 0.0);

    if look.progress + chance * 0.5 * strength > 0.5 {
        return vec3f(second(at - split).r, second(at).g, second(at + split).b);
    }
    return vec3f(first(at - split).r, first(at).g, first(at + split).b);
}

fn pixels(uv: vec2f, pixel: vec2f) -> vec3f {
    let block = max(sin(PI * look.progress), 0.0) * PIXEL_BLOCK * look.unit;
    var at = uv;
    if block > 1.0 {
        at = min((floor(pixel / block) + 0.5) * block / look.size, vec2f(1.0));
    }
    return crossed(first(at), second(at), smoothstep(0.35, 0.65, look.progress));
}

fn circle(uv: vec2f, pixel: vec2f) -> vec3f {
    let edge = CIRCLE_EDGE * look.unit;
    let radius = smoothstep(0.0, 1.0, look.progress) * (length(look.size) * 0.5 + edge);
    let outside = smoothstep(radius - edge, radius, length(pixel - look.size * 0.5));
    return mix(second(uv), first(uv), outside);
}

fn flash(uv: vec2f) -> vec3f {
    let color = select(first(uv), second(uv), look.progress > 0.5);
    let light = pow(1.0 - abs(2.0 * look.progress - 1.0), 1.6);
    return mix(color, vec3f(1.0), light);
}

fn channel_split(uv: vec2f) -> vec3f {
    let off = (uv - 0.5) * SPLIT_SPREAD * look.amount + vec2f(SPLIT_SHIFT * look.unit * look.amount / look.size.x, 0.0);
    return vec3f(first(uv + off).r, first(uv).g, first(uv - off).b);
}

fn shake(uv: vec2f) -> vec3f {
    let beat = floor(look.seconds * SHAKE_RATE);
    let jolt = vec2f(noise(vec2f(11.0, 5.0), beat), noise(vec2f(23.0, 9.0), beat)) - 0.5;
    let reach = SHAKE_REACH * look.amount;
    // Zoomed in so far that a jolt never shows past the edge.
    return first((uv - 0.5) / (1.0 + 2.0 * reach) + 0.5 + jolt * reach);
}

fn pulse(uv: vec2f) -> vec3f {
    let zoom = 1.0 + PULSE_ZOOM * look.amount * exp(-6.0 * fract(look.seconds * PULSE_RATE));
    return first((uv - 0.5) / zoom + 0.5);
}

fn flashing(uv: vec2f) -> vec3f {
    let light = FLASH_LIGHT * look.amount * exp(-8.0 * fract(look.seconds * FLASH_RATE));
    return mix(first(uv), vec3f(1.0), light);
}

fn mosaic(pixel: vec2f) -> vec3f {
    let block = max((MOSAIC_SMALLEST + MOSAIC_GROWTH * look.amount) * look.unit, 1.0);
    let center = (floor((pixel - look.size * 0.5) / block) + 0.5) * block + look.size * 0.5;
    return first(center / look.size);
}

fn flare(uv: vec2f) -> vec3f {
    let at = vec2f(0.72 + 0.1 * sin(look.seconds * 0.7), 0.2 + 0.03 * cos(look.seconds * 0.9));
    let offset = (uv - at) * look.size / min(look.size.x, look.size.y);
    let glow = exp(-7.0 * length(offset));
    let streak = exp(-90.0 * abs(offset.y)) * exp(-2.2 * abs(offset.x));
    let ghost_at = (vec2f(0.5) - at) * 0.7 + 0.5;
    let ghost = smoothstep(0.09, 0.05, length((uv - ghost_at) * look.size / min(look.size.x, look.size.y)));
    let light = vec3f(1.0, 0.62, 0.28) * (glow + 0.5 * streak) + vec3f(0.2, 0.35, 0.6) * ghost * 0.25;
    return first(uv) + light * look.amount;
}

fn sharpen(uv: vec2f) -> vec3f {
    let step = SHARPEN_REACH * look.unit / look.size;
    let color = encoded(uv);
    let around = encoded(uv + vec2f(step.x, 0.0)) + encoded(uv - vec2f(step.x, 0.0))
        + encoded(uv + vec2f(0.0, step.y)) + encoded(uv - vec2f(0.0, step.y));
    let sharp = color + (color - around * 0.25) * SHARPEN_GAIN * look.amount;
    return srgb_decode(max(sharp, vec3f(0.0)));
}

fn duotone(uv: vec2f) -> vec3f {
    let color = encoded(uv);
    let tones = mix(DUOTONE_DARK, DUOTONE_LIGHT, clamp(dot(color, LUMA_709), 0.0, 1.0));
    return srgb_decode(mix(color, tones, look.amount));
}

@fragment
fn fs_look(@builtin(position) position: vec4f) -> @location(0) vec4f {
    let pixel = position.xy;
    let uv = pixel / look.size;
    var color: vec3f;

    switch look.kind {
        case EFFECT_FILM: { color = film(uv, pixel); }
        case EFFECT_VIGNETTE: { color = first(uv) * vignette(uv, 0.95 * look.amount); }
        case EFFECT_GRAIN: { color = grainy(uv, pixel); }
        case EFFECT_VHS: { color = vhs(uv, pixel); }
        case EFFECT_GLITCH: { color = glitch(uv); }
        case EFFECT_MIRROR: { color = first(vec2f(0.5 - abs(uv.x - 0.5), uv.y)); }
        case BLUR_ACROSS: { color = blur(uv, vec2f(1.0, 0.0), false, false); }
        case MIX_CUT: { color = cut(uv); }
        case MIX_SHRINK: { color = shrunk_cut(uv); }
        case MIX_SOFTEN: { color = mix(first(uv), second(uv), smoothstep(0.0, SOFT_RADIUS, look.amount)); }
        case BLUR_DOWN: { color = blur(uv, vec2f(0.0, 1.0), true, false); }
        case GLOW_ACROSS: { color = blur(uv, vec2f(1.0, 0.0), false, true); }
        case GLOW_DOWN: { color = first(uv) + blur(uv, vec2f(0.0, 1.0), true, false) * look.progress; }
        case MIX_DISSOLVE: { color = crossed(first(uv), second(uv), look.progress); }
        case MIX_PUSH: { color = push(uv); }
        case MIX_WIPE: { color = wipe(uv); }
        case MIX_ZOOM: { color = zoom(uv, false); }
        case MIX_ZOOM_OUT: { color = zoom(uv, true); }
        case MIX_THROUGH_BLACK: { color = through(uv, 0.0); }
        case MIX_THROUGH_WHITE: { color = through(uv, 1.0); }
        case MIX_SLIDE_OVER: { color = slide_over(uv); }
        case MIX_WHIP: { color = whip(uv); }
        case WHIP_FILL: { color = whip_fill(uv); }
        case ROTATE_FILL: { color = rotate_fill(uv); }
        case MIX_ROTATE: { color = rotate(uv); }
        case MIX_GLITCH: { color = torn(uv); }
        case MIX_PIXELS: { color = pixels(uv, pixel); }
        case MIX_CIRCLE: { color = circle(uv, pixel); }
        case EFFECT_CHANNEL_SPLIT: { color = channel_split(uv); }
        case EFFECT_SHAKE: { color = shake(uv); }
        case EFFECT_PULSE: { color = pulse(uv); }
        case EFFECT_FLASH: { color = flashing(uv); }
        case EFFECT_PIXELS: { color = mosaic(pixel); }
        case EFFECT_FLARE: { color = flare(uv); }
        case EFFECT_SHARPEN: { color = sharpen(uv); }
        case EFFECT_DUOTONE: { color = duotone(uv); }
        default: { color = flash(uv); }
    }

    return vec4f(color, 1.0);
}

// A clip or an overlay put into the frame: turned, cropped, framed, and with its screen removed.
const LOWEST_EDGE: f32 = 0.05;
const EDGE_PER_STRENGTH: f32 = 0.5;
const SPILL_FADE: f32 = 0.35;
// A screen whose own channel leads by less than this is flat or poorly lit.
const WEAK_SCREEN: f32 = 0.15;
// Below this brightness the hue is mostly noise.
const DARKEST_SHADE: f32 = 0.1;
// Up to the first distance in hue a pixel is surely screen, from the second surely not.
const SCREEN_HUE: f32 = 0.06;
const OTHER_HUE: f32 = 0.2;
const SHADOW_OPACITY: f32 = 0.5;
const SHADOW_TAPS: u32 = 16u;
// Turns each tap away from the one before, so that they fill the disc evenly.
const GOLDEN_ANGLE: f32 = 2.39996;

struct Layer {
    // the color of the screen
    key: vec3f,
    // 0..1, below 0 keeps the screen
    strength: f32,
    border_color: vec3f,
    // output pixels
    border: f32,
    // box point = axis_x * pixel.x + axis_y * pixel.y + origin
    axis_x: vec2f,
    axis_y: vec2f,
    origin: vec2f,
    // the middle and the half size of what the crop leaves
    middle: vec2f,
    half_size: vec2f,
    shadow_step: vec2f,
    radius: f32,
    opacity: f32,
    // 0 is no shadow
    shadow_blur: f32,
    is_rgba: u32,
    softness: f32,
    spill: f32,
    // output pixels
    shrink: f32,
    is_shadow_shaped: u32,
    preview_tone: vec4f,
    // the key is a color picked on the preview, so it is compared with what the preview shows
    is_picked: u32,
    // the mask of a cut-out, and from a point of the box to it
    has_mask: u32,
    mask_scale: vec2f,
}

@group(0) @binding(4) var<uniform> layer: Layer;
@group(0) @binding(5) var mask_texture: texture_2d<f32>;

@vertex
fn vs_layer(@builtin(vertex_index) index: u32, @location(0) area: vec4f) -> @builtin(position) vec4f {
    let corner = vec2f(f32(index & 1u), f32(index >> 1u));
    return vec4f(mix(area.xy, area.zw, corner), 0.0, 1.0);
}

fn chroma_of(color: vec3f) -> vec2f {
    let luma = dot(color, LUMA_709);
    return vec2f((color.b - luma) / 1.8556, (color.r - luma) / 1.5748);
}

// How far the screen's channel is above the mean of the other two.
fn excess(color: vec3f, channel: vec3f) -> f32 {
    return dot(color, channel) - dot(color, vec3f(1.0) - channel) / 2.0;
}

// The distance to the screen in chroma. Uneven light makes a screen darker or lighter in places
// but keeps its hue, so a pixel with the found hue at its own brightness is screen. All others are
// compared as they are, or dark hair and skin would move towards the key.
fn key_distance(color: vec3f) -> f32 {
    let key = chroma_of(layer.key);
    let span = max(length(key), 1e-3);
    let plain = distance(chroma_of(color), key) / span;
    if layer.is_picked != 0u {
        return plain;
    }

    let shade = dot(color, LUMA_709) / max(dot(layer.key, LUMA_709), DARKEST_SHADE);
    let shaded = distance(chroma_of(color) / max(shade, DARKEST_SHADE), key) / span;
    return mix(plain, min(plain, shaded), 1.0 - smoothstep(SCREEN_HUE, OTHER_HUE, shaded));
}

fn inner_edge() -> f32 {
    return LOWEST_EDGE + EDGE_PER_STRENGTH * layer.strength;
}

// The color the key is compared with.
fn as_compared(signal: vec3f) -> vec3f {
    if layer.is_picked == 0u {
        return signal;
    }

    return srgb_encode(max(to_light(signal, layer.preview_tone), vec3f(0.0)));
}

fn matte(color: vec3f) -> f32 {
    return clamp((key_distance(color) - inner_edge()) / layer.softness, 0.0, 1.0);
}

// The screen's share of an edge pixel is taken out of its color, so that no rim of it is left.
fn despill(color: vec3f) -> vec3f {
    let outer = inner_edge() + layer.softness;
    let is_green = step(layer.key.b, layer.key.g);
    let channel = vec3f(0.0, is_green, 1.0 - is_green);
    // A weak screen is too close to the subject to be taken out of it: the division blows up
    // into white specks.
    if excess(layer.key, channel) < WEAK_SCREEN {
        return hold_down(color);
    }

    let near = 1.0 - smoothstep(outer, outer + SPILL_FADE, key_distance(color));
    let share = layer.spill * near * clamp(excess(color, channel) / max(excess(layer.key, channel), 1e-3), 0.0, 1.0);
    let own = (color - share * layer.key) / max(1.0 - share, 0.05);

    // HDR light reaches above 1, and keeps what it had.
    let highest = max(1.0, max(color.r, max(color.g, color.b)));
    return clamp(own, vec3f(0.0), vec3f(highest));
}

// For a picked color: an edge there is not a plain mix of subject and screen, because the preview
// bends the colors, so the screen's channel is only held down to the other two.
fn hold_down(color: vec3f) -> vec3f {
    let outer = inner_edge() + layer.softness;
    let is_green = step(layer.key.b, layer.key.g);
    let channel = vec3f(0.0, is_green, 1.0 - is_green);
    let near = 1.0 - smoothstep(outer, outer + SPILL_FADE, key_distance(color));

    return color - channel * layer.spill * near * max(excess(color, channel), 0.0);
}

// The stored signal and how opaque it is.
fn sample_signal(pixel: vec2f) -> vec4f {
    if layer.is_rgba != 0u {
        let texel = average(luma_texture, pixel, picture.taps, vec2f(1.0), 0.0);
        return vec4f(texel.rgb / max(texel.a, 1.0 / 255.0), texel.a);
    }

    return vec4f(to_rgb(sample_yuv(pixel)), 1.0);
}

fn matte_at(pixel: vec2f) -> f32 {
    return matte(as_compared(sample_signal(pixel).rgb));
}

// How much the cut-out keeps at a pixel; all of it without one.
fn mask_at(pixel: vec2f) -> f32 {
    if layer.has_mask == 0u {
        return 1.0;
    }

    let point = layer.axis_x * pixel.x + layer.axis_y * pixel.y + layer.origin;
    return textureSampleLevel(mask_texture, linear_sampler, point * layer.mask_scale + 0.5, 0.0).x;
}

// The picture without its screen, premultiplied, in the working space.
fn keyed(pixel: vec2f) -> vec4f {
    let texel = sample_signal(pixel);
    var color = texel.rgb;
    var alpha = texel.a * mask_at(pixel);
    var light: vec3f;
    if layer.strength >= 0.0 {
        var kept = matte(as_compared(color));
        // The smallest matte around pulls the edge in.
        if layer.shrink > 0.0 {
            kept = min(kept, matte_at(pixel + vec2f(layer.shrink, 0.0)));
            kept = min(kept, matte_at(pixel - vec2f(layer.shrink, 0.0)));
            kept = min(kept, matte_at(pixel + vec2f(0.0, layer.shrink)));
            kept = min(kept, matte_at(pixel - vec2f(0.0, layer.shrink)));
        }
        alpha *= kept;
    }
    if layer.strength >= 0.0 && layer.is_picked != 0u {
        // A picked color lies in the preview's space, so the spill is taken off there too.
        let shown = srgb_encode(max(to_light(color, picture.tone), vec3f(0.0)));
        light = adjusted(srgb_decode(hold_down(shown)));
    } else {
        if layer.strength >= 0.0 {
            color = despill(color);
        }
        light = to_working(color);
    }

    return vec4f(light * alpha, alpha);
}

// The signed distance to the rounded box, below 0 inside.
fn box_distance(point: vec2f) -> f32 {
    let q = abs(point - layer.middle) - layer.half_size + layer.radius;
    return length(max(q, vec2f(0.0))) + min(max(q.x, q.y), 0.0) - layer.radius;
}

// How opaque the picture is at one pixel, from a single sample: enough for a soft shadow.
fn opacity_at(pixel: vec2f) -> f32 {
    let point = layer.axis_x * pixel.x + layer.axis_y * pixel.y + layer.origin;
    if box_distance(point) > 0.0 {
        return 0.0;
    }

    var alpha: f32;
    var color: vec3f;
    if layer.is_rgba != 0u {
        let texel = average(luma_texture, pixel, 1u, vec2f(1.0), 0.0);
        alpha = texel.a;
        color = texel.rgb / max(alpha, 1.0 / 255.0);
    } else {
        let luma = average(luma_texture, pixel, 1u, vec2f(1.0), 0.0).x;
        let chroma = average(chroma_texture, pixel, 1u, picture.chroma_scale, picture.chroma_shift).xy;
        alpha = 1.0;
        color = to_rgb(vec3f(luma, chroma));
    }
    if layer.strength >= 0.0 {
        alpha *= matte(as_compared(color));
    }

    return alpha * mask_at(pixel);
}

fn shadow_of_shape(pixel: vec2f) -> f32 {
    let cast_from = pixel - vec2f(0.0, length(layer.shadow_step));
    var sum = 0.0;
    for (var tap = 0u; tap < SHADOW_TAPS; tap++) {
        let angle = f32(tap) * GOLDEN_ANGLE;
        let reach = layer.shadow_blur * sqrt((f32(tap) + 0.5) / f32(SHADOW_TAPS));
        sum += opacity_at(cast_from + reach * vec2f(cos(angle), sin(angle)));
    }

    return SHADOW_OPACITY * sum / f32(SHADOW_TAPS);
}

@fragment
fn fs_layer(@builtin(position) position: vec4f) -> @location(0) vec4f {
    let point = layer.axis_x * position.x + layer.axis_y * position.y + layer.origin;
    let distance_to_box = box_distance(point);
    let cover = clamp(0.5 - distance_to_box, 0.0, 1.0);

    var color = keyed(position.xy);
    if layer.border > 0.0 {
        let inside = clamp(0.5 - distance_to_box - layer.border, 0.0, 1.0);
        color = mix(vec4f(layer.border_color, 1.0), color, inside);
    }
    color *= cover;

    if layer.shadow_blur > 0.0 && layer.is_shadow_shaped != 0u {
        if color.a < 0.999 && box_distance(point - layer.shadow_step) < layer.shadow_blur {
            color.a += (1.0 - color.a) * shadow_of_shape(position.xy);
        }
    } else if layer.shadow_blur > 0.0 {
        let cast_distance = box_distance(point - layer.shadow_step);
        let shade = SHADOW_OPACITY * (1.0 - smoothstep(-layer.shadow_blur, layer.shadow_blur, cast_distance));
        color.a += (1.0 - color.a) * shade * (1.0 - cover);
    }

    return color * layer.opacity;
}

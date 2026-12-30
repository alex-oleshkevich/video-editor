const TRANSFER_HLG: u32 = 1u;
const TRANSFER_PQ: u32 = 2u;
const TRANSFER_APPLE_LOG: u32 = 3u;

struct Picture {
    // source_uv = origin + axis_x * pixel.x + axis_y * pixel.y
    origin: vec2f,
    axis_x: vec2f,
    axis_y: vec2f,
    chroma_scale: vec2f,
    chroma_shift: f32,
    taps: u32,
    transfer: u32,
    is_bt2020: u32,
    // value = sample * x + y
    luma_range: vec2f,
    chroma_range: vec2f,
    // kr, kb
    weights: vec2f,
    // teal shadows against warm highlights, 0..1
    split: f32,
    padding: f32,
    // knee, highest output, highest input; a highest output of 0 turns tone mapping off
    tone: vec4f,
    // brightness, contrast, saturation, temperature, each -1..1
    adjust: vec4f,
    // exposure, highlights, shadows, whites, each -1..1
    light: vec4f,
    // blacks, tint, vibrance, fade, each -1..1
    finish: vec4f,
    // the same three rows for the filter
    filter_adjust: vec4f,
    filter_light: vec4f,
    filter_finish: vec4f,
}

@group(0) @binding(0) var luma_texture: texture_2d<f32>;
@group(0) @binding(1) var chroma_texture: texture_2d<f32>;
@group(0) @binding(2) var linear_sampler: sampler;
@group(0) @binding(3) var<uniform> picture: Picture;
// Past the bindings of `layer.wgsl`, which is built together with this file.
@group(0) @binding(6) var working_texture: texture_2d<f32>;

// The mean of `taps` x `taps` bilinear samples spread over one output pixel: a box filter.
fn average(plane: texture_2d<f32>, pixel: vec2f, taps: u32, scale: vec2f, shift: f32) -> vec4f {
    var sum = vec4f(0.0);

    for (var x = 0u; x < taps; x++) {
        for (var y = 0u; y < taps; y++) {
            let at = pixel + (vec2f(f32(x), f32(y)) + 0.5) / f32(taps) - 0.5;
            let uv = picture.origin + picture.axis_x * at.x + picture.axis_y * at.y;
            sum += textureSampleLevel(plane, linear_sampler, uv * scale + vec2f(shift, 0.0), 0.0);
        }
    }

    return sum / f32(taps * taps);
}

// Chroma has half the resolution, so it needs half the samples.
fn sample_yuv(pixel: vec2f) -> vec3f {
    let luma = average(luma_texture, pixel, picture.taps, vec2f(1.0), 0.0).x;
    let chroma = average(chroma_texture, pixel, (picture.taps + 1u) / 2u, picture.chroma_scale, picture.chroma_shift).xy;

    return vec3f(luma, chroma);
}

fn to_rgb(sample: vec3f) -> vec3f {
    let y = sample.x * picture.luma_range.x + picture.luma_range.y;
    let chroma = sample.yz * picture.chroma_range.x + picture.chroma_range.y;
    let kr = picture.weights.x;
    let kb = picture.weights.y;

    let r = y + 2.0 * (1.0 - kr) * chroma.y;
    let b = y + 2.0 * (1.0 - kb) * chroma.x;
    let g = (y - kr * r - kb * b) / (1.0 - kr - kb);

    return clamp(vec3f(r, g, b), vec3f(0.0), vec3f(1.0));
}

fn hlg_to_linear(signal: vec3f) -> vec3f {
    let low = signal * signal / 3.0;
    let high = (exp((signal - HLG_C) / HLG_A) + HLG_B) / 12.0;
    let scene = select(high, low, signal <= vec3f(0.5));
    let gain = pow(max(dot(scene, LUMA_2020), 1e-6), HLG_GAMMA - 1.0);

    return scene * gain * HLG_PEAK_NITS / SDR_WHITE_NITS;
}

fn pq_to_linear(signal: vec3f) -> vec3f {
    let p = pow(signal, vec3f(1.0 / 78.84375));
    let ratio = max(p - 0.8359375, vec3f(0.0)) / (18.8515625 - 18.6875 * p);

    return pow(ratio, vec3f(1.0 / 0.1593017578125)) * 10000.0 / SDR_WHITE_NITS;
}

// Scene light, where 1.0 is a white card and SDR white.
fn apple_log_to_linear(signal: vec3f) -> vec3f {
    let turn = APPLE_LOG_C * (APPLE_LOG_RT - APPLE_LOG_R0) * (APPLE_LOG_RT - APPLE_LOG_R0);
    let low = sqrt(max(signal, vec3f(0.0)) / APPLE_LOG_C) + APPLE_LOG_R0;
    let high = exp2((signal - APPLE_LOG_DELTA) / APPLE_LOG_GAMMA) - APPLE_LOG_BETA;

    return max(select(low, high, signal >= vec3f(turn)), vec3f(0.0));
}

// Pulls colors outside BT.709 toward gray, then rolls the highlights off without a hard clip.
fn tone_map(color: vec3f, tone: vec4f) -> vec3f {
    let knee = tone.x;
    let top = tone.y;
    let peak = tone.z;

    var mapped = color;
    let gray = dot(mapped, LUMA_709);
    let lowest = min(mapped.r, min(mapped.g, mapped.b));
    if lowest < 0.0 {
        mapped = gray + (mapped - gray) * (gray / max(gray - lowest, 1e-6));
    }

    let highest = max(mapped.r, max(mapped.g, mapped.b));
    if highest > knee {
        let bend = 1.0 / (top - knee) - 1.0 / (peak - knee);
        let rolled = knee + (highest - knee) / (1.0 + bend * (highest - knee));
        mapped *= rolled / highest;
    }

    return min(mapped, vec3f(top));
}

// Every curve keeps black and SDR white in place; what is above SDR white passes through.
fn adjust(color: vec3f, basic: vec4f, light: vec4f, finish: vec4f, split: f32) -> vec3f {
    let brightness = basic.x;
    let contrast = basic.y;
    let saturation = basic.z;
    let temperature = basic.w;
    let exposure = light.x;
    let highlights = light.y;
    let shadows = light.z;
    let whites = light.w;
    let blacks = finish.x;
    let tint = finish.y;
    let vibrance = finish.z;
    let fade = finish.w;

    var gain = exp2(vec3f(0.35, 0.03, -0.45) * temperature + vec3f(0.15, -0.3, 0.15) * tint);
    gain /= dot(gain, LUMA_709);
    gain *= exp2(1.5 * exposure);
    let encoded = srgb_encode(max(color * gain, vec3f(0.0)));

    let above_white = max(encoded - 1.0, vec3f(0.0));
    var tone = pow(min(encoded, vec3f(1.0)), vec3f(exp2(-0.8 * brightness)));
    if contrast > 0.0 {
        tone = mix(tone, tone * tone * (3.0 - 2.0 * tone), contrast);
    } else {
        tone = mix(tone, 0.5 + (tone - 0.5) * 0.6, -contrast);
    }
    // Shadows and highlights bend the middle; blacks and whites move the ends.
    tone += 0.9 * shadows * tone * (1.0 - tone) * (1.0 - tone);
    tone += 0.9 * highlights * tone * tone * (1.0 - tone);
    let low = 1.0 - tone;
    tone += 0.2 * (blacks * low * low * low + whites * tone * tone * tone);
    tone = max(tone + fade * (0.2 - 0.25 * tone), vec3f(0.0));
    let level = clamp(dot(tone, LUMA_709), 0.0, 1.0);
    tone += split * (vec3f(-0.09, 0.02, 0.11) * (1.0 - level) * (1.0 - level) + vec3f(0.08, 0.0, -0.08) * level * level);
    tone = max(tone, vec3f(0.0));
    tone += above_white;

    let gray = dot(tone, LUMA_709);
    // A boost spares colors that are already strong, so that skin does not turn red.
    let spread = max(tone.r, max(tone.g, tone.b)) - min(tone.r, min(tone.g, tone.b));
    let room = select(1.0, 1.0 - 0.8 * min(1.5 * spread, 1.0), saturation > 0.0);
    let strength = (1.0 + saturation * room) * (1.0 + vibrance * (1.0 - min(1.5 * spread, 1.0)));

    return srgb_decode(max(gray + (tone - gray) * strength, vec3f(0.0)));
}

// The stored signal as linear BT.709 light, tone mapped.
fn to_light(signal: vec3f, tone: vec4f) -> vec3f {
    var color: vec3f;
    if picture.transfer == TRANSFER_HLG {
        color = hlg_to_linear(signal);
    } else if picture.transfer == TRANSFER_PQ {
        color = pq_to_linear(signal);
    } else if picture.transfer == TRANSFER_APPLE_LOG {
        color = apple_log_to_linear(signal);
    } else {
        color = srgb_decode(signal);
    }

    if picture.is_bt2020 != 0u {
        color = color * BT2020_TO_709;
    }
    if tone.y > 0.0 {
        color = tone_map(color, tone);
    }

    return color;
}

fn is_neutral(basic: vec4f, light: vec4f, finish: vec4f) -> bool {
    return all(basic == vec4f(0.0)) && all(light == vec4f(0.0)) && all(finish == vec4f(0.0));
}

// The clip's own values first, then its filter over the result.
fn adjusted(color: vec3f) -> vec3f {
    var result = color;
    if !is_neutral(picture.adjust, picture.light, picture.finish) {
        result = adjust(result, picture.adjust, picture.light, picture.finish, 0.0);
    }
    if !is_neutral(picture.filter_adjust, picture.filter_light, picture.filter_finish) {
        result = adjust(result, picture.filter_adjust, picture.filter_light, picture.filter_finish, picture.split);
    }

    return result;
}

fn to_working(signal: vec3f) -> vec3f {
    return adjusted(to_light(signal, picture.tone));
}

@fragment
fn fs_picture(@builtin(position) position: vec4f) -> @location(0) vec4f {
    return vec4f(to_working(to_rgb(sample_yuv(position.xy))), 1.0);
}

// The color and filter of an effect layer, over the working picture.
@fragment
fn fs_grade(@builtin(position) position: vec4f) -> @location(0) vec4f {
    let color = textureLoad(working_texture, vec2u(position.xy), 0).rgb;

    return vec4f(adjusted(color), 1.0);
}

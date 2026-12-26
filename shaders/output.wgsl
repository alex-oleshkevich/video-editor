struct Encoding {
    // code = value * x + y
    luma_code: vec2f,
    chroma_code: vec2f,
    // kr, kb
    weights: vec2f,
    // texture value of one code step
    unit: f32,
    is_hlg: u32,
}

@group(0) @binding(0) var working_texture: texture_2d<f32>;
@group(0) @binding(1) var<uniform> encoding: Encoding;

fn hlg_signal(color: vec3f) -> vec3f {
    let display = max(color * BT709_TO_2020, vec3f(0.0)) * SDR_WHITE_NITS / HLG_PEAK_NITS;
    let luma = max(dot(display, LUMA_2020), 1e-6);
    let scene = clamp(display * pow(luma, (1.0 - HLG_GAMMA) / HLG_GAMMA), vec3f(0.0), vec3f(1.0));

    let low = sqrt(3.0 * scene);
    let high = HLG_A * log(max(12.0 * scene - HLG_B, vec3f(1e-6))) + HLG_C;
    return select(high, low, scene <= vec3f(1.0 / 12.0));
}

fn signal(pixel: vec2u) -> vec3f {
    let color = textureLoad(working_texture, pixel, 0).rgb;
    if encoding.is_hlg != 0u {
        return hlg_signal(color);
    }
    return srgb_encode(clamp(color, vec3f(0.0), vec3f(1.0)));
}

@fragment
fn fs_rgb(@builtin(position) position: vec4f) -> @location(0) vec4f {
    return vec4f(signal(vec2u(position.xy)), 1.0);
}

fn luma_value(pixel: vec2u) -> f32 {
    let weights = vec3f(encoding.weights.x, 1.0 - encoding.weights.x - encoding.weights.y, encoding.weights.y);
    let code = dot(signal(pixel), weights) * encoding.luma_code.x + encoding.luma_code.y;

    return floor(code + 0.5) * encoding.unit;
}

// Left-sited 4:2:0: a [1 2 1] filter across, the mean of two rows down.
fn chroma_value(pixel: vec2u) -> vec2f {
    let last = textureDimensions(working_texture) - 1u;
    let center = pixel * 2u;
    let left = max(center.x, 1u) - 1u;
    let right = min(center.x + 1u, last.x);
    let below = min(center.y + 1u, last.y);

    var sum = vec3f(0.0);
    for (var row = 0u; row < 2u; row++) {
        let y = select(center.y, below, row == 1u);
        sum += signal(vec2u(left, y)) + 2.0 * signal(vec2u(center.x, y)) + signal(vec2u(right, y));
    }
    let color = sum / 8.0;

    let kr = encoding.weights.x;
    let kb = encoding.weights.y;
    let luma = dot(color, vec3f(kr, 1.0 - kr - kb, kb));
    let difference = vec2f((color.b - luma) / (2.0 * (1.0 - kb)), (color.r - luma) / (2.0 * (1.0 - kr)));
    let code = difference * encoding.chroma_code.x + encoding.chroma_code.y;

    return floor(code + 0.5) * encoding.unit;
}

@fragment
fn fs_luma(@builtin(position) position: vec4f) -> @location(0) vec4f {
    return vec4f(luma_value(vec2u(position.xy)), 0.0, 0.0, 1.0);
}

@fragment
fn fs_chroma(@builtin(position) position: vec4f) -> @location(0) vec4f {
    return vec4f(chroma_value(vec2u(position.xy)), 0.0, 1.0);
}

// 10-bit planes are integer targets: unlike 16-bit normalized ones, every GPU can draw to them.
@fragment
fn fs_luma_10(@builtin(position) position: vec4f) -> @location(0) vec4u {
    return vec4u(u32(luma_value(vec2u(position.xy))), 0u, 0u, 1u);
}

@fragment
fn fs_chroma_10(@builtin(position) position: vec4f) -> @location(0) vec4u {
    return vec4u(vec2u(chroma_value(vec2u(position.xy))), 0u, 1u);
}

// Working space: linear light, BT.709 primaries, 1.0 = SDR white = 203 nits (BT.2408).
const SDR_WHITE_NITS: f32 = 203.0;
const HLG_PEAK_NITS: f32 = 1000.0;
const HLG_GAMMA: f32 = 1.2;
const HLG_A: f32 = 0.17883277;
const HLG_B: f32 = 0.28466892;
const HLG_C: f32 = 0.55991073;
// Apple Log Profile white paper, as core/src/frame.rs has them.
const APPLE_LOG_R0: f32 = -0.05641088;
const APPLE_LOG_RT: f32 = 0.01;
const APPLE_LOG_C: f32 = 47.28711236;
const APPLE_LOG_BETA: f32 = 0.00964052;
const APPLE_LOG_GAMMA: f32 = 0.08550479;
const APPLE_LOG_DELTA: f32 = 0.69336945;
const LUMA_709: vec3f = vec3f(0.2126, 0.7152, 0.0722);
const LUMA_2020: vec3f = vec3f(0.2627, 0.6780, 0.0593);

// Rows of the matrices: use them as `color * MATRIX`.
const BT2020_TO_709: mat3x3f = mat3x3f(
    vec3f(1.6605, -0.5876, -0.0728),
    vec3f(-0.1246, 1.1329, -0.0083),
    vec3f(-0.0182, -0.1006, 1.1187),
);
const BT709_TO_2020: mat3x3f = mat3x3f(
    vec3f(0.6274, 0.3293, 0.0433),
    vec3f(0.0691, 0.9195, 0.0114),
    vec3f(0.0164, 0.0880, 0.8956),
);

@vertex
fn vs_fullscreen(@builtin(vertex_index) index: u32) -> @builtin(position) vec4f {
    let corner = vec2f(f32((index << 1u) & 2u), f32(index & 2u));
    return vec4f(corner * 2.0 - 1.0, 0.0, 1.0);
}

fn srgb_decode(encoded: vec3f) -> vec3f {
    let curve = pow((encoded + 0.055) / 1.055, vec3f(2.4));
    return select(curve, encoded / 12.92, encoded <= vec3f(0.04045));
}

fn srgb_encode(linear: vec3f) -> vec3f {
    let curve = 1.055 * pow(linear, vec3f(1.0 / 2.4)) - 0.055;
    return select(curve, linear * 12.92, linear <= vec3f(0.0031308));
}

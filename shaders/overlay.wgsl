// A premultiplied image placed pixel for pixel on the frame.
@group(0) @binding(0) var overlay_texture: texture_2d<f32>;

struct Corner {
    @builtin(position) position: vec4f,
    @location(0) texel: vec2f,
}

@vertex
fn vs_overlay(@builtin(vertex_index) index: u32, @location(0) area: vec4f) -> Corner {
    let corner = vec2f(f32(index & 1u), f32(index >> 1u));

    var out: Corner;
    out.position = vec4f(mix(area.xy, area.zw, corner), 0.0, 1.0);
    out.texel = corner * vec2f(textureDimensions(overlay_texture));
    return out;
}

@fragment
fn fs_overlay(corner: Corner) -> @location(0) vec4f {
    return textureLoad(overlay_texture, vec2u(corner.texel), 0);
}

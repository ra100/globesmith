// Halves a level of the cloud columns' textures (preview_cubemap.wgsl), so
// that long steps toward the sun can read columns as wide as themselves.

@group(0) @binding(0) var depth_tex: texture_2d<f32>;
@group(0) @binding(1) var heights_tex: texture_2d<f32>;
@group(0) @binding(2) var linear_sampler: sampler;

struct VertexOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
}

@vertex
fn vs_main(@builtin(vertex_index) index: u32) -> VertexOutput {
    let corner = vec2<f32>(f32((index << 1u) & 2u), f32(index & 2u));
    return VertexOutput(vec4<f32>(corner * vec2<f32>(2.0, -2.0) + vec2<f32>(-1.0, 1.0), 0.0, 1.0), corner);
}

struct Columns {
    @location(0) depth: vec4<f32>,
    @location(1) heights: vec4<f32>,
}

@fragment
fn fs_main(in: VertexOutput) -> Columns {
    return Columns(
        textureSampleLevel(depth_tex, linear_sampler, in.uv, 0.0),
        textureSampleLevel(heights_tex, linear_sampler, in.uv, 0.0),
    );
}

// Levels 1 to 4 at once, for cloud_column_levels_apart.wgsl: side by side in a
// picture as wide as the finest level and half as high. That one is a multiple of
// 16 pixels wide.
@fragment
fn fs_side_by_side(in: VertexOutput) -> Columns {
    let side = f32(textureDimensions(depth_tex).x);
    // Both in widths of the picture, as are the start and width of a level.
    let place = in.uv * vec2<f32>(1.0, 0.5);
    var texels = 2;
    var width = 0.5;
    while (texels < 16 && place.x >= 1.0 - width) {
        texels *= 2;
        width *= 0.5;
    }
    let inside = (place - vec2<f32>(1.0 - 2.0 * width, 0.0)) / width;
    if (any(inside >= vec2<f32>(1.0))) { return Columns(vec4<f32>(0.0), vec4<f32>(0.0)); }
    let corner = inside * side - 0.5 * f32(texels);
    var sum = Columns(vec4<f32>(0.0), vec4<f32>(0.0));
    // Between four texels each.
    let taps = texels / 2;
    for (var y = 0; y < taps; y++) {
        for (var x = 0; x < taps; x++) {
            let uv = (corner + 1.0 + 2.0 * vec2<f32>(vec2<i32>(x, y))) / side;
            sum.depth += textureSampleLevel(depth_tex, linear_sampler, uv, 0.0);
            sum.heights += textureSampleLevel(heights_tex, linear_sampler, uv, 0.0);
        }
    }
    let share = 1.0 / f32(taps * taps);
    return Columns(sum.depth * share, sum.heights * share);
}

// As cloud_column_levels.wgsl, for Blender's Python, which cannot write the mip levels
// of a texture: levels 1 to 4 lie side by side in one more texture, half as high as
// wide, as `fs_side_by_side` in cloud_column_mips.wgsl draws them.

@group(0) @binding(16) var coarser_depth_tex: texture_2d<f32>;
@group(0) @binding(17) var coarser_heights_tex: texture_2d<f32>;

const COARSEST_COLUMN_LEVEL: f32 = 4.0;

fn cloud_column_coarser(columns: texture_2d<f32>, uv: vec2<f32>, level: f32) -> vec4<f32> {
    let size = vec2<f32>(textureDimensions(columns));
    let width = size.x * exp2(-level);
    // Half a pixel from the border, so that no other level mixes in.
    let pixel = clamp(uv * width, vec2<f32>(0.5), vec2<f32>(width - 0.5));
    let start = vec2<f32>(size.x - 2.0 * width, 0.0);
    return textureSampleLevel(columns, height_sampler, (start + pixel) / size, 0.0);
}

fn cloud_column_level(
    finest: texture_2d<f32>, coarser: texture_2d<f32>, uv: vec2<f32>, level: f32,
) -> vec4<f32> {
    let kept = clamp(level, 0.0, COARSEST_COLUMN_LEVEL);
    let below = min(floor(kept), COARSEST_COLUMN_LEVEL - 1.0);
    var fine: vec4<f32>;
    if (below < 1.0) {
        fine = textureSampleLevel(finest, height_sampler, uv, 0.0);
    } else {
        fine = cloud_column_coarser(coarser, uv, below);
    }
    if (kept <= below) { return fine; }
    return mix(fine, cloud_column_coarser(coarser, uv, below + 1.0), kept - below);
}

fn cloud_column_depth(uv: vec2<f32>, level: f32) -> vec3<f32> {
    return cloud_column_level(cloud_column_depth_tex, coarser_depth_tex, uv, level).rgb;
}

fn cloud_column_heights(uv: vec2<f32>, level: f32) -> vec4<f32> {
    return cloud_column_level(cloud_column_heights_tex, coarser_heights_tex, uv, level);
}

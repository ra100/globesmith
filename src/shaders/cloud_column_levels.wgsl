// The view's cloud columns at a place of their texture, averaged over 2^level pixels.
// `cloud_column_levels_apart.wgsl` is the same for programs without mip levels.

fn cloud_column_depth(uv: vec2<f32>, level: f32) -> vec3<f32> {
    return textureSampleLevel(cloud_column_depth_tex, height_sampler, uv, level).rgb;
}

fn cloud_column_heights(uv: vec2<f32>, level: f32) -> vec4<f32> {
    return textureSampleLevel(cloud_column_heights_tex, height_sampler, uv, level);
}

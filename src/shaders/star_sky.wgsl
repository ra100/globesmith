// A sky of stars with places of their own, for the layer behind the planet. It
// looks like the add-on's `star_world`: a star stands wherever one of the
// points scattered in space lies on the sphere of the sky.

struct Sky {
    // The camera's axes in the sky's frame: right, up and back. In `w`, the
    // picture's place at pixel (0, 0) across and down, and its step per pixel.
    right: vec4<f32>,
    up: vec4<f32>,
    back: vec4<f32>,
}

@group(0) @binding(0) var<uniform> sky: Sky;

// Radius of the sphere, in cells that hold one point each.
const RADIUS: f32 = 90.0;
// How near a point must be to the sphere, and the size of a star.
const REACH: f32 = 0.05;

fn random(cell: vec3<i32>, salt: u32) -> vec3<f32> {
    // PCG3D (Jarzynski and Olano 2020), as in the clouds.
    var v = (vec3<u32>(cell) + vec3<u32>(salt, 0u, 0u)) * 1664525u + 1013904223u;
    v.x += v.y * v.z;
    v.y += v.z * v.x;
    v.z += v.x * v.y;
    v ^= v >> vec3<u32>(16u);
    v.x += v.y * v.z;
    v.y += v.z * v.x;
    v.z += v.x * v.y;
    return vec3<f32>(v >> vec3<u32>(8u)) / 16777216.0;
}

@vertex
fn vs_main(@builtin(vertex_index) index: u32) -> @builtin(position) vec4<f32> {
    return vec4<f32>(f32(index & 1u) * 4.0 - 1.0, f32(index >> 1u) * 4.0 - 1.0, 0.0, 1.0);
}

@fragment
fn fs_main(@builtin(position) pixel: vec4<f32>) -> @location(0) vec4<f32> {
    let step = sky.back.w;
    let across = sky.right.w + pixel.x * step;
    let down = sky.up.w + pixel.y * step;
    let place = normalize(sky.right.xyz * across - sky.up.xyz * down - sky.back.xyz) * RADIUS;
    let nearest = vec3<i32>(floor(place));
    // Never smaller than a pixel, but then fainter: stars do not flicker when
    // the camera moves.
    let size = REACH;
    let drawn = clamp(1.2 * step * RADIUS, size, 0.5);
    var light = vec3<f32>(0.0);
    for (var i = 0; i < 27; i++) {
        let cell = nearest + vec3<i32>(i % 3, i / 3 % 3, i / 9) - 1;
        let point = vec3<f32>(cell) + random(cell, 0u);
        let distance = length(point);
        if (abs(distance - RADIUS) > REACH) { continue; }
        let away = length(point / distance * RADIUS - place);
        if (away >= drawn) { continue; }
        let kind = random(cell, 7919u);
        // Few bright stars and many faint ones.
        let brightness = pow(kind.x, 12.0) * 6.0 + 0.05;
        let warm = mix(vec3<f32>(1.0, 0.75, 0.5), vec3<f32>(1.0), min(2.0 * kind.y, 1.0));
        let color = mix(warm, vec3<f32>(0.6, 0.78, 1.0), max(2.0 * kind.y - 1.0, 0.0));
        light += color * brightness * (1.0 - away / drawn) * (size / drawn) * (size / drawn);
    }
    return vec4<f32>(light, 1.0);
}

struct Params { image: vec4f, source: vec4f, display: vec4f }
struct VertexOut {
    @builtin(position) position: vec4f,
    @location(0) image_uv: vec2f,
    @location(1) sample_uv: vec2f,
    @location(2) @interpolate(flat) crop_bounds: vec4f,
}
@group(0) @binding(0) var<uniform> p: Params;
@group(0) @binding(1) var image: texture_2d<f32>;
@group(0) @binding(2) var linear_filter: sampler;

@vertex fn vertex(@builtin(vertex_index) id: u32) -> VertexOut {
    let xy = array(vec2f(-1., -1.), vec2f(3., -1.), vec2f(-1., 3.))[id];
    let canvas_uv = vec2f(xy.x + 1., 1. - xy.y) * 0.5;
    let uv = (canvas_uv - p.image.xy) / p.image.zw;
    // Crop edges are integer texel boundaries. This work depends only on the
    // frame and layout; do it at the three vertices, not for every output pixel.
    let size = vec2f(textureDimensions(image));
    let first = round(p.source.xy * size);
    let count = max(vec2f(1.), round(p.source.zw * size));
    let bounds = vec4f((first + vec2f(0.5)) / size, (first + count - vec2f(0.5)) / size);
    return VertexOut(vec4f(xy, 0., 1.), uv, p.source.xy + uv * p.source.zw, bounds);
}

fn pq(linear_p3: vec3f) -> vec3f {
    // Linear Display P3 D65 -> linear BT.2020 D65, then absolute ST 2084.
    let rgb = vec3f(dot(vec3f(0.753833034, 0.198597369, 0.047569597), linear_p3),
                    dot(vec3f(0.045743849, 0.941777220, 0.012478931), linear_p3),
                    dot(vec3f(-0.001210340, 0.017601717, 0.983608623), linear_p3));
    let l = pow(clamp(rgb * (p.display.x / 10000.), vec3f(0.), vec3f(1.)), vec3f(2610. / 16384.));
    return pow((vec3f(3424. / 4096.) + (2413. / 128.) * l) /
               (vec3f(1.) + (2392. / 128.) * l), vec3f(2523. / 32.));
}

@fragment fn fragment(in: VertexOut) -> @location(0) vec4f {
    if (any(in.image_uv < vec2f(0.)) || any(in.image_uv > vec2f(1.))) {
        // Opaque black bars, not desktop transparency or a lifted black level.
        return vec4f(0., 0., 0., 1.);
    }
    // Interpolate in linear light, without sampling outside the retained crop.
    let sample_uv = clamp(in.sample_uv, in.crop_bounds.xy, in.crop_bounds.zw);
    return vec4f(pq(textureSampleLevel(image, linear_filter, sample_uv, 0.).rgb), 1.);
}

// Same extended-linear Display P3 intent as hdr.metal.
struct Params {
    dimensions_transfer: vec4u,
    matrix: array<vec4f, 3>,
    luma: vec4f,
    display: vec4f,
}
@group(0) @binding(0) var<storage, read> source: array<f32>;
@group(0) @binding(1) var<uniform> p: Params;
@group(0) @binding(2) var<storage, read> curves: array<f32>;
@group(0) @binding(3) var output_image: texture_storage_2d<rgba16float, write>;

fn curve(table: u32, value: f32) -> f32 {
    let n = p.dimensions_transfer.w;
    let pos = clamp(value, 0., 1.) * f32(n);
    let lower = min(u32(pos), n - 1u);
    let offset = table * (n + 1u) + lower;
    return mix(curves[offset], curves[offset + 1u], pos - f32(lower));
}

@compute @workgroup_size(8, 8)
fn prepare(@builtin(global_invocation_id) pos: vec3u) {
    let dims = p.dimensions_transfer;
    if (any(pos.xy >= dims.xy)) { return; }
    let i = (pos.y * dims.x + pos.x) * 3u;
    var rgb = vec3f(source[i], source[i + 1u], source[i + 2u]);
    // Typed Dolby Vision reconstruction already contains linear nits.
    if (dims.z != 8u) {
        let table = select(1u, 0u, dims.z == 16u);
        rgb = vec3f(curve(table, rgb.r), curve(table, rgb.g), curve(table, rgb.b));
        if (dims.z == 18u) {
            rgb *= curve(2u, sqrt(max(dot(p.luma.xyz, rgb), 0.)));
        }
    }
    rgb = vec3f(dot(p.matrix[0].xyz, rgb), dot(p.matrix[1].xyz, rgb),
               dot(p.matrix[2].xyz, rgb)) / p.display.y;
    let luma = vec3f(0.22897456407, 0.69173852184, 0.07928691409);
    let h = p.display.x;
    var y = max(dot(luma, rgb), 0.);
    if (y > h * 0.5) {
        rgb *= (h - 0.25 * h * h / y) / y;
    } else if (y <= 0.) {
        rgb = vec3f(0.);
    }
    y = clamp(dot(luma, rgb), 0., h);
    var scale = 1.;
    for (var c = 0u; c < 3u; c++) {
        let delta = rgb[c] - y;
        if (delta > 0.) { scale = min(scale, (h - y) / delta); }
        if (delta < 0.) { scale = min(scale, -y / delta); }
    }
    textureStore(output_image, pos.xy, vec4f(clamp(vec3f(y) + scale * (rgb - vec3f(y)), vec3f(0.), vec3f(h)), 1.));
}

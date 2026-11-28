#include <metal_stdlib>
using namespace metal;

struct HdrParams {
    uint4 dimensions_transfer;
    float4 matrix[3];
    float4 luma;
    float4 display; // current headroom, source reference white in nits
};

float curve(device const float *table, float value, uint intervals) {
    float position = clamp(value, 0.0f, 1.0f) * float(intervals);
    uint lower = min(uint(position), intervals - 1);
    return mix(table[lower], table[lower + 1], position - float(lower));
}

kernel void hdr_preview(device const packed_float3 *source [[buffer(0)]],
                        constant HdrParams &p [[buffer(1)]],
                        device const float *pq [[buffer(2)]],
                        device const float *hlg [[buffer(3)]],
                        device const float *gain [[buffer(4)]],
                        texture2d<half, access::write> target [[texture(0)]],
                        uint2 position [[thread_position_in_grid]]) {
    if (position.x >= p.dimensions_transfer.x || position.y >= p.dimensions_transfer.y) return;
    float3 code = source[position.y * p.dimensions_transfer.x + position.x];
    float3 rgb;
    if (p.dimensions_transfer.z == 8) {
        // Explicit typed DV-core input is already linear BT.2020 cd/m².
        // Preserve negative/extended channels until gamut compression; no EOTF.
        rgb = code;
    } else if (p.dimensions_transfer.z == 16) {
        rgb = float3(curve(pq, code.r, p.dimensions_transfer.w),
                     curve(pq, code.g, p.dimensions_transfer.w),
                     curve(pq, code.b, p.dimensions_transfer.w));
    } else {
        rgb = float3(curve(hlg, code.r, p.dimensions_transfer.w),
                     curve(hlg, code.g, p.dimensions_transfer.w),
                     curve(hlg, code.b, p.dimensions_transfer.w));
        rgb *= curve(gain, sqrt(max(dot(p.luma.xyz, rgb), 0.0f)), p.dimensions_transfer.w);
    }
    rgb = float3(dot(p.matrix[0].xyz, rgb), dot(p.matrix[1].xyz, rgb), dot(p.matrix[2].xyz, rgb)) / p.display.y;
    const float3 target_luma = float3(0.22897456407f, 0.69173852184f, 0.07928691409f);
    float h = p.display.x;
    float y = max(dot(target_luma, rgb), 0.0f);
    float mapped = y <= h * 0.5f ? y : h - 0.25f * h * h / y;
    rgb *= y > 0.0f ? mapped / y : 0.0f;
    y = clamp(dot(target_luma, rgb), 0.0f, h);
    float scale = 1.0f;
    for (uint c = 0; c < 3; ++c) {
        float delta = rgb[c] - y;
        if (delta > 0.0f) scale = min(scale, (h - y) / delta);
        else if (delta < 0.0f) scale = min(scale, -y / delta);
    }
    rgb = clamp(y + scale * (rgb - y), 0.0f, h);
    // Extended-linear Display P3, not PQ code values and not 8-bit SDR.
    target.write(half4(half3(rgb), half(1.0f)), position);
}

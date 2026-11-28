#include <metal_stdlib>
using namespace metal;
struct SurfaceParams { float4 image; float4 source; float4 viewport; };
struct VertexOut { float4 position [[position]]; float2 uv; };
vertex VertexOut canvas_vertex(uint id [[vertex_id]]) {
    const float2 positions[3] = { float2(-1,-1), float2(3,-1), float2(-1,3) };
    VertexOut out;
    float2 p=positions[id];
    out.position=float4(p,0,1);
    out.uv=float2((p.x+1)*0.5,(1-p.y)*0.5);
    return out;
}
fragment half4 canvas_fragment(VertexOut in [[stage_in]],
    constant SurfaceParams &p [[buffer(0)]], texture2d<half> image [[texture(0)]]) {
    float2 uv=(in.uv-p.image.xy)/p.image.zw;
    if (any(uv<0.0f)||any(uv>1.0f)) return half4(0.005f,0.005f,0.005f,1.0f);
    constexpr sampler filter(coord::normalized,address::clamp_to_edge,filter::linear);
    // Crop boundaries are original integer texel edges. The texture still
    // contains the uncropped source: clamp filtering to retained texel centers,
    // not just full-texture edges, especially when magnified. Snap normalized
    // bounds back to integers to avoid rounding a one-texel crop inside-out.
    float2 size=float2(image.get_width(),image.get_height());
    float2 first=round(p.source.xy*size);
    float2 count=max(float2(1.0f),round(p.source.zw*size));
    float2 sample_uv=clamp(p.source.xy+uv*p.source.zw,
        (first+0.5f)/size,(first+count-0.5f)/size);
    return image.sample(filter,sample_uv);
}

// Apple QuartzCore `variable_blur_downsample_compute` 13-tap diamond Gaussian.
// Sigma ≈ 1.79 texels, truncated at Manhattan/Euclidean distance 2.
cbuffer BlurConstants : register(b0) {
    float2 texel_size;
    float2 direction;
};

Texture2D src_tex : register(t0);
SamplerState linear_clamp : register(s0);

struct VSOut {
    float4 pos : SV_Position;
    float2 uv  : TEXCOORD0;
};

VSOut VSMain(uint id : SV_VertexID) {
    VSOut o;
    float2 uv = float2((id << 1) & 2, id & 2);
    o.uv = uv;
    o.pos = float4(uv * float2(2.0, -2.0) + float2(-1.0, 1.0), 0.0, 1.0);
    return o;
}

float3 sampleAt(float2 uv, float2 offset_px) {
    return src_tex.Sample(linear_clamp, uv + offset_px * texel_size).rgb;
}

float4 PSMain(VSOut i) : SV_Target {
    float2 uv = i.uv;
    // Scale offsets by direction.x if caller passes a stride multiplier; default 1.0
    float s = max(direction.x, 1.0);

    float3 c = 0.105469 * sampleAt(uv, float2(0.0, 0.0));
    c += 0.0902099 * (
        sampleAt(uv, float2( s, 0.0)) +
        sampleAt(uv, float2(-s, 0.0)) +
        sampleAt(uv, float2(0.0,  s)) +
        sampleAt(uv, float2(0.0, -s))
    );
    c += 0.0770874 * (
        sampleAt(uv, float2( s,  s)) +
        sampleAt(uv, float2(-s,  s)) +
        sampleAt(uv, float2( s, -s)) +
        sampleAt(uv, float2(-s, -s))
    );
    c += 0.0563354 * (
        sampleAt(uv, float2( 2.0 * s, 0.0)) +
        sampleAt(uv, float2(-2.0 * s, 0.0)) +
        sampleAt(uv, float2(0.0,  2.0 * s)) +
        sampleAt(uv, float2(0.0, -2.0 * s))
    );

    return float4(c, 1.0);
}

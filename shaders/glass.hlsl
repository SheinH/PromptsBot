// Liquid Glass composite shader ported from decompiled macOS 27.2 QuartzCore
// `glass_background_sdf_all_lph` (SHADERS.md + GLASS_RECIPES.md: Notif dark recipe).
// Permanently locked to Dark Glass.
cbuffer GlassConstants : register(b0) {
    float2 viewport_size;   // Window pixel dimensions
    float2 card_center;     // Card center in pixels
    float2 card_half_size;  // Half-width, half-height in pixels
    float  corner_radius;   // Rounded corner radius in pixels
    float  opacity;         // Overall alpha (0..1)
    float  subdued;         // 1.0 if copied/subdued, 0.0 otherwise
    float  hovered;         // 1.0 if hovered, 0.0 otherwise
    float  is_error;        // 1.0 if error card, 0.0 otherwise
    float  has_capture;     // 1.0 if live desktop texture is bound, 0.0 for fallback
    float2 uv_scale;        // Scale from window UV to capture UV
    float2 uv_offset;       // Offset in capture UV
};

Texture2D bg_blurred : register(t0);
Texture2D bg_sharp   : register(t1);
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

float sdRoundedBox(float2 p, float2 b, float r) {
    float2 q = abs(p) - b + r;
    return min(max(q.x, q.y), 0.0) + length(max(q, 0.0)) - r;
}

float2 calcInwardNormal(float2 p, float2 b, float r) {
    float eps = 1.0;
    float dx = sdRoundedBox(p + float2(eps, 0.0), b, r) - sdRoundedBox(p - float2(eps, 0.0), b, r);
    float dy = sdRoundedBox(p + float2(0.0, eps), b, r) - sdRoundedBox(p - float2(0.0, eps), b, r);
    float2 n = float2(dx, dy);
    float len = length(n);
    return len > 1e-4 ? -n / len : float2(0.0, 1.0);
}

// Exact 7th-order odd minimax polynomial for 0.5 * erfc(x / sqrt(2)) from SHADERS.md
// (QuartzCore AIR IR half-precision coefficients; 0x3F350481 = 0.7071f).
float gauss_cdf_approx(float x) {
    float z = x * 0.7071;
    float t = saturate(z * 0.25 + 0.5) * 4.0 - 2.0; // clamp z to [-2, 2]
    float t2 = t * t;
    float p = mad(0.00295448, t2, -0.0344543);
    p = mad(p, t2,  0.168213);
    p = mad(p, t2, -0.560546);
    p = mad(p, t,   0.5);
    return p;
}

// Exact Apple QuartzCore glass_background_* colour response curve:
//   q = (k, luma_gain, chroma_gain, offset)
//   Notif dark (GLASS_RECIPES.md): (0.65, 1.000, 1.30, 0.125)
float3 respond(float3 c, float L, float4 q) {
    float s = saturate(1.0 - q.x * L);
    return float3(q.w + q.y * s * L, q.w + q.y * s * L, q.w + q.y * s * L)
         + (c - float3(L, L, L)) * (q.z * s * (1.0 + 0.3 * (1.0 - s)));
}

float4 PSMain(VSOut i) : SV_Target {
    float2 px = i.uv * viewport_size;
    float2 p = px - card_center;
    float d = sdRoundedBox(p, card_half_size, corner_radius);

    // Outer drop shadow using Apple's exact gauss_cdf_approx (SHADERS.md / GLASS_RECIPES.md):
    //   Notif dark: offset = (0, 8), fill alpha = 0.30, shadow_opacity = 0.6001
    //   Radius 11px => polynomial hits ~0.0 at 2*sqrt(2)*11 = 31.1px < WINDOW_PAD (32px).
    float d_drop = sdRoundedBox(p - float2(0.0, 8.0), card_half_size, corner_radius);
    float drop_inv_r = 1.0 / 11.0;
    float drop_cdf = gauss_cdf_approx(d_drop * drop_inv_r);
    float drop_alpha = drop_cdf * (0.6001 * 0.30) * opacity;

    float shape_alpha = 1.0 - smoothstep(-0.75, 0.75, d);
    if (shape_alpha <= 0.001) {
        return float4(0.0, 0.0, 0.0, drop_alpha);
    }

    float dist_in = max(-d, 0.0);
    float2 n_in = calcInwardNormal(p, card_half_size, corner_radius);

    // Quarter-circle convex rim refraction (from glass.py / SHADERS.md)
    const float bezel_px = 34.0;
    const float band_px = 18.0;
    const float max_shift_px = 18.0;
    float t_band = saturate(dist_in / band_px);
    float shift_mag = max_shift_px * (1.0 - sqrt(max(0.0, 1.0 - (1.0 - t_band) * (1.0 - t_band))));
    float2 shift_uv = (n_in * shift_mag / viewport_size) * uv_scale;
    float2 base_uv = i.uv * uv_scale + uv_offset;

    float x_bezel = saturate(dist_in / bezel_px);

    float3 col;
    if (has_capture > 0.5) {
        float chroma = 0.04;
        float r = bg_blurred.Sample(linear_clamp, base_uv + shift_uv * (1.0 + chroma)).r;
        float g = bg_blurred.Sample(linear_clamp, base_uv + shift_uv).g;
        float b = bg_blurred.Sample(linear_clamp, base_uv + shift_uv * (1.0 - chroma)).b;
        float3 refracted = float3(r, g, b);

        // Unbent frost sample (blur fill)
        float3 bf = bg_blurred.Sample(linear_clamp, base_uv).rgb;
        float3 mm = min(refracted, bf);
        col = lerp(lerp(refracted, mm, 0.89), bf, 0.42);

        // Subtle crisp rim clarity on the outer bezel
        float rim_lens = pow(1.0 - t_band, 2.5) * 0.22;
        float3 sharp_s = bg_sharp.Sample(linear_clamp, base_uv + shift_uv * 1.15).rgb;
        col = lerp(col, sharp_s, rim_lens);

        // Apple Notif dark colour response curve (Rec. 709 luma)
        float luma = dot(col, float3(0.2126, 0.7152, 0.0722));
        float4 q_dark = is_error > 0.5
            ? float4(0.65, 0.85, 1.05, 0.14)
            : float4(0.65, 1.000, 1.30, 0.125);
        col = saturate(respond(col, luma, q_dark));

        if (is_error > 0.5) {
            col = lerp(col, float3(0.45, 0.10, 0.12), 0.38);
        }
        if (subdued > 0.5) {
            col = lerp(col, float3(0.09, 0.10, 0.13), 0.32);
        }
        if (hovered > 0.5) {
            col += float3(0.045, 0.05, 0.065);
        }
    } else {
        // Translucent non-refractive fallback
        col = is_error > 0.5
            ? float3(0.28, 0.09, 0.11)
            : float3(0.11, 0.12, 0.16);
        if (hovered > 0.5) col += float3(0.04, 0.045, 0.055);
    }

    float glass_alpha = (has_capture > 0.5 ? 0.96 : 0.88) * opacity;
    if (subdued > 0.5) glass_alpha *= 0.90;

    // Premultiplied glass interior over drop shadow
    float4 color = float4(col * glass_alpha, glass_alpha);

    // Exact Apple inline `ringShadow` from SHADERS.md (lines 177-196):
    //   Notif dark (GLASS_RECIPES.md): offset = 8, stroke = 4, blur_radius = 5,
    //   opacity = 0.059998, mask = 1 (clipped to shape_alpha), composited
    //   source-over as premultiplied black BEFORE keyFillHighlight.
    float d_ring = sdRoundedBox(p - float2(0.0, 8.0), card_half_size, corner_radius);
    float ring_inv_r = 1.0 / 5.0;
    float x0 = d_ring * ring_inv_r;
    float x1 = x0 + 4.0 * ring_inv_r;
    float band = saturate(gauss_cdf_approx(x0) - gauss_cdf_approx(x1));
    float ring_alpha = 0.059998 * band * shape_alpha;
    color = color * (1.0 - ring_alpha) + float4(0.0, 0.0, 0.0, ring_alpha);

    // Subtle Apple key-fill rim highlight at -24 deg + opposite echo (AFTER ringShadow)
    float light_rad = radians(-24.0);
    float2 light_dir = float2(cos(light_rad), sin(light_rad));
    float facing = dot(-n_in, light_dir);
    float lit = pow(max(facing, 0.0), 8.0);
    float echo = pow(max(-facing, 0.0), 8.0);
    float edge_line = exp(-dist_in / 0.90);
    float rim_broad = pow(1.0 - x_bezel, 8.0) * (x_bezel < 1.0 ? 1.0 : 0.0);

    float rim = saturate(edge_line * (0.90 * lit + 0.32 * echo) + rim_broad * 0.065 * lit);
    float fresnel = (0.04 + 0.96 * pow(1.0 - x_bezel, 5.0)) * (x_bezel < 1.0 ? 1.0 : 0.0);

    float hairline = edge_line * (subdued > 0.5 ? 0.05 : 0.09);
    float glow = rim * (hovered > 0.5 ? 0.24 : 0.14) + fresnel * 0.02 + hairline;
    float3 glow_tint = is_error > 0.5 ? float3(1.0, 0.55, 0.55) : float3(1.0, 1.0, 1.0);
    float3 lit_rgb = (color.rgb / max(color.a, 1e-4));
    lit_rgb = lit_rgb + (glow_tint - lit_rgb) * saturate(glow);
    color.rgb = lit_rgb * color.a;

    // Composite card over outer drop shadow using shape_alpha
    float4 out_col = color * shape_alpha + float4(0.0, 0.0, 0.0, drop_alpha) * (1.0 - shape_alpha);
    return out_col;
}

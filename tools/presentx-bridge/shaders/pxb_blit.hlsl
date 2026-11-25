// pxb_blit.hlsl - VIKit presentx-bridge plane blit (self-authored, clean-room).
// Full-screen triangle; the viewport/scissor restrict output to the plane's
// destination rectangle.  Compiled with dxc (vs_6_0 / ps_6_0) by build.ps1 and
// embedded as DXIL byte arrays.
//
// Root signature (built at runtime in presentx_bridge.c):
//   param 0: 12 x 32-bit root constants at b0 (PxbConstants below)
//   param 1: descriptor table, 1 SRV at t0
//   static samplers: s0 point/clamp, s1 linear/clamp
//
// Colour model: the bridge preserves the *display signal*.  UNORM / SRGB
// formats carry an sRGB-encoded signal (SRGB sources are read through their
// UNORM view, so bytes are not decoded).  R16G16B16A16_FLOAT carries linear
// (scRGB-style, 1.0 = SDR white) light.
//   mode 0: pass-through
//   mode 1: linear -> sRGB signal (saturate, sRGB OETF)       FLOAT src, UNORM dst
//   mode 2: sRGB signal -> linear (sRGB EOTF)                 UNORM src, FLOAT dst
// Alpha is passed through (saturated in mode 1).

cbuffer PxbConstants : register(b0)
{
    float4 g_src_rect;   // texels: left, top, right, bottom
    float4 g_dst_rect;   // target pixels: left, top, right, bottom
    float2 g_inv_src;    // 1/src width, 1/src height
    uint   g_mode;
    uint   g_filter;     // 0 nearest (Load), 1 bilinear (SampleLevel)
};

Texture2D<float4> g_src     : register(t0);
SamplerState      g_point   : register(s0);
SamplerState      g_linear  : register(s1);

struct VSOut { float4 pos : SV_Position; };

VSOut VSMain(uint id : SV_VertexID)
{
    VSOut o;
    float2 uv = float2((id << 1) & 2, id & 2);
    o.pos = float4(uv * float2(2.0, -2.0) + float2(-1.0, 1.0), 0.0, 1.0);
    return o;
}

float3 srgb_encode(float3 c)
{
    c = saturate(c);
    float3 lo = c * 12.92;
    float3 hi = 1.055 * pow(c, 1.0 / 2.4) - 0.055;
    return select(c <= 0.0031308, lo, hi);
}

float3 srgb_decode(float3 c)
{
    float3 lo = c / 12.92;
    float3 hi = pow((c + 0.055) / 1.055, 2.4);
    return select(c <= 0.04045, lo, hi);
}

float4 PSMain(float4 pos : SV_Position) : SV_Target
{
    float2 t = (pos.xy - g_dst_rect.xy) / (g_dst_rect.zw - g_dst_rect.xy);
    float2 s = lerp(g_src_rect.xy, g_src_rect.zw, t);   // texel-space position
    float4 c;
    if (g_filter == 0)
    {
        int2 p = int2(floor(s));
        p = clamp(p, int2(g_src_rect.xy), int2(g_src_rect.zw) - 1);
        c = g_src.Load(int3(p, 0));
    }
    else
    {
        float2 lo = g_src_rect.xy + 0.5;
        float2 hi = g_src_rect.zw - 0.5;
        c = g_src.SampleLevel(g_linear, clamp(s, lo, hi) * g_inv_src, 0.0);
    }
    if (g_mode == 1)
        c = float4(srgb_encode(c.rgb), saturate(c.a));
    else if (g_mode == 2)
        c = float4(srgb_decode(c.rgb), c.a);
    return c;
}

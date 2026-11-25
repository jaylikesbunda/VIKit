// stream_ms.hlsl -- authored ms_6_6 stage for the pipeline-state stream checks.
//
// It declares the registers a --logical-hlsl module uses (%images t0 space0,
// %samplers s1 space0, %va_heap u10 space7), so a PSO only creates against a
// root signature that covers them.  That is what makes the stream checks able
// to tell the guest signature from the binder's unified signature.
//
// Authored by hand for the tests; not a shipped program and not a translation.

struct MSOut
{
    float4 position : SV_Position;
    float2 uv : TEXCOORD0;
};

Texture2D<float4> g_images : register(t0, space0);
SamplerState g_samplers : register(s1, space0);
RWByteAddressBuffer g_va_heap : register(u10, space7);

[numthreads(1, 1, 1)]
[outputtopology("triangle")]
void main(out vertices MSOut verts[1], out indices uint3 prims[1])
{
    SetMeshOutputCounts(1, 1);
    float4 texel = g_images.SampleLevel(g_samplers, float2(0.5, 0.5), 0.0);
    g_va_heap.Store(0, asuint(texel.x));
    verts[0].position = float4(0.0, 0.0, 0.0, 1.0);
    verts[0].uv = texel.xy;
    prims[0] = uint3(0, 0, 0);
}

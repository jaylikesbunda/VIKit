// stream_ps.hlsl -- authored ps_6_6 stage for the pipeline-state stream checks.
//
// Matches stream_ms.hlsl's outputs and samples %images t0 space0 with
// %samplers s1 space0, so the pair needs the same root signature the mesh
// stage does.

struct MSOut
{
    float4 position : SV_Position;
    float2 uv : TEXCOORD0;
};

Texture2D<float4> g_images : register(t0, space0);
SamplerState g_samplers : register(s1, space0);

float4 main(MSOut input) : SV_Target
{
    return g_images.SampleLevel(g_samplers, input.uv, 0.0);
}

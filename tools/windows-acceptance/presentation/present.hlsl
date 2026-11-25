struct Vertex {
    float4 position : SV_Position;
    float3 color : COLOR0;
};

Vertex VSMain(uint id : SV_VertexID) {
    static const float2 positions[] = {
        float2(0, 0.65), float2(0.65, -0.55), float2(-0.65, -0.55)
    };
    static const float3 colors[] = {
        float3(1, 0.2, 0), float3(0, 1, 0.3), float3(0.1, 0.3, 1)
    };
    Vertex v;
    v.position = float4(positions[id], 0.5, 1);
    v.color = colors[id];
    return v;
}

float4 PSMain(Vertex v) : SV_Target { return float4(v.color, 1); }

Texture2D<float4> albedo : register(t0);
SamplerState point_sampler : register(s0);

struct AssetVarying {
    float4 position : SV_Position;
    float2 uv : TEXCOORD0;
};

AssetVarying AssetVS(float3 position : POSITION, float2 uv : TEXCOORD0) {
    AssetVarying v;
    v.position = float4(position, 1);
    v.uv = uv;
    return v;
}

float4 AssetPS(AssetVarying v) : SV_Target {
    return albedo.Sample(point_sampler, v.uv);
}

// Authored compute shader for the startup rehearsal fixture.
// It is not game shader code: it exercises the host GPU path, the D3D12
// submission path and the XMem GPU-visible round-trip.
RWByteAddressBuffer g_src : register(u0);
RWByteAddressBuffer g_dst : register(u1);

[numthreads(64, 1, 1)]
void CSMain(uint3 id : SV_DispatchThreadID)
{
    uint offset = id.x * 4u;
    uint value = g_src.Load(offset);
    g_dst.Store(offset, (value * 3u) ^ 0x5A5A5A5Au);
}

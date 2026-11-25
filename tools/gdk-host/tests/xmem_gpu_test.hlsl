// xmem_gpu_test.hlsl -- round-trip kernel for the XMem GPU layer test.
// Reads dwords from u0, applies a non-trivial transform, writes them to u1.
// Both are root UAV descriptors, so the test needs no descriptor heap.

RWByteAddressBuffer g_src : register(u0);
RWByteAddressBuffer g_dst : register(u1);

[numthreads(64, 1, 1)]
void CSMain(uint3 tid : SV_DispatchThreadID)
{
    uint i = tid.x;
    uint v = g_src.Load(i * 4u);
    uint w = (v * 3u) ^ 0x5A5A5A5Au;
    g_dst.Store(i * 4u, w);
}

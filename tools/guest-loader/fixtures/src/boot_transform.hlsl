// Authored compute shader for the guest-loader boot rehearsal.
//
// It is not game shader code.  It exercises the loader path, the hosted
// d3d12_xs root-signature forward and a real D3D12 compute submission on two
// GPU-visible XMem allocations.  The same transform is implemented on the CPU
// so the readback can be checked independently.
RWByteAddressBuffer g_src : register(u0);
RWByteAddressBuffer g_dst : register(u1);

[numthreads(64, 1, 1)]
void CSMain(uint3 id : SV_DispatchThreadID)
{
    uint offset = id.x * 4u;
    uint value = g_src.Load(offset);
    g_dst.Store(offset, (value * 3u) ^ 0x5A5A5A5Au);
}

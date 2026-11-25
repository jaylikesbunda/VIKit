// diag.hlsl -- diagnostic fallback compute shader.
//
// Used only when DEVICEX_FLAG_DIAG_FALLBACK_SHADER is set and the
// translated-DXIL cache misses.  It is clearly not the title's shader: it
// writes one sentinel dword per dispatch thread and nothing else.  A frame
// produced with it is counted as a diagnostic frame by the proxy and never as
// a rendered frame.  Self-authored; no external code.
RWBuffer<uint> gOut : register(u0);

[numthreads(1, 1, 1)]
void main(uint3 tid : SV_DispatchThreadID)
{
    gOut[tid.x] = 0xDEADBEEFu;
}

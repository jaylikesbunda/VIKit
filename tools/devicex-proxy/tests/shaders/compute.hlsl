RWBuffer<uint> gOut : register(u0);

[numthreads(64, 1, 1)]
void main(uint3 tid : SV_DispatchThreadID)
{
    gOut[tid.x] = tid.x * 3u + 7u;
}

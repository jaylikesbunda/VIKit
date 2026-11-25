// Headless D3D12 compute runner for translated shaders.
//   d3d12_run <shader.cso> <uav_reg> <space> <W> <H> <dx> <dy> <dz> <out.bin>
//             [--warp] [--srv REG SPACE] [--cbv REG SPACE]
//             [--pso-only [--pso-cache-roundtrip | --pso-cache-write PATH |
//                          --pso-cache-read PATH --pso-cache-adapter KEY]]
// --pso-only stops after CreateComputePipelineState: root signature and PSO
// creation are driver-checked, no resources are allocated and nothing is
// dispatched or written (except for the explicit cache write).
// --pso-cache-roundtrip requires --pso-only and passes the first PSO's cached
// blob into a second PSO creation on the same device in the same process.
// Creates an R32G32B32A32_FLOAT texture filled with the sentinel (0.25,0.5,0.75,1.0),
// binds it as a UAV at (reg, space), dispatches, reads it back and writes raw rows.
// With --srv it also creates a source texture with the deterministic pattern
// (R = 1.0 + y*W + x, G = 2.0 + x, B = 3.0 + y, A = 1.0) and binds it as an SRV.
// With --cbv it binds a 4096-byte constant buffer whose dword i is i + 1.
// Exit codes: 0 ok, 2 usage, 10 device, 11 root signature, 12 pipeline, 13 execution,
//              14 no/invalid strict proof (placeholder shader refused), 15 cached PSO failure.
#include <windows.h>
#include <d3d12.h>
#include <dxgi1_4.h>
#include <cstdio>
#include <cstdint>
#include <cstdlib>
#include <cstring>
#include <string>
#include <vector>

#define CHECK(expr, code, what) do { HRESULT hr_ = (expr); if (FAILED(hr_)) { \
    std::fprintf(stderr, "FAIL %s HRESULT=0x%08lx\n", what, (unsigned long)hr_); return code; } } while (0)

template <class T> struct Ptr { T* p = nullptr; ~Ptr() { if (p) p->Release(); }
    T* operator->() { return p; } T** pp() { return &p; } void** vpp() { return (void**)&p; } };

static constexpr size_t MAX_CACHE_BYTES = 16u * 1024u * 1024u;

static std::vector<char> read_file(const char* path, size_t max_size = SIZE_MAX) {
    std::vector<char> v; FILE* f = std::fopen(path, "rb"); if (!f) return v;
    long n = std::fseek(f, 0, SEEK_END) == 0 ? std::ftell(f) : -1;
    if (n > 0 && (size_t)n <= max_size && std::fseek(f, 0, SEEK_SET) == 0) {
        v.resize((size_t)n);
        if (std::fread(v.data(), 1, v.size(), f) != v.size() ||
            std::fgetc(f) != EOF || std::ferror(f)) v.clear();
    }
    if (std::fclose(f) != 0) v.clear();
    return v;
}

// IEEE single -> half bits (round-to-nearest-even); the d16 test uses values
// that are exact in f16, so no tolerance is involved.
static uint16_t f32_to_f16_bits(float f) {
    uint32_t x; std::memcpy(&x, &f, 4);
    uint32_t sign = (x >> 16) & 0x8000u, exp = (x >> 23) & 0xFFu, frac = x & 0x7FFFFFu;
    if (exp == 0xFF) return (uint16_t)(sign | 0x7C00u | (frac ? 0x200u : 0u));
    int e = (int)exp - 127 + 15;
    if (e >= 0x1F) return (uint16_t)(sign | 0x7C00u);
    if (e <= 0) {
        if (e < -10) return (uint16_t)sign;
        frac |= 0x800000u;
        int shift = 14 - e; uint32_t val = frac >> shift;
        uint32_t rem = frac & ((1u << shift) - 1u);
        if (rem > (1u << (shift - 1)) || (rem == (1u << (shift - 1)) && (val & 1u))) ++val;
        return (uint16_t)(sign | val);
    }
    uint32_t val = ((uint32_t)e << 10) | (frac >> 13);
    uint32_t rem = frac & 0x1FFFu;
    if (rem > 0x1000u || (rem == 0x1000u && (val & 1u))) ++val;
    return (uint16_t)(sign | (val & 0xFFFFu));
}

static D3D12_RESOURCE_DESC buffer_desc(UINT64 size) {
    D3D12_RESOURCE_DESC d{}; d.Dimension = D3D12_RESOURCE_DIMENSION_BUFFER; d.Width = size;
    d.Height = 1; d.DepthOrArraySize = 1; d.MipLevels = 1; d.SampleDesc.Count = 1;
    d.Layout = D3D12_TEXTURE_LAYOUT_ROW_MAJOR; return d;
}

int main(int argc, char** argv) {
    if (argc < 10) {
        std::fprintf(stderr, "usage: d3d12_run shader.cso reg space W H dx dy dz out.bin [--warp] [--srv REG SPACE] [--srv-1d]\n"
                             "       [--pso-only [--pso-cache-roundtrip | --pso-cache-write PATH | --pso-cache-read PATH --pso-cache-adapter KEY]]\n");
        return 2;
    }
    const char* cso = argv[1]; UINT reg = atoi(argv[2]), space = atoi(argv[3]);
    UINT W = atoi(argv[4]), H = atoi(argv[5]), dx = atoi(argv[6]), dy = atoi(argv[7]), dz = atoi(argv[8]);
    const char* out = argv[9];
    bool warp = false, hasSrv = false, hasCbv = false, hasBufUav = false, hasBufSrv = false;
    bool cbvFloat = false, hasSampler = false, psoOnly = false, psoCacheRoundtrip = false;
    bool allowTrig = false, srv1d = false;
    const char *cacheWrite = nullptr, *cacheRead = nullptr, *cacheAdapter = nullptr;
    UINT srvReg = 0, srvSpace = 0, cbvReg = 0, cbvSpace = 0, buvReg = 0, buvSpace = 0;
    UINT smpReg = 0, smpSpace = 0, smpFilter = 0;
    float smpMinLod = 0.0f, smpMaxLod = 3.402823466e+38f, smpBias = 0.0f;
    std::string proofPath, cbvFile, texFmt = "float";
    for (int i = 10; i < argc; ++i) {
        if (!std::strcmp(argv[i], "--warp")) warp = true;
        else if (!std::strcmp(argv[i], "--srv-1d")) srv1d = true;
        else if (!std::strcmp(argv[i], "--cbv-float")) cbvFloat = true;
        else if (!std::strcmp(argv[i], "--proof") && i + 1 < argc) {
            proofPath = argv[++i];
        } else if (!std::strcmp(argv[i], "--srv") && i + 2 < argc) {
            srvReg = atoi(argv[++i]); srvSpace = atoi(argv[++i]); hasSrv = true;
        } else if (!std::strcmp(argv[i], "--bufsrv") && i + 2 < argc) {
            // Buffer SRV uses the same register slot as --srv for this runner.
            srvReg = atoi(argv[++i]); srvSpace = atoi(argv[++i]); hasSrv = true; hasBufSrv = true;
        } else if (!std::strcmp(argv[i], "--bufuav") && i + 2 < argc) {
            buvReg = atoi(argv[++i]); buvSpace = atoi(argv[++i]); hasBufUav = true;
        } else if (!std::strcmp(argv[i], "--cbv") && i + 2 < argc) {
            cbvReg = atoi(argv[++i]); cbvSpace = atoi(argv[++i]); hasCbv = true;
        } else if (!std::strcmp(argv[i], "--cbv-file") && i + 1 < argc) {
            cbvFile = argv[++i];
        } else if (!std::strcmp(argv[i], "--tex-format") && i + 1 < argc) {
            texFmt = argv[++i];
        } else if (!std::strcmp(argv[i], "--sampler") && i + 6 < argc) {
            smpReg = atoi(argv[++i]); smpSpace = atoi(argv[++i]);
            smpFilter = (UINT)strtol(argv[++i], nullptr, 0);
            smpMinLod = (float)atof(argv[++i]);
            smpMaxLod = (float)atof(argv[++i]); smpBias = (float)atof(argv[++i]);
            hasSampler = true;
        } else if (!std::strcmp(argv[i], "--pso-only")) psoOnly = true;
        else if (!std::strcmp(argv[i], "--allow-approx-trig")) allowTrig = true;
        else if (!std::strcmp(argv[i], "--pso-cache-roundtrip")) psoCacheRoundtrip = true;
        else if (!std::strcmp(argv[i], "--pso-cache-write") && i + 1 < argc) cacheWrite = argv[++i];
        else if (!std::strcmp(argv[i], "--pso-cache-read") && i + 1 < argc) cacheRead = argv[++i];
        else if (!std::strcmp(argv[i], "--pso-cache-adapter") && i + 1 < argc) cacheAdapter = argv[++i];
        else { std::fprintf(stderr, "unknown argument %s\n", argv[i]); return 2; }
    }
    if (srv1d && (!hasSrv || hasBufSrv)) {
        std::fprintf(stderr, "usage: --srv-1d requires a texture --srv\n");
        return 2;
    }
    if ((int)psoCacheRoundtrip + (cacheWrite != nullptr) + (cacheRead != nullptr) > 1) {
        std::fprintf(stderr, "usage: PSO cache modes are mutually exclusive\n");
        return 2;
    }
    if (psoCacheRoundtrip && !psoOnly) {
        std::fprintf(stderr, "usage: --pso-cache-roundtrip requires --pso-only\n");
        return 2;
    }
    if ((cacheWrite || cacheRead) && !psoOnly) {
        std::fprintf(stderr, "usage: PSO cache file modes require --pso-only\n");
        return 2;
    }
    if ((cacheRead && (!cacheAdapter || !*cacheAdapter)) || (!cacheRead && cacheAdapter)) {
        std::fprintf(stderr, "usage: --pso-cache-adapter KEY is required with --pso-cache-read and invalid otherwise\n");
        return 2;
    }
    if (hasBufUav) { reg = buvReg; space = buvSpace; }
    // A translated shader must carry a strict-gate proof.  Placeholder
    // ("LENIENT UNVERIFIED") skeletons have mode=placeholder and are refused
    // here even if someone compiled them by mistake.
    if (proofPath.empty()) {
        std::fprintf(stderr, "REFUSED: no --proof <translation.json>; placeholder shaders are not runnable\n");
        return 14;
    }
    std::vector<char> proof = read_file(proofPath.c_str());
    if (proof.empty()) {
        std::fprintf(stderr, "REFUSED: cannot read strict proof %s\n", proofPath.c_str());
        return 14;
    }
    std::string ptext(proof.begin(), proof.end());
    const bool strictProof = ptext.find("\"gate\": \"strict-v1\"") != std::string::npos &&
                             ptext.find("\"mode\": \"strict\"") != std::string::npos;
    const bool trigProof = ptext.find("\"gate\": \"experimental-trig-v1\"") != std::string::npos &&
                           ptext.find("\"mode\": \"experimental-trig\"") != std::string::npos;
    if (ptext.find("LENIENT") != std::string::npos ||
        ptext.find("PERMISSIVE") != std::string::npos ||
        ptext.find("\"gate\": \"permissive-v1\"") != std::string::npos ||
        strictProof == trigProof) {
        std::fprintf(stderr, "REFUSED: %s is not a recognized proof\n", proofPath.c_str());
        return 14;
    }
    if (trigProof) {
        if (!allowTrig) {
            std::fprintf(stderr, "REFUSED: %s is an experimental-trig proof; pass --allow-approx-trig\n",
                         proofPath.c_str());
            return 14;
        }
        if (cacheWrite || cacheRead || psoCacheRoundtrip) {
            std::fprintf(stderr, "REFUSED: experimental-trig proof cannot combine with PSO cache modes\n");
            return 14;
        }
        std::printf("proof: experimental-trig-v1 accepted (not strict)\n");
    } else {
        std::printf("proof: strict-v1 ok\n");
    }
    std::vector<char> bytecode = read_file(cso);
    if (bytecode.empty()) { std::fprintf(stderr, "FAIL cannot read %s\n", cso); return 2; }

    Ptr<IDXGIFactory4> factory; CHECK(CreateDXGIFactory1(__uuidof(IDXGIFactory4), factory.vpp()), 10, "CreateDXGIFactory1");
    Ptr<IDXGIAdapter1> adapter;
    if (warp) CHECK(factory->EnumWarpAdapter(__uuidof(IDXGIAdapter1), adapter.vpp()), 10, "EnumWarpAdapter");
    else CHECK(factory->EnumAdapters1(0, adapter.pp()), 10, "EnumAdapters1");
    DXGI_ADAPTER_DESC1 ad{}; CHECK(adapter->GetDesc1(&ad), 10, "GetDesc1");
    std::printf("adapter: %ls\n", ad.Description);
    char adapter_key[32];
    std::snprintf(adapter_key, sizeof(adapter_key), "%08lx:%08lx",
                  (unsigned long)(uint32_t)ad.AdapterLuid.HighPart, (unsigned long)ad.AdapterLuid.LowPart);
    std::printf("adapter-key: %s\n", adapter_key);
    if (cacheRead && std::strcmp(cacheAdapter, adapter_key) != 0) {
        std::fprintf(stderr, "REFUSED: cached PSO adapter key mismatch\n");
        return 15;
    }
    Ptr<ID3D12Device> dev; CHECK(D3D12CreateDevice(adapter.p, D3D_FEATURE_LEVEL_11_0, __uuidof(ID3D12Device), dev.vpp()), 10, "D3D12CreateDevice");

    // Root signature: one descriptor table per optional SRV/CBV/sampler, then the UAV.
    D3D12_DESCRIPTOR_RANGE ranges[4] = {};
    D3D12_ROOT_PARAMETER params[4] = {};
    UINT nparams = 0;
    if (hasSrv) {
        ranges[nparams] = {D3D12_DESCRIPTOR_RANGE_TYPE_SRV, 1, srvReg, srvSpace, 0};
        params[nparams].ParameterType = D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE;
        params[nparams].DescriptorTable = {1, &ranges[nparams]};
        params[nparams].ShaderVisibility = D3D12_SHADER_VISIBILITY_ALL;
        ++nparams;
    }
    if (hasCbv) {
        ranges[nparams] = {D3D12_DESCRIPTOR_RANGE_TYPE_CBV, 1, cbvReg, cbvSpace, 0};
        params[nparams].ParameterType = D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE;
        params[nparams].DescriptorTable = {1, &ranges[nparams]};
        params[nparams].ShaderVisibility = D3D12_SHADER_VISIBILITY_ALL;
        ++nparams;
    }
    if (hasSampler) {
        ranges[nparams] = {D3D12_DESCRIPTOR_RANGE_TYPE_SAMPLER, 1, smpReg, smpSpace, 0};
        params[nparams].ParameterType = D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE;
        params[nparams].DescriptorTable = {1, &ranges[nparams]};
        params[nparams].ShaderVisibility = D3D12_SHADER_VISIBILITY_ALL;
        ++nparams;
    }
    ranges[nparams] = {D3D12_DESCRIPTOR_RANGE_TYPE_UAV, 1, reg, space, 0};
    params[nparams].ParameterType = D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE;
    params[nparams].DescriptorTable = {1, &ranges[nparams]};
    params[nparams].ShaderVisibility = D3D12_SHADER_VISIBILITY_ALL;
    ++nparams;
    D3D12_ROOT_SIGNATURE_DESC rsd{nparams, params, 0, nullptr, D3D12_ROOT_SIGNATURE_FLAG_NONE};
    Ptr<ID3DBlob> rsblob, rserr;
    CHECK(D3D12SerializeRootSignature(&rsd, D3D_ROOT_SIGNATURE_VERSION_1, rsblob.pp(), rserr.pp()), 11, "SerializeRootSignature");
    Ptr<ID3D12RootSignature> rs;
    CHECK(dev->CreateRootSignature(0, rsblob->GetBufferPointer(), rsblob->GetBufferSize(), __uuidof(ID3D12RootSignature), rs.vpp()), 11, "CreateRootSignature");

    D3D12_COMPUTE_PIPELINE_STATE_DESC pd{}; pd.pRootSignature = rs.p; pd.CS = {bytecode.data(), bytecode.size()};
    Ptr<ID3D12PipelineState> pso;
    if (cacheRead) {
        const auto cached = read_file(cacheRead, MAX_CACHE_BYTES);
        if (cached.empty()) {
            std::fprintf(stderr, "REFUSED: cannot read nonempty cached PSO (max 16 MiB): %s\n", cacheRead);
            return 15;
        }
        pd.CachedPSO = {cached.data(), cached.size()};
        CHECK(dev->CreateComputePipelineState(&pd, __uuidof(ID3D12PipelineState), pso.vpp()), 15, "CreateComputePipelineState(cached)");
        std::printf("PSO CACHE READ bytes=%zu\n", cached.size());
    } else {
        CHECK(dev->CreateComputePipelineState(&pd, __uuidof(ID3D12PipelineState), pso.vpp()), 12, "CreateComputePipelineState");
    }
    if (psoOnly) {
        if (psoCacheRoundtrip || cacheWrite) {
            Ptr<ID3DBlob> cached;
            CHECK(pso->GetCachedBlob(cached.pp()), 15, "GetCachedBlob");
            if (!cached.p || !cached->GetBufferPointer() || !cached->GetBufferSize()) {
                std::fprintf(stderr, "FAIL empty cached PSO\n");
                return 15;
            }
            if (cacheWrite) {
                const size_t bytes = cached->GetBufferSize();
                if (bytes > MAX_CACHE_BYTES) {
                    std::fprintf(stderr, "FAIL cached PSO exceeds 16 MiB\n");
                    return 15;
                }
                FILE* file = std::fopen(cacheWrite, "wbx");
                if (!file) {
                    std::fprintf(stderr, "FAIL cannot exclusively create cached PSO: %s\n", cacheWrite);
                    return 15;
                }
                const size_t written = std::fwrite(cached->GetBufferPointer(), 1, bytes, file);
                const int closed = std::fclose(file);
                if (written != bytes || closed != 0) {
                    std::fprintf(stderr, "FAIL cannot write cached PSO: %s\n", cacheWrite);
                    return 15;
                }
                std::printf("PSO CACHE WRITE bytes=%zu\n", bytes);
            } else {
                pd.CachedPSO = {cached->GetBufferPointer(), cached->GetBufferSize()};
                Ptr<ID3D12PipelineState> reused;
                CHECK(dev->CreateComputePipelineState(&pd, __uuidof(ID3D12PipelineState), reused.vpp()), 15, "CreateComputePipelineState(cached)");
                std::printf("PSO CACHE OK bytes=%zu\n", cached->GetBufferSize());
            }
        }
        std::printf("PSO OK (no dispatch)\n");
        return 0;
    }

    // Texture + upload (sentinel) + readback.  --tex-format picks the numeric
    // class of both texture views: float (default), uint or sint.
    DXGI_FORMAT fmt = DXGI_FORMAT_R32G32B32A32_FLOAT;
    if (texFmt == "uint") fmt = DXGI_FORMAT_R32G32B32A32_UINT;
    else if (texFmt == "sint") fmt = DXGI_FORMAT_R32G32B32A32_SINT;
    else if (texFmt == "half") fmt = DXGI_FORMAT_R16G16B16A16_FLOAT;
    else if (texFmt != "float") { std::fprintf(stderr, "unknown --tex-format %s\n", texFmt.c_str()); return 2; }
    const UINT texel = (fmt == DXGI_FORMAT_R16G16B16A16_FLOAT) ? 8u : 16u;
    D3D12_RESOURCE_DESC td{}; td.Dimension = D3D12_RESOURCE_DIMENSION_TEXTURE2D; td.Width = W; td.Height = H;
    td.DepthOrArraySize = 1; td.MipLevels = 1; td.Format = fmt; td.SampleDesc.Count = 1;
    td.Flags = D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS;
    D3D12_HEAP_PROPERTIES hdef{D3D12_HEAP_TYPE_DEFAULT}, hup{D3D12_HEAP_TYPE_UPLOAD}, hrb{D3D12_HEAP_TYPE_READBACK};
    Ptr<ID3D12Resource> tex, up, rb, src, sup, cbuf, buav, bsrc, bup, brb;
    const UINT64 BUF_BYTES = 4096;
    CHECK(dev->CreateCommittedResource(&hdef, D3D12_HEAP_FLAG_NONE, &td, D3D12_RESOURCE_STATE_COPY_DEST, nullptr, __uuidof(ID3D12Resource), tex.vpp()), 13, "Create texture");
    D3D12_PLACED_SUBRESOURCE_FOOTPRINT fp{}; UINT64 total = 0;
    dev->GetCopyableFootprints(&td, 0, 1, 0, &fp, nullptr, nullptr, &total);
    D3D12_PLACED_SUBRESOURCE_FOOTPRINT srcFp = fp;
    D3D12_RESOURCE_DESC bd = buffer_desc(total);
    CHECK(dev->CreateCommittedResource(&hup, D3D12_HEAP_FLAG_NONE, &bd, D3D12_RESOURCE_STATE_GENERIC_READ, nullptr, __uuidof(ID3D12Resource), up.vpp()), 13, "Create upload");
    CHECK(dev->CreateCommittedResource(&hrb, D3D12_HEAP_FLAG_NONE, &bd, D3D12_RESOURCE_STATE_COPY_DEST, nullptr, __uuidof(ID3D12Resource), rb.vpp()), 13, "Create readback");
    {
        uint8_t* m = nullptr; CHECK(up->Map(0, nullptr, (void**)&m), 13, "Map upload");
        const float s[4] = {0.25f, 0.5f, 0.75f, 1.0f};
        for (UINT y = 0; y < H; ++y) for (UINT x = 0; x < W; ++x) std::memcpy(m + y * fp.Footprint.RowPitch + x * texel, s, texel);
        up->Unmap(0, nullptr);
    }
    if (hasSrv) {
        D3D12_RESOURCE_DESC sdesc = td; sdesc.Flags = D3D12_RESOURCE_FLAG_NONE;
        if (srv1d) { sdesc.Dimension = D3D12_RESOURCE_DIMENSION_TEXTURE1D; sdesc.Height = 1; }
        UINT64 srcTotal = 0;
        dev->GetCopyableFootprints(&sdesc, 0, 1, 0, &srcFp, nullptr, nullptr, &srcTotal);
        D3D12_RESOURCE_DESC srcBd = buffer_desc(srcTotal);
        CHECK(dev->CreateCommittedResource(&hdef, D3D12_HEAP_FLAG_NONE, &sdesc, D3D12_RESOURCE_STATE_COPY_DEST, nullptr, __uuidof(ID3D12Resource), src.vpp()), 13, "Create source texture");
        CHECK(dev->CreateCommittedResource(&hup, D3D12_HEAP_FLAG_NONE, &srcBd, D3D12_RESOURCE_STATE_GENERIC_READ, nullptr, __uuidof(ID3D12Resource), sup.vpp()), 13, "Create source upload");
        uint8_t* m = nullptr; CHECK(sup->Map(0, nullptr, (void**)&m), 13, "Map source upload");
        for (UINT y = 0; y < (srv1d ? 1u : H); ++y) for (UINT x = 0; x < W; ++x) {
            uint32_t v[4];
            if (fmt == DXGI_FORMAT_R32G32B32A32_UINT) {
                v[0] = 100u + y * W + x; v[1] = 200u + x; v[2] = 300u + y; v[3] = 1u;
            } else if (fmt == DXGI_FORMAT_R32G32B32A32_SINT) {
                v[0] = (uint32_t)(-(int)(100u + y * W + x)); v[1] = (uint32_t)(-(int)(200u + x));
                v[2] = (uint32_t)(-(int)(300u + y)); v[3] = 1u;
            } else if (fmt == DXGI_FORMAT_R16G16B16A16_FLOAT) {
                uint16_t h[4] = {f32_to_f16_bits((float)(1 + y * W + x)),
                                 f32_to_f16_bits((float)(2 + x)),
                                 f32_to_f16_bits((float)(3 + y)),
                                 f32_to_f16_bits(1.0f)};
                std::memcpy(m + y * srcFp.Footprint.RowPitch + x * texel, h, texel);
                continue;
            } else {
                v[0] = 0x3F800000u + y * W + x; v[1] = 0x40000000u + x;
                v[2] = 0x40400000u + y; v[3] = 0x3F800000u;
            }
            std::memcpy(m + y * srcFp.Footprint.RowPitch + x * texel, v, texel);
        }
        sup->Unmap(0, nullptr);
    }
    if (hasCbv) {
        D3D12_RESOURCE_DESC cbd = buffer_desc(4096);
        CHECK(dev->CreateCommittedResource(&hup, D3D12_HEAP_FLAG_NONE, &cbd,
              D3D12_RESOURCE_STATE_GENERIC_READ, nullptr, __uuidof(ID3D12Resource), cbuf.vpp()),
              13, "Create CBV buffer");
        uint8_t* m = nullptr; CHECK(cbuf->Map(0, nullptr, (void**)&m), 13, "Map CBV buffer");
        if (!cbvFile.empty()) {
            std::vector<char> blob = read_file(cbvFile.c_str());
            if (blob.size() != 4096) {
                std::fprintf(stderr, "FAIL --cbv-file %s is %zu bytes, expected 4096\n",
                             cbvFile.c_str(), blob.size());
                return 13;
            }
            std::memcpy(m, blob.data(), 4096);
        } else {
            for (UINT i = 0; i < 1024; ++i) {
                uint32_t v = cbvFloat ? (0x3F800000u + i) : (i + 1);
                std::memcpy(m + 4 * i, &v, 4);
            }
        }
        cbuf->Unmap(0, nullptr);
    }
    if (hasBufUav || hasBufSrv) {
        D3D12_RESOURCE_DESC ubd = buffer_desc(BUF_BYTES);
        auto fill_upload = [&](Ptr<ID3D12Resource>& upl) {
            uint8_t* m = nullptr;
            if (FAILED(upl->Map(0, nullptr, (void**)&m))) return;
            for (UINT i = 0; i < BUF_BYTES / 4; ++i) {
                uint32_t v = i + 1;
                std::memcpy(m + 4 * i, &v, 4);
            }
            upl->Unmap(0, nullptr);
        };
        if (hasBufUav) {
            D3D12_RESOURCE_DESC d = ubd;
            d.Flags = D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS;
            CHECK(dev->CreateCommittedResource(&hdef, D3D12_HEAP_FLAG_NONE, &d,
                  D3D12_RESOURCE_STATE_COPY_DEST, nullptr, __uuidof(ID3D12Resource), buav.vpp()),
                  13, "Create buffer UAV");
            D3D12_RESOURCE_DESC ud = buffer_desc(BUF_BYTES);
            CHECK(dev->CreateCommittedResource(&hup, D3D12_HEAP_FLAG_NONE, &ud,
                  D3D12_RESOURCE_STATE_GENERIC_READ, nullptr, __uuidof(ID3D12Resource), bup.vpp()),
                  13, "Create buffer upload");
            fill_upload(bup);
            D3D12_RESOURCE_DESC rd = buffer_desc(BUF_BYTES);
            CHECK(dev->CreateCommittedResource(&hrb, D3D12_HEAP_FLAG_NONE, &rd,
                  D3D12_RESOURCE_STATE_COPY_DEST, nullptr, __uuidof(ID3D12Resource), brb.vpp()),
                  13, "Create buffer readback");
        }
        if (hasBufSrv) {
            D3D12_RESOURCE_DESC d = ubd;
            CHECK(dev->CreateCommittedResource(&hdef, D3D12_HEAP_FLAG_NONE, &d,
                  D3D12_RESOURCE_STATE_COPY_DEST, nullptr, __uuidof(ID3D12Resource), bsrc.vpp()),
                  13, "Create buffer SRV");
            D3D12_RESOURCE_DESC ud = buffer_desc(BUF_BYTES);
            CHECK(dev->CreateCommittedResource(&hup, D3D12_HEAP_FLAG_NONE, &ud,
                  D3D12_RESOURCE_STATE_GENERIC_READ, nullptr, __uuidof(ID3D12Resource), bup.vpp()),
                  13, "Create buffer upload");
            fill_upload(bup);
        }
    }
    UINT ndesc = 1u + (hasSrv ? 1u : 0u) + (hasCbv ? 1u : 0u);
    D3D12_DESCRIPTOR_HEAP_DESC hd{D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV, ndesc,
                                  D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE, 0};
    Ptr<ID3D12DescriptorHeap> heap; CHECK(dev->CreateDescriptorHeap(&hd, __uuidof(ID3D12DescriptorHeap), heap.vpp()), 13, "CreateDescriptorHeap");
    UINT inc = dev->GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV);
    Ptr<ID3D12DescriptorHeap> sampHeap;
    if (hasSampler) {
        D3D12_DESCRIPTOR_HEAP_DESC shd{D3D12_DESCRIPTOR_HEAP_TYPE_SAMPLER, 1,
                                       D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE, 0};
        CHECK(dev->CreateDescriptorHeap(&shd, __uuidof(ID3D12DescriptorHeap), sampHeap.vpp()),
              13, "Create sampler heap");
        D3D12_SAMPLER_DESC sd{};
        sd.Filter = (D3D12_FILTER)smpFilter;
        sd.AddressU = sd.AddressV = sd.AddressW = D3D12_TEXTURE_ADDRESS_MODE_CLAMP;
        sd.MipLODBias = smpBias;
        sd.MaxAnisotropy = 1;
        sd.ComparisonFunc = D3D12_COMPARISON_FUNC_NEVER;
        sd.BorderColor[0] = sd.BorderColor[1] = sd.BorderColor[2] = sd.BorderColor[3] = 0.0f;
        sd.MinLOD = smpMinLod;
        sd.MaxLOD = smpMaxLod;
        dev->CreateSampler(&sd, sampHeap->GetCPUDescriptorHandleForHeapStart());
        std::printf("sampler: s%u space%u filter=0x%x clamp min_lod=%.6f max_lod=%.6f bias=%.6f\n",
                    smpReg, smpSpace, smpFilter, smpMinLod, smpMaxLod, smpBias);
    }
    D3D12_CPU_DESCRIPTOR_HANDLE h = heap->GetCPUDescriptorHandleForHeapStart();
    if (hasSrv) {
        if (hasBufSrv) {
            D3D12_SHADER_RESOURCE_VIEW_DESC sd{};
            sd.Format = DXGI_FORMAT_R32_UINT;
            sd.ViewDimension = D3D12_SRV_DIMENSION_BUFFER;
            sd.Shader4ComponentMapping = D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING;
            sd.Buffer.NumElements = BUF_BYTES / 4;
            dev->CreateShaderResourceView(bsrc.p, &sd, h);
        } else {
            // Default SRV desc infers the resource format.
            dev->CreateShaderResourceView(src.p, nullptr, h);
        }
        h.ptr += inc;
    }
    if (hasCbv) {
        D3D12_CONSTANT_BUFFER_VIEW_DESC cbv{};
        cbv.BufferLocation = cbuf->GetGPUVirtualAddress();
        cbv.SizeInBytes = 4096;
        dev->CreateConstantBufferView(&cbv, h);
        h.ptr += inc;
    }
    if (hasBufUav) {
        D3D12_UNORDERED_ACCESS_VIEW_DESC uav{};
        uav.Format = DXGI_FORMAT_R32_UINT;
        uav.ViewDimension = D3D12_UAV_DIMENSION_BUFFER;
        uav.Buffer.NumElements = BUF_BYTES / 4;
        dev->CreateUnorderedAccessView(buav.p, nullptr, &uav, h);
    } else {
        D3D12_UNORDERED_ACCESS_VIEW_DESC uav{}; uav.Format = fmt; uav.ViewDimension = D3D12_UAV_DIMENSION_TEXTURE2D;
        dev->CreateUnorderedAccessView(tex.p, nullptr, &uav, h);
    }

    Ptr<ID3D12CommandAllocator> alloc; Ptr<ID3D12GraphicsCommandList> cl; Ptr<ID3D12CommandQueue> q; Ptr<ID3D12Fence> fence;
    D3D12_COMMAND_QUEUE_DESC qd{D3D12_COMMAND_LIST_TYPE_DIRECT};
    CHECK(dev->CreateCommandQueue(&qd, __uuidof(ID3D12CommandQueue), q.vpp()), 13, "CreateCommandQueue");
    CHECK(dev->CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT, __uuidof(ID3D12CommandAllocator), alloc.vpp()), 13, "CreateCommandAllocator");
    CHECK(dev->CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, alloc.p, pso.p, __uuidof(ID3D12GraphicsCommandList), cl.vpp()), 13, "CreateCommandList");
    CHECK(dev->CreateFence(0, D3D12_FENCE_FLAG_NONE, __uuidof(ID3D12Fence), fence.vpp()), 13, "CreateFence");

    D3D12_TEXTURE_COPY_LOCATION tdst{tex.p, D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX}; tdst.SubresourceIndex = 0;
    D3D12_TEXTURE_COPY_LOCATION usrc{up.p, D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT}; usrc.PlacedFootprint = fp;
    cl->CopyTextureRegion(&tdst, 0, 0, 0, &usrc, nullptr);
    if (hasBufUav || hasBufSrv) {
        if (hasBufUav) cl->CopyBufferRegion(buav.p, 0, bup.p, 0, BUF_BYTES);
        if (hasBufSrv) cl->CopyBufferRegion(bsrc.p, 0, bup.p, 0, BUF_BYTES);
        if (hasBufSrv) {
            D3D12_RESOURCE_BARRIER sb{}; sb.Type = D3D12_RESOURCE_BARRIER_TYPE_TRANSITION;
            sb.Transition.pResource = bsrc.p;
            sb.Transition.Subresource = D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES;
            sb.Transition.StateBefore = D3D12_RESOURCE_STATE_COPY_DEST;
            sb.Transition.StateAfter = D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE;
            cl->ResourceBarrier(1, &sb);
        }
        if (hasBufUav) {
            D3D12_RESOURCE_BARRIER bb{}; bb.Type = D3D12_RESOURCE_BARRIER_TYPE_TRANSITION;
            bb.Transition.pResource = buav.p;
            bb.Transition.Subresource = D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES;
            bb.Transition.StateBefore = D3D12_RESOURCE_STATE_COPY_DEST;
            bb.Transition.StateAfter = D3D12_RESOURCE_STATE_UNORDERED_ACCESS;
            cl->ResourceBarrier(1, &bb);
        }
    }
    if (hasSrv) {
        D3D12_TEXTURE_COPY_LOCATION sdst{src.p, D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX};
        sdst.SubresourceIndex = 0;
        D3D12_TEXTURE_COPY_LOCATION ssrc{sup.p, D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT};
        ssrc.PlacedFootprint = srcFp;
        cl->CopyTextureRegion(&sdst, 0, 0, 0, &ssrc, nullptr);
        D3D12_RESOURCE_BARRIER sb{}; sb.Type = D3D12_RESOURCE_BARRIER_TYPE_TRANSITION;
        sb.Transition.pResource = src.p;
        sb.Transition.Subresource = D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES;
        sb.Transition.StateBefore = D3D12_RESOURCE_STATE_COPY_DEST;
        sb.Transition.StateAfter = D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE;
        cl->ResourceBarrier(1, &sb);
    }
    D3D12_RESOURCE_BARRIER b{}; b.Type = D3D12_RESOURCE_BARRIER_TYPE_TRANSITION; b.Transition.pResource = tex.p;
    b.Transition.Subresource = D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES;
    b.Transition.StateBefore = D3D12_RESOURCE_STATE_COPY_DEST; b.Transition.StateAfter = D3D12_RESOURCE_STATE_UNORDERED_ACCESS;
    cl->ResourceBarrier(1, &b);
    ID3D12DescriptorHeap* heaps[2] = {heap.p, nullptr};
    UINT nheaps = 1;
    if (hasSampler) heaps[nheaps++] = sampHeap.p;
    cl->SetDescriptorHeaps(nheaps, heaps);
    cl->SetComputeRootSignature(rs.p);
    D3D12_GPU_DESCRIPTOR_HANDLE g = heap->GetGPUDescriptorHandleForHeapStart();
    UINT gout = dev->GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV);
    UINT p = 0;
    if (hasSrv) { cl->SetComputeRootDescriptorTable(p++, g); g.ptr += gout; }
    if (hasCbv) { cl->SetComputeRootDescriptorTable(p++, g); g.ptr += gout; }
    if (hasSampler) {
        cl->SetComputeRootDescriptorTable(p++, sampHeap->GetGPUDescriptorHandleForHeapStart());
    }
    cl->SetComputeRootDescriptorTable(p++, g);   // UAV
    cl->Dispatch(dx, dy, dz);
    if (hasBufUav) {
        D3D12_RESOURCE_BARRIER bb{}; bb.Type = D3D12_RESOURCE_BARRIER_TYPE_TRANSITION;
        bb.Transition.pResource = buav.p;
        bb.Transition.Subresource = D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES;
        bb.Transition.StateBefore = D3D12_RESOURCE_STATE_UNORDERED_ACCESS;
        bb.Transition.StateAfter = D3D12_RESOURCE_STATE_COPY_SOURCE;
        cl->ResourceBarrier(1, &bb);
        cl->CopyBufferRegion(brb.p, 0, buav.p, 0, BUF_BYTES);
    }
    b.Transition.StateBefore = D3D12_RESOURCE_STATE_UNORDERED_ACCESS; b.Transition.StateAfter = D3D12_RESOURCE_STATE_COPY_SOURCE;
    cl->ResourceBarrier(1, &b);
    D3D12_TEXTURE_COPY_LOCATION rdst{rb.p, D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT}; rdst.PlacedFootprint = fp;
    cl->CopyTextureRegion(&rdst, 0, 0, 0, &tdst, nullptr);
    CHECK(cl->Close(), 13, "Close");
    ID3D12CommandList* lists[] = {cl.p}; q->ExecuteCommandLists(1, lists);
    CHECK(q->Signal(fence.p, 1), 13, "Signal");
    HANDLE ev = CreateEventW(nullptr, FALSE, FALSE, nullptr);
    fence->SetEventOnCompletion(1, ev);
    if (WaitForSingleObject(ev, 10000) != WAIT_OBJECT_0) { std::fprintf(stderr, "FAIL GPU timeout\n"); return 13; }
    CloseHandle(ev);
    CHECK(dev->GetDeviceRemovedReason(), 13, "device removed");

    uint8_t* m = nullptr; D3D12_RANGE rr{0, (SIZE_T)total};
    if (hasBufUav) {
        D3D12_RANGE br{0, (SIZE_T)BUF_BYTES};
        CHECK(brb->Map(0, &br, (void**)&m), 13, "Map buffer readback");
        FILE* f = std::fopen(out, "wb");
        if (!f) { std::fprintf(stderr, "FAIL cannot write %s\n", out); return 13; }
        std::fwrite(m, 1, (size_t)BUF_BYTES, f);
        std::fclose(f);
        D3D12_RANGE none{0, 0}; brb->Unmap(0, &none);
        std::printf("ok: buffer %llu dispatch %u,%u,%u u%u space%u -> %s\n",
                    (unsigned long long)BUF_BYTES, dx, dy, dz, reg, space, out);
        return 0;
    }
    CHECK(rb->Map(0, &rr, (void**)&m), 13, "Map readback");
    FILE* f = std::fopen(out, "wb");
    if (!f) { std::fprintf(stderr, "FAIL cannot write %s\n", out); return 13; }
    for (UINT y = 0; y < H; ++y) std::fwrite(m + y * fp.Footprint.RowPitch, texel, W, f);
    std::fclose(f); D3D12_RANGE none{0, 0}; rb->Unmap(0, &none);
    std::printf("ok: %ux%u dispatch %u,%u,%u u%u space%u -> %s\n", W, H, dx, dy, dz, reg, space, out);
    return 0;
}

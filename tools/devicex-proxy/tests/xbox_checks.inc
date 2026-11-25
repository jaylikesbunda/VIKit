/* xbox_checks.inc -- Xbox-shape translation tests (included by
 * test_devicex_proxy.cpp; shares its helpers).
 *
 * Every translated slot is compared against the raw PC device:
 *   - +0x1F0 Xbox compute-PSO shape  vs raw CreateComputePipelineState
 *     (and the PSO dispatches: readback i*3+7, bit-identical to direct);
 *   - +0x260 Xbox committed shape    vs raw CreateCommittedResource with the
 *     PC layout (GetDesc equal; authored texture upload/readback identical);
 *   - descriptor-heap slots 9/10 RAX vs the PC entry called with a hidden
 *     return pointer on the same heap;
 *   - footprints / root-signature / LUID / unknown slots.
 * Mutation tests: wrong argument count, NULL riid, unknown flags, extension
 * fields, non-DXIL bytecode -> refusal.  The D3D12 debug layer is on; errors
 * logged during the translated calls are counted and must be zero.
 */

typedef HRESULT (STDMETHODCALLTYPE* Slot1F0Fn)(void*, const void*, const void*, const void*,
                                              const GUID*, void**);
typedef HRESULT (STDMETHODCALLTYPE* Slot260XboxFn)(void*, const void*, UINT64, const void*,
                                                   UINT64, const void*, const GUID*, void**);
typedef HRESULT (STDMETHODCALLTYPE* Slot260PcFn)(void*, const void*, UINT64, const void*,
                                                 UINT64, const void*, const void*, UINT64,
                                                 const void*, const GUID*, void**);
typedef HRESULT (STDMETHODCALLTYPE* Slot260SixFn)(void*, const void*, UINT64, const void*,
                                                  UINT64, const void*, void**);
typedef UINT64 (STDMETHODCALLTYPE* HeapStartRaxFn)(void*, UINT64*);
typedef void* (STDMETHODCALLTYPE* HeapStartPcFn)(void*, UINT64*);
typedef HRESULT (STDMETHODCALLTYPE* AnySlotFn)(void*, void*, void*, void*);
/* Xbox command-list slots that differ from the PC order (SPEC section 5.2). */
typedef void (STDMETHODCALLTYPE* XboxSetHeapsFn)(void*, UINT,
                                                 ID3D12DescriptorHeap* const*);
typedef void (STDMETHODCALLTYPE* XboxRootSigFn)(void*, void*);
typedef void (STDMETHODCALLTYPE* XboxRootTableFn)(void*, UINT,
                                                  D3D12_GPU_DESCRIPTOR_HANDLE);

static const GUID kIID_ID3D12StateObject =
    DEVICEX_GUID(47016943,fca8,4594,93,ea,af,25,8b,55,34,6d);

/* Xbox texture desc: PC D3D12_RESOURCE_DESC (0x38) + the observed extension
 * fields at +0x34 (dword) and +0x38 (qword). */
struct XboxDesc {
    D3D12_RESOURCE_DESC desc;   /* 0x38 bytes, padding at 0x34 */
    uint64_t ext38;
};

static void set_ext34(XboxDesc& x, uint32_t value)
{
    std::memcpy((unsigned char*)&x.desc + 0x34, &value, 4);
}

static UINT info_errors(ID3D12Device* device)
{
    ID3D12InfoQueue* queue = nullptr;
    UINT errors = 0;
    if (FAILED(device->QueryInterface(kIID_ID3D12InfoQueue, (void**)&queue)) || !queue) return 0;
    UINT64 count = queue->GetNumStoredMessages();
    for (UINT64 i = 0; i < count; i++) {
        SIZE_T size = 0;
        if (FAILED(queue->GetMessage(i, nullptr, &size))) continue;
        std::vector<char> storage(size);
        D3D12_MESSAGE* message = (D3D12_MESSAGE*)storage.data();
        if (FAILED(queue->GetMessage(i, message, &size))) continue;
        if (message->Severity <= D3D12_MESSAGE_SEVERITY_ERROR) {
            errors++;
            std::printf("      debug-layer error id=%d: %s\n", (int)message->ID,
                        message->pDescription ? message->pDescription : "");
        }
    }
    queue->Release();
    return errors;
}

static void clear_info(ID3D12Device* device)
{
    ID3D12InfoQueue* queue = nullptr;
    if (SUCCEEDED(device->QueryInterface(kIID_ID3D12InfoQueue, (void**)&queue)) && queue) {
        queue->ClearStoredMessages();
        queue->Release();
    }
}

static void* slot_of(void* object, unsigned index)
{
    return (*(void***)object)[index];
}

static bool log_has(void* proxy, const char* needle)
{
    uint32_t n = devicex_proxy_log_count(proxy);
    for (uint32_t i = 0; i < n; i++) {
        devicex_log_entry e = {};
        e.struct_size = sizeof(e);
        if (devicex_proxy_log_get(proxy, i, &e) && std::strstr(e.message, needle)) return true;
    }
    return false;
}

static void* make_proxy(ID3D12Device* device, uint32_t flags)
{
    void* proxy = nullptr;
    devicex_config config = {};
    config.struct_size = sizeof(config);
    config.version = DEVICEX_CONFIG_VERSION;
    config.log_limit = 512;
    config.flags = flags | DEVICEX_FLAG_IGNORE_ENV;
    if (FAILED(devicex_proxy_create(device, &config, &proxy))) return nullptr;
    return proxy;
}

static D3D12_HEAP_PROPERTIES heap_props(D3D12_HEAP_TYPE type)
{
    D3D12_HEAP_PROPERTIES heap = {};
    heap.Type = type;
    heap.CreationNodeMask = 1;
    heap.VisibleNodeMask = 1;
    return heap;
}

static D3D12_RESOURCE_DESC tex_desc(UINT w, UINT h, UINT layout, UINT flags)
{
    D3D12_RESOURCE_DESC d = {};
    d.Dimension = D3D12_RESOURCE_DIMENSION_TEXTURE2D;
    d.Width = w;
    d.Height = h;
    d.DepthOrArraySize = 1;
    d.MipLevels = 1;
    d.Format = DXGI_FORMAT_R8G8B8A8_UNORM;
    d.SampleDesc.Count = 1;
    d.Layout = (D3D12_TEXTURE_LAYOUT)layout;
    d.Flags = (D3D12_RESOURCE_FLAGS)flags;
    return d;
}

/* Run commands on the raw device, waiting for completion. */
struct Exec {
    ID3D12CommandQueue* queue = nullptr;
    ID3D12CommandAllocator* allocator = nullptr;
    ID3D12GraphicsCommandList* list = nullptr;
    ID3D12Fence* fence = nullptr;
    HANDLE event = nullptr;
    UINT64 value = 0;
    bool init(ID3D12Device* device)
    {
        D3D12_COMMAND_QUEUE_DESC qd = {};
        qd.Type = D3D12_COMMAND_LIST_TYPE_DIRECT;
        if (FAILED(device->CreateCommandQueue(&qd, kIID_ID3D12CommandQueue, (void**)&queue))) return false;
        if (FAILED(device->CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT, kIID_ID3D12CommandAllocator, (void**)&allocator))) return false;
        if (FAILED(device->CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, allocator, nullptr, kIID_ID3D12GraphicsCommandList, (void**)&list))) return false;
        if (FAILED(device->CreateFence(0, D3D12_FENCE_FLAG_NONE, kIID_ID3D12Fence, (void**)&fence))) return false;
        event = CreateEventW(nullptr, FALSE, FALSE, nullptr);
        return event != nullptr;
    }
    bool run()
    {
        if (FAILED(list->Close())) return false;
        ID3D12CommandList* lists[] = { list };
        queue->ExecuteCommandLists(1, lists);
        value++;
        queue->Signal(fence, value);
        if (fence->GetCompletedValue() < value) {
            fence->SetEventOnCompletion(value, event);
            WaitForSingleObject(event, 10000);
        }
        allocator->Reset();
        list->Reset(allocator, nullptr);
        return fence->GetCompletedValue() >= value;
    }
    ~Exec()
    {
        if (list) list->Release();
        if (allocator) allocator->Release();
        if (queue) queue->Release();
        if (fence) fence->Release();
        if (event) CloseHandle(event);
    }
};

/* Upload an authored RGBA8 image into tex (COPY_DEST) and read it back. */
static bool texture_roundtrip(ID3D12Device* device, ID3D12Resource* tex, UINT w, UINT h,
                              const std::vector<uint32_t>& pixels, std::vector<uint32_t>& out)
{
    D3D12_RESOURCE_DESC desc = tex->GetDesc();
    D3D12_PLACED_SUBRESOURCE_FOOTPRINT fp = {};
    UINT rows = 0;
    UINT64 row_size = 0, total = 0;
    device->GetCopyableFootprints(&desc, 0, 1, 0, &fp, &rows, &row_size, &total);
    std::string error;
    ID3D12Resource* up = create_buffer(device, D3D12_HEAP_TYPE_UPLOAD, D3D12_RESOURCE_STATE_GENERIC_READ,
                                       D3D12_RESOURCE_FLAG_NONE, total, error);
    ID3D12Resource* rb = create_buffer(device, D3D12_HEAP_TYPE_READBACK, D3D12_RESOURCE_STATE_COPY_DEST,
                                       D3D12_RESOURCE_FLAG_NONE, total, error);
    bool ok = false;
    Exec ex;
    if (!up || !rb || !ex.init(device)) goto done;
    {
        unsigned char* p = nullptr;
        if (FAILED(up->Map(0, nullptr, (void**)&p))) goto done;
        for (UINT y = 0; y < h; y++) std::memcpy(p + y * fp.Footprint.RowPitch, &pixels[y * w], w * 4);
        up->Unmap(0, nullptr);
    }
    {
        D3D12_TEXTURE_COPY_LOCATION dst = {}, src = {};
        dst.pResource = tex; dst.Type = D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX; dst.SubresourceIndex = 0;
        src.pResource = up; src.Type = D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT; src.PlacedFootprint = fp;
        ex.list->CopyTextureRegion(&dst, 0, 0, 0, &src, nullptr);
        D3D12_RESOURCE_BARRIER b = {};
        b.Type = D3D12_RESOURCE_BARRIER_TYPE_TRANSITION;
        b.Transition.pResource = tex;
        b.Transition.Subresource = D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES;
        b.Transition.StateBefore = D3D12_RESOURCE_STATE_COPY_DEST;
        b.Transition.StateAfter = D3D12_RESOURCE_STATE_COPY_SOURCE;
        ex.list->ResourceBarrier(1, &b);
        D3D12_TEXTURE_COPY_LOCATION rdst = {}, rsrc = {};
        rdst.pResource = rb; rdst.Type = D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT; rdst.PlacedFootprint = fp;
        rsrc.pResource = tex; rsrc.Type = D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX; rsrc.SubresourceIndex = 0;
        ex.list->CopyTextureRegion(&rdst, 0, 0, 0, &rsrc, nullptr);
        if (!ex.run()) goto done;
    }
    {
        unsigned char* p = nullptr;
        D3D12_RANGE r = { 0, (SIZE_T)total };
        if (FAILED(rb->Map(0, &r, (void**)&p))) goto done;
        out.assign((size_t)w * h, 0);
        for (UINT y = 0; y < h; y++) std::memcpy(&out[y * w], p + y * fp.Footprint.RowPitch, w * 4);
        rb->Unmap(0, nullptr);
        ok = true;
    }
done:
    if (up) up->Release();
    if (rb) rb->Release();
    return ok;
}

static std::vector<uint8_t> make_accc_container()
{
    std::vector<uint8_t> c(48, 0);
    std::memcpy(&c[0], "DXBC", 4);
    uint32_t v = 1, total = 48, count = 1, off = 36, size = 4;
    std::memcpy(&c[20], &v, 4);
    std::memcpy(&c[24], &total, 4);
    std::memcpy(&c[28], &count, 4);
    std::memcpy(&c[32], &off, 4);
    std::memcpy(&c[36], "ACCC", 4);
    std::memcpy(&c[40], &size, 4);
    return c;
}

/* Xbox-ABI end-to-end pipeline: PSO via +0x1F0 Xbox shape, UAV buffer via
 * +0x260 Xbox shape, descriptor handles via heap slots 9/10 in RAX, queue /
 * allocator / list / fence created through the proxy (adapted children). */
static bool run_pipeline_xbox(void* proxy, std::vector<uint8_t>& output, std::string& error)
{
    ID3D12Device* device = (ID3D12Device*)proxy;
    const UINT64 buffer_size = 64 * sizeof(uint32_t);
    ID3D12RootSignature* root = create_root_signature(device, error);
    ID3D12PipelineState* pso = nullptr;
    ID3D12Resource* uav = nullptr;
    ID3D12Resource* readback = nullptr;
    ID3D12DescriptorHeap* heap = nullptr;
    bool ok = false;
    Exec ex;
    if (!root) return false;
    {
        D3D12_COMPUTE_PIPELINE_STATE_DESC d = {};
        d.pRootSignature = root;
        d.CS.pShaderBytecode = kComputeDxil;
        d.CS.BytecodeLength = kComputeDxilSize;
        HRESULT hr = ((Slot1F0Fn)slot_of(proxy, 62))(proxy, &d, nullptr, nullptr,
                                                     &kIID_ID3D12PipelineState, (void**)&pso);
        if (FAILED(hr) || !pso) { error = "+0x1F0 xbox " + hr_text(hr); goto done; }
    }
    {
        D3D12_HEAP_PROPERTIES hp = heap_props(D3D12_HEAP_TYPE_DEFAULT);
        XboxDesc x = {};
        x.desc.Dimension = D3D12_RESOURCE_DIMENSION_BUFFER;
        x.desc.Width = buffer_size; x.desc.Height = 1; x.desc.DepthOrArraySize = 1; x.desc.MipLevels = 1;
        x.desc.SampleDesc.Count = 1; x.desc.Layout = D3D12_TEXTURE_LAYOUT_ROW_MAJOR;
        x.desc.Flags = D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS;
        HRESULT hr = ((Slot260XboxFn)slot_of(proxy, 76))(proxy, &hp, 0, &x, D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                                                         nullptr, &kIID_ID3D12Resource, (void**)&uav);
        if (FAILED(hr) || !uav) { error = "+0x260 xbox buffer " + hr_text(hr); goto done; }
    }
    readback = create_buffer(device, D3D12_HEAP_TYPE_READBACK, D3D12_RESOURCE_STATE_COPY_DEST,
                             D3D12_RESOURCE_FLAG_NONE, buffer_size, error);
    if (!readback) goto done;
    {
        D3D12_DESCRIPTOR_HEAP_DESC hd = {};
        hd.Type = D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV;
        hd.NumDescriptors = 1;
        hd.Flags = D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE;
        if (FAILED(device->CreateDescriptorHeap(&hd, kIID_ID3D12DescriptorHeap, (void**)&heap)) || !heap) {
            error = "CreateDescriptorHeap"; goto done;
        }
    }
    {
        UINT64 sentinel = 0x5A5A5A5A5A5A5A5Aull;
        UINT64 cpu = ((HeapStartRaxFn)slot_of(heap, 9))(heap, &sentinel);
        UINT64 gpu = ((HeapStartRaxFn)slot_of(heap, 10))(heap, &sentinel);
        if (!cpu || !gpu || sentinel != 0x5A5A5A5A5A5A5A5Aull) { error = "heap RAX handles"; goto done; }
        D3D12_UNORDERED_ACCESS_VIEW_DESC view = {};
        view.Format = DXGI_FORMAT_R32_UINT;
        view.ViewDimension = D3D12_UAV_DIMENSION_BUFFER;
        view.Buffer.NumElements = 64;
        D3D12_CPU_DESCRIPTOR_HANDLE ch; ch.ptr = (SIZE_T)cpu;
        device->CreateUnorderedAccessView(uav, nullptr, &view, ch);
        if (!ex.init(device)) { error = "exec objects via xbox proxy"; goto done; }
        /* An Xbox caller uses the Xbox list layout: SetDescriptorHeaps is 32,
         * SetComputeRootSignature 33, SetComputeRootDescriptorTable 35 (PC
         * 28/29/31).  Call the guest slots explicitly. */
        ((XboxRootSigFn)slot_of(ex.list, 33))(ex.list, root);
        ex.list->SetPipelineState(pso);
        ID3D12DescriptorHeap* heaps[] = { heap };
        ((XboxSetHeapsFn)slot_of(ex.list, 32))(ex.list, 1, heaps);
        D3D12_GPU_DESCRIPTOR_HANDLE gh; gh.ptr = gpu;
        ((XboxRootTableFn)slot_of(ex.list, 35))(ex.list, 0, gh);
        ex.list->Dispatch(1, 1, 1);
        D3D12_RESOURCE_BARRIER b = {};
        b.Type = D3D12_RESOURCE_BARRIER_TYPE_TRANSITION;
        b.Transition.pResource = uav;
        b.Transition.Subresource = D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES;
        b.Transition.StateBefore = D3D12_RESOURCE_STATE_UNORDERED_ACCESS;
        b.Transition.StateAfter = D3D12_RESOURCE_STATE_COPY_SOURCE;
        ex.list->ResourceBarrier(1, &b);
        ex.list->CopyResource(readback, uav);
        if (!ex.run()) { error = "execute"; goto done; }
        void* p = nullptr;
        D3D12_RANGE r = { 0, (SIZE_T)buffer_size };
        if (FAILED(readback->Map(0, &r, &p))) { error = "map"; goto done; }
        output.assign((const uint8_t*)p, (const uint8_t*)p + buffer_size);
        readback->Unmap(0, nullptr);
        ok = true;
    }
done:
    if (heap) heap->Release();
    if (readback) readback->Release();
    if (uav) uav->Release();
    if (pso) pso->Release();
    root->Release();
    return ok;
}

static int g_xbox_checks_start = 0;
static int g_xbox_checks_count = 0;

static void run_xbox_checks(ID3D12Device* raw, const std::vector<uint8_t>& direct)
{
    g_xbox_checks_start = g_checks;
    std::printf("  -- Xbox translation checks --\n");
    void* strict = make_proxy(raw, 0);
    void* probe = make_proxy(raw, DEVICEX_FLAG_PROBE);
    void* xstrict = make_proxy(raw, DEVICEX_FLAG_XBOX_ABI);
    void* xprobe = make_proxy(raw, DEVICEX_FLAG_XBOX_ABI | DEVICEX_FLAG_PROBE);
    check("xbox: four proxies created", strict && probe && xstrict && xprobe);
    if (!strict || !probe || !xstrict || !xprobe) return;
    {
        /* Keep PSO miss dumps out of the tree. */
        char temp[MAX_PATH] = "";
        GetTempPathA(MAX_PATH, temp);
        char dir[MAX_PATH];
        std::snprintf(dir, sizeof(dir), "%sdevicex-xbox-%lu", temp,
                      (unsigned long)GetCurrentProcessId());
        CreateDirectoryA(dir, nullptr);
        devicex_proxy_set_dump_dir(xstrict, dir);
        devicex_proxy_set_dump_dir(xprobe, dir);
    }
    std::string error;
    ID3D12RootSignature* root = create_root_signature(raw, error);
    check("xbox: root signature", root != nullptr, error);
    if (!root) return;
    clear_info(raw);
    UINT dbg_errors = 0;

    // ---- T-1F0-COMPUTE-PSO-X ---------------------------------------
    {
        D3D12_COMPUTE_PIPELINE_STATE_DESC d = {};
        d.pRootSignature = root;
        d.CS.pShaderBytecode = kComputeDxil;
        d.CS.BytecodeLength = kComputeDxilSize;
        ID3D12PipelineState* raw_pso = nullptr;
        HRESULT raw_hr = raw->CreateComputePipelineState(&d, kIID_ID3D12PipelineState, (void**)&raw_pso);
        ID3D12PipelineState* pso = nullptr;
        HRESULT hr = ((Slot1F0Fn)slot_of(strict, 62))(strict, &d, nullptr, nullptr,
                                                      &kIID_ID3D12PipelineState, (void**)&pso);
        check("1F0: Xbox compute-PSO shape translated (strict) == raw slot 11",
              hr == raw_hr && SUCCEEDED(hr) && pso != nullptr,
              "proxy=" + hr_text(hr) + " raw=" + hr_text(raw_hr));
        check("1F0: log carries [strict] T-1F0-COMPUTE-PSO-X", log_has(strict, "[strict] T-1F0-COMPUTE-PSO-X"));
        if (pso) pso->Release();
        if (raw_pso) raw_pso->Release();

        void* out = (void*)0x1;
        hr = ((Slot1F0Fn)slot_of(strict, 62))(strict, &d, nullptr, nullptr, nullptr, &out);
        check("1F0: NULL riid (wrong shape) refused E_NOTIMPL", hr == E_NOTIMPL, hr_text(hr));
        out = (void*)0x1;
        hr = ((Slot1F0Fn)slot_of(xstrict, 62))(xstrict, &d, (const void*)1, &d, &kIID_ID3D12PipelineState, &out);
        check("1F0: NumExtensions=1 refused E_NOTIMPL, ppv cleared", hr == E_NOTIMPL && out == nullptr, hr_text(hr));
        out = (void*)0x1;
        hr = ((Slot1F0Fn)slot_of(xstrict, 62))(xstrict, &d, nullptr, nullptr, &kIID_ID3D12RootSignature, &out);
        check("1F0: wrong riid refused E_NOINTERFACE", hr == E_NOINTERFACE && out == nullptr, hr_text(hr));
        std::vector<uint8_t> accc = make_accc_container();
        D3D12_COMPUTE_PIPELINE_STATE_DESC dc = d;
        dc.CS.pShaderBytecode = accc.data();
        dc.CS.BytecodeLength = accc.size();
        out = (void*)0x1;
        hr = ((Slot1F0Fn)slot_of(xstrict, 62))(xstrict, &dc, nullptr, nullptr, &kIID_ID3D12PipelineState, &out);
        check("1F0: ACCC-only bytecode refused E_NOTIMPL (not forwarded)", hr == E_NOTIMPL && out == nullptr, hr_text(hr));
        {
            char first[64];
            uint32_t cnt = 99;
            int r0 = devicex_dxil_xbox_intrinsics(kComputeDxil, kComputeDxilSize, first, sizeof(first), &cnt);
            check("dxil scan: own DXIL has no Xbox intrinsics (0)", r0 == 0 && cnt == 0, std::to_string(r0));
            int r1 = devicex_dxil_xbox_intrinsics(accc.data(), accc.size(), first, sizeof(first), &cnt);
            check("dxil scan: ACCC-only container is not DXIL (-1)", r1 == -1, std::to_string(r1));
            std::vector<uint8_t> broken(kComputeDxil, kComputeDxil + kComputeDxilSize);
            for (size_t k = broken.size() / 2; k < broken.size(); k++) broken[k] ^= 0x5A;
            int r2 = devicex_dxil_xbox_intrinsics(broken.data(), broken.size(), first, sizeof(first), &cnt);
            check("dxil scan: corrupted bitcode does not crash (0 or -1)", r2 == 0 || r2 == -1, std::to_string(r2));
        }
        // PC CreateStateObject shape still forwards: same HRESULT as raw.
        ID3D12Device5* raw5 = nullptr;
        if (SUCCEEDED(raw->QueryInterface(kIID_ID3D12Device5, (void**)&raw5)) && raw5) {
            dbg_errors += info_errors(raw);
            D3D12_STATE_OBJECT_DESC so = {};
            so.Type = D3D12_STATE_OBJECT_TYPE_COLLECTION;
            void* a = nullptr; void* b = nullptr;
            HRESULT rh = raw5->CreateStateObject(&so, kIID_ID3D12StateObject, &a);
            HRESULT ph = ((Slot1F0Fn)slot_of(strict, 62))(strict, &so, &kIID_ID3D12StateObject, &b, nullptr, nullptr);
            check("1F0: PC CreateStateObject shape forwarded (hr == raw)", rh == ph,
                  "proxy=" + hr_text(ph) + " raw=" + hr_text(rh));
            if (a) ((IUnknown*)a)->Release();
            if (b) ((IUnknown*)b)->Release();
            raw5->Release();
            clear_info(raw);   // the invalid PC desc is the control, not a translated call
        }
    }

    // ---- T-260-COMMITTED-X + layout ---------------------------------
    const UINT W = 64, H = 32;
    std::vector<uint32_t> pixels((size_t)W * H);
    for (UINT i = 0; i < W * H; i++) pixels[i] = 0xFF000000u | (i * 2654435761u >> 8);
    {
        D3D12_HEAP_PROPERTIES hp = heap_props(D3D12_HEAP_TYPE_DEFAULT);
        XboxDesc x = {};
        x.desc = tex_desc(W, H, 0x101, D3D12_RESOURCE_FLAG_NONE);
        ID3D12Resource* tex = nullptr;
        HRESULT hr = ((Slot260XboxFn)slot_of(strict, 76))(strict, &hp, 0, &x, D3D12_RESOURCE_STATE_COPY_DEST,
                                                          nullptr, &kIID_ID3D12Resource, (void**)&tex);
        D3D12_RESOURCE_DESC pc = tex_desc(W, H, 0, D3D12_RESOURCE_FLAG_NONE);
        ID3D12Resource* raw_tex = nullptr;
        HRESULT raw_hr = raw->CreateCommittedResource(&hp, D3D12_HEAP_FLAG_NONE, &pc, D3D12_RESOURCE_STATE_COPY_DEST,
                                                      nullptr, kIID_ID3D12Resource, (void**)&raw_tex);
        check("260: Xbox 7-arg shape, layout 0x101, DEFAULT heap -> strict S_OK == raw",
              SUCCEEDED(hr) && tex && hr == raw_hr, "proxy=" + hr_text(hr) + " raw=" + hr_text(raw_hr));
        if (tex && raw_tex) {
            D3D12_RESOURCE_DESC a = tex->GetDesc(), b = raw_tex->GetDesc();
            check("260: translated GetDesc equals raw PC desc", std::memcmp(&a, &b, 0x34) == 0);
            std::vector<uint32_t> got, want;
            bool r1 = texture_roundtrip(raw, tex, W, H, pixels, got);
            bool r2 = texture_roundtrip(raw, raw_tex, W, H, pixels, want);
            check("260: authored texture readback == authored == raw", r1 && r2 && got == pixels && want == pixels);
        }
        devicex_layout_record rec = {};
        rec.struct_size = sizeof(rec);
        bool have = devicex_proxy_layout_count(strict) >= 1 && devicex_proxy_layout_get(strict, 0, &rec);
        check("260: layout 0x101 recorded (pc layout 0, strict, resource)",
              have && rec.xbox_layout == 0x101 && rec.pc_layout == 0 && rec.tier == DEVICEX_TIER_STRICT &&
              rec.resource == tex && rec.slot_offset == 0x260);
        if (tex) tex->Release();
        if (raw_tex) raw_tex->Release();

        // extension field (FSR4 writes 3 at +0x34)
        set_ext34(x, 3);
        void* out = (void*)0x1;
        hr = ((Slot260XboxFn)slot_of(strict, 76))(strict, &hp, 0, &x, D3D12_RESOURCE_STATE_COPY_DEST,
                                                  nullptr, &kIID_ID3D12Resource, &out);
        check("260: desc+0x34=3 refused in STRICT (needs PROBE)", hr == E_NOTIMPL && out == nullptr, hr_text(hr));
        check("260: strict refusal logged with T-260-DESC-EXT", log_has(strict, "T-260-DESC-EXT"));
        tex = nullptr;
        hr = ((Slot260XboxFn)slot_of(probe, 76))(probe, &hp, 0, &x, D3D12_RESOURCE_STATE_COPY_DEST,
                                                 nullptr, &kIID_ID3D12Resource, (void**)&tex);
        check("260: desc+0x34=3 translated in PROBE", SUCCEEDED(hr) && tex, hr_text(hr));
        check("260: probe translation logged [probe]", log_has(probe, "[probe] T-260-COMMITTED-X"));
        if (tex) {
            std::vector<uint32_t> got;
            check("260: probe texture readback == authored", texture_roundtrip(raw, tex, W, H, pixels, got) && got == pixels);
            tex->Release();
        }
        set_ext34(x, 0);

        // Xbox layout on an UPLOAD heap texture: CPU-visible -> PROBE only
        D3D12_HEAP_PROPERTIES up = heap_props(D3D12_HEAP_TYPE_UPLOAD);
        out = (void*)0x1;
        hr = ((Slot260XboxFn)slot_of(strict, 76))(strict, &up, 0, &x, D3D12_RESOURCE_STATE_GENERIC_READ,
                                                  nullptr, &kIID_ID3D12Resource, &out);
        check("260: Xbox layout on CPU-visible heap refused in STRICT", hr == E_NOTIMPL && out == nullptr, hr_text(hr));
        // Xbox resource flag bits
        XboxDesc xf = x;
        xf.desc.Flags = (D3D12_RESOURCE_FLAGS)0x00300000;
        out = (void*)0x1;
        hr = ((Slot260XboxFn)slot_of(strict, 76))(strict, &hp, 0, &xf, D3D12_RESOURCE_STATE_COPY_DEST,
                                                  nullptr, &kIID_ID3D12Resource, &out);
        check("260: Xbox desc flag bits refused in STRICT", hr == E_NOTIMPL && out == nullptr, hr_text(hr));
        // wrong riid in Xbox mode
        out = (void*)0x1;
        hr = ((Slot260XboxFn)slot_of(xstrict, 76))(xstrict, &hp, 0, &x, D3D12_RESOURCE_STATE_COPY_DEST,
                                                   nullptr, &kIID_ID3D12PipelineState, &out);
        check("260: riid != ID3D12Resource refused (xbox mode)", FAILED(hr) && out == nullptr, hr_text(hr));
        // wrong argument count: 6 args (no riid) -> arg 6 is ppv, not an IID
        out = (void*)0x1;
        hr = ((Slot260SixFn)slot_of(strict, 76))(strict, &hp, 0, &x, D3D12_RESOURCE_STATE_COPY_DEST,
                                                 nullptr, &out);
        check("260: 6-argument call refused (never forwarded)", FAILED(hr), hr_text(hr));
        // unknown layout value
        XboxDesc xl = x;
        xl.desc.Layout = (D3D12_TEXTURE_LAYOUT)0x42;
        out = (void*)0x1;
        hr = ((Slot260XboxFn)slot_of(probe, 76))(probe, &hp, 0, &xl, D3D12_RESOURCE_STATE_COPY_DEST,
                                                 nullptr, &kIID_ID3D12Resource, &out);
        check("260: unknown layout 0x42 refused even in PROBE", hr == E_NOTIMPL && out == nullptr, hr_text(hr));
        // PC CreateCommittedResource3 shape forwards (10 args)
        ID3D12Device10* raw10 = nullptr;
        if (SUCCEEDED(raw->QueryInterface(DEVICEX_GUID(517f8718,aa66,49f9,b0,2b,a7,ab,89,c0,60,31), (void**)&raw10)) && raw10) {
            D3D12_RESOURCE_DESC1 d1 = {};
            d1.Dimension = D3D12_RESOURCE_DIMENSION_BUFFER;
            d1.Width = 256; d1.Height = 1; d1.DepthOrArraySize = 1; d1.MipLevels = 1;
            d1.SampleDesc.Count = 1; d1.Layout = D3D12_TEXTURE_LAYOUT_ROW_MAJOR;
            void* a = nullptr; void* b = nullptr;
            HRESULT rh = raw10->CreateCommittedResource3(&hp, D3D12_HEAP_FLAG_NONE, &d1, D3D12_BARRIER_LAYOUT_UNDEFINED,
                                                         nullptr, nullptr, 0, nullptr, kIID_ID3D12Resource, &a);
            HRESULT ph = ((Slot260PcFn)slot_of(strict, 76))(strict, &hp, 0, &d1, (UINT64)(UINT)D3D12_BARRIER_LAYOUT_UNDEFINED, nullptr, nullptr, 0,
                                                            nullptr, &kIID_ID3D12Resource, &b);
            check("260: PC CreateCommittedResource3 shape forwarded (hr == raw)", rh == ph && SUCCEEDED(ph),
                  "proxy=" + hr_text(ph) + " raw=" + hr_text(rh));
            if (a) ((IUnknown*)a)->Release();
            if (b) ((IUnknown*)b)->Release();
            raw10->Release();
        }
        // slot 27 PC shape with an Xbox buffer layout -> ROW_MAJOR (strict)
        D3D12_RESOURCE_DESC bd = {};
        bd.Dimension = D3D12_RESOURCE_DIMENSION_BUFFER;
        bd.Width = 256; bd.Height = 1; bd.DepthOrArraySize = 1; bd.MipLevels = 1;
        bd.SampleDesc.Count = 1; bd.Layout = (D3D12_TEXTURE_LAYOUT)0x101;
        ID3D12Resource* buf = nullptr;
        hr = ((ID3D12Device*)strict)->CreateCommittedResource(&hp, D3D12_HEAP_FLAG_NONE, &bd, D3D12_RESOURCE_STATE_COMMON,
                                                              nullptr, kIID_ID3D12Resource, (void**)&buf);
        check("27: Xbox layout on buffer -> ROW_MAJOR (strict)", SUCCEEDED(hr) && buf &&
              buf->GetDesc().Layout == D3D12_TEXTURE_LAYOUT_ROW_MAJOR, hr_text(hr));
        if (buf) buf->Release();
    }

    // ---- footprints ------------------------------------------------------
    {
        D3D12_RESOURCE_DESC xd = tex_desc(W, H, 0x101, 0), pd = tex_desc(W, H, 0, 0);
        D3D12_PLACED_SUBRESOURCE_FOOTPRINT f1 = {}, f2 = {};
        UINT r1 = 0, r2 = 0; UINT64 s1 = 0, s2 = 0, t1 = 0, t2 = 0;
        ((ID3D12Device*)strict)->GetCopyableFootprints(&xd, 0, 1, 0, &f1, &r1, &s1, &t1);
        check("130: Xbox layout footprints refused in STRICT (total=UINT64_MAX)", t1 == ~(UINT64)0);
        ((ID3D12Device*)probe)->GetCopyableFootprints(&xd, 0, 1, 0, &f1, &r1, &s1, &t1);
        raw->GetCopyableFootprints(&pd, 0, 1, 0, &f2, &r2, &s2, &t2);
        check("130: PROBE footprints == raw PC footprints for UNKNOWN layout",
              t1 == t2 && r1 == r2 && s1 == s2 && std::memcmp(&f1, &f2, sizeof(f1)) == 0);
    }

    // ---- Xbox-ABI children -------------------------------------------------
    {
        D3D12_DESCRIPTOR_HEAP_DESC hd = {};
        hd.Type = D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV;
        hd.NumDescriptors = 4;
        hd.Flags = D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE;
        ID3D12DescriptorHeap* heap = nullptr;
        ID3D12DescriptorHeap* raw_heap = nullptr;
        HRESULT hr = ((ID3D12Device*)xstrict)->CreateDescriptorHeap(&hd, kIID_ID3D12DescriptorHeap, (void**)&heap);
        raw->CreateDescriptorHeap(&hd, kIID_ID3D12DescriptorHeap, (void**)&raw_heap);
        check("heap: created through Xbox-ABI proxy", SUCCEEDED(hr) && heap && raw_heap, hr_text(hr));
        if (heap && raw_heap) {
            check("heap: vtable redirected (adapted child)", *(void**)heap != *(void**)raw_heap);
            UINT64 sentinel = 0xA5A5A5A5A5A5A5A5ull;
            UINT64 cpu = ((HeapStartRaxFn)slot_of(heap, 9))(heap, &sentinel);
            UINT64 gpu = ((HeapStartRaxFn)slot_of(heap, 10))(heap, &sentinel);
            UINT64 pc_cpu = 0, pc_gpu = 0;
            void* real_heap = devicex_proxy_unwrap(heap);
            // same class: PC entry with the *real* object and a hidden pointer
            ((HeapStartPcFn)slot_of(raw_heap, 9))(real_heap, &pc_cpu);
            ((HeapStartPcFn)slot_of(raw_heap, 10))(real_heap, &pc_gpu);
            check("heap: slot 9 RAX == PC hidden-pointer result", cpu == pc_cpu && cpu != 0);
            check("heap: slot 10 RAX == PC hidden-pointer result", gpu == pc_gpu && gpu != 0);
            check("heap: RDX not written by the Xbox adapter", sentinel == 0xA5A5A5A5A5A5A5A5ull);
            D3D12_DESCRIPTOR_HEAP_DESC got = heap->GetDesc();   // >8 bytes: hidden pointer both sides
            check("heap: GetDesc (16-byte aggregate) unchanged", got.NumDescriptors == 4 && got.Type == hd.Type);
            HRESULT u = ((AnySlotFn)slot_of(heap, 11))(heap, nullptr, nullptr, nullptr);
            check("heap: slot 11 (beyond PC) refused E_NOTIMPL", u == E_NOTIMPL, hr_text(u));
            ID3D12Pageable* pg = nullptr;
            heap->QueryInterface(DEVICEX_GUID(63ee58fb,1268,4835,86,da,f0,08,ce,62,f0,d6), (void**)&pg);
            check("heap: QueryInterface still works through the adapted vtable", pg == (ID3D12Pageable*)heap);
            if (pg) pg->Release();
        }
        // default-mode proxy: heap is NOT adapted (PC callers keep PC ABI)
        ID3D12DescriptorHeap* pheap = nullptr;
        ((ID3D12Device*)strict)->CreateDescriptorHeap(&hd, kIID_ID3D12DescriptorHeap, (void**)&pheap);
        check("heap: default-mode proxy leaves PC vtable (backward compatible)",
              pheap && raw_heap && *(void**)pheap == *(void**)raw_heap);
        if (pheap) pheap->Release();
        if (heap) heap->Release();
        if (raw_heap) raw_heap->Release();
    }
    {
        std::vector<uint8_t> xout;
        std::string xerr;
        bool ok = run_pipeline_xbox(xstrict, xout, xerr);
        check("xbox pipeline: +0x1F0 PSO, +0x260 UAV, RAX heap handles, adapted list/queue", ok, xerr);
        {
            std::string detail;
            if (!ok) detail = "pipeline failed";
            else if (xout.size() != direct.size()) detail = "size mismatch";
            else {
                for (size_t i = 0; i < xout.size() / 4; i++) {
                    uint32_t a = ((const uint32_t*)xout.data())[i];
                    uint32_t b = ((const uint32_t*)direct.data())[i];
                    if (a != b) {
                        char t[96];
                        std::snprintf(t, sizeof(t), "first mismatch at %zu: %u vs %u", i,
                                      a, b);
                        detail = t;
                        break;
                    }
                }
            }
            check("xbox pipeline: readback bit-identical to direct PC run",
                  ok && xout.size() == direct.size() &&
                  std::memcmp(xout.data(), direct.data(), direct.size()) == 0, detail);
        }
        devicex_stats st = {};
        st.struct_size = sizeof(st);
        devicex_proxy_get_stats(xstrict, &st);
        check("xbox pipeline: children adapted (heap, resources, queue, allocator, list, fence)",
              st.children_adapted >= 6, std::to_string(st.children_adapted));
        check("xbox pipeline: heap RAX returns counted", st.heap_rax_returns >= 2, std::to_string(st.heap_rax_returns));
    }
    {
        // Xbox-mode device slots 44+ refuse; child beyond-PC slots refuse
        devicex_stats before = {}, after = {};
        before.struct_size = after.struct_size = sizeof(devicex_stats);
        devicex_proxy_get_stats(xstrict, &before);
        /* Slot 44 (+0x160) is CreatePlacedResourceX: with no VA, desc or riid it
         * must refuse (fail closed) and say why. */
        HRESULT hr = ((AnySlotFn)slot_of(xstrict, 44))(xstrict, nullptr, nullptr, nullptr);
        check("xbox: device slot 44 (+0x160) CreatePlacedResourceX refuses empty arguments",
              FAILED(hr) && log_has(xstrict, "CreatePlacedResourceX"), hr_text(hr));
        /* Slot 45 (+0x168) is unmeasured: still refused as an unknown slot. */
        hr = ((AnySlotFn)slot_of(xstrict, 45))(xstrict, nullptr, nullptr, nullptr);
        devicex_proxy_get_stats(xstrict, &after);
        check("xbox: unmeasured device slot 45 (+0x168) refused E_NOTIMPL",
              hr == E_NOTIMPL, hr_text(hr));
        check("xbox: unknown-slot refusal counted + logged",
              after.unknown_slot_refusals == before.unknown_slot_refusals + 1 && log_has(xstrict, "slot 45"));
        // +0x218 on an Xbox caller never reaches the PC protected-session method
        std::vector<uint8_t> blob;
        fill_console_blob(blob);
        ConsoleDescriptor desc = {};
        desc.blob = blob.data();
        desc.blob_size = blob.size();
        void* out = (void*)0x1;
        hr = ((Slot218Fn)slot_of(xstrict, 67))(xstrict, &desc, &kIID_ID3D12ProtectedResourceSession, &out);
        check("xbox: +0x218 PC protected-session IID refused (not forwarded)", hr == E_NOINTERFACE && out == nullptr, hr_text(hr));
        out = (void*)0x1;
        hr = ((Slot218Fn)slot_of(xstrict, 67))(xstrict, &desc, &kIID_ID3D12PipelineState, &out);
        check("xbox: +0x218 DeserializeComputePipelineStateX still E_NOTIMPL", hr == E_NOTIMPL && out == nullptr, hr_text(hr));
        // list beyond PC slots
        ID3D12CommandAllocator* al = nullptr;
        ID3D12GraphicsCommandList* li = nullptr;
        ((ID3D12Device*)xstrict)->CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT, kIID_ID3D12CommandAllocator, (void**)&al);
        if (al) ((ID3D12Device*)xstrict)->CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, al, nullptr,
                                                             kIID_ID3D12GraphicsCommandList, (void**)&li);
        if (li) {
            HRESULT u = ((AnySlotFn)slot_of(li, 87))(li, nullptr, nullptr, nullptr);
            check("xbox: command-list slot 87 (untranslated extension) refused E_NOTIMPL", u == E_NOTIMPL, hr_text(u));
            li->Close();
            li->Release();
        }
        if (al) al->Release();
        // GetAdapterLuid: strict keeps PC convention, probe returns in RAX
        LUID raw_luid = raw->GetAdapterLuid();
        LUID s_luid = ((ID3D12Device*)xstrict)->GetAdapterLuid();
        check("xbox strict: GetAdapterLuid keeps PC convention (no evidence)",
              s_luid.LowPart == raw_luid.LowPart && s_luid.HighPart == raw_luid.HighPart);
        LUID p_luid = ((ID3D12Device*)xprobe)->GetAdapterLuid();
        check("xbox probe: GetAdapterLuid keeps PC convention (SPEC s8 SINGLE; RAX adapter removed)",
              p_luid.LowPart == raw_luid.LowPart && p_luid.HighPart == raw_luid.HighPart);
        // T-0C8-ALLOCINFO-SWAP: Xbox order (pResult, this, mask, n, descs)
        D3D12_RESOURCE_DESC td = tex_desc(256, 256, 0, 0);
        D3D12_RESOURCE_ALLOCATION_INFO raw_info = raw->GetResourceAllocationInfo(0, 1, &td);
        D3D12_RESOURCE_ALLOCATION_INFO x_info = {};
        typedef void* (STDMETHODCALLTYPE* AllocXboxFn)(void*, void*, UINT64, UINT64, const void*);
        void* r = ((AllocXboxFn)slot_of(xstrict, 25))(&x_info, xstrict, 0, 1, &td);
        check("0C8: Xbox (pResult, this) order -> same result as raw PC slot 25",
              r == &x_info && x_info.SizeInBytes == raw_info.SizeInBytes &&
              x_info.Alignment == raw_info.Alignment,
              std::to_string(x_info.SizeInBytes) + " vs " + std::to_string(raw_info.SizeInBytes));
        D3D12_RESOURCE_ALLOCATION_INFO pc_info = ((ID3D12Device*)xstrict)->GetResourceAllocationInfo(0, 1, &td);
        check("0C8: PC (this, pResult) order still works on the same slot",
              pc_info.SizeInBytes == raw_info.SizeInBytes && pc_info.Alignment == raw_info.Alignment);
        check("0C8: swap logged [strict] T-0C8-ALLOCINFO-SWAP", log_has(xstrict, "[strict] T-0C8-ALLOCINFO-SWAP"));
    }

    // ---- root signature flags -----------------------------------------------
    {
        uint32_t f = 0;
        check("rootsig: PC flags S_OK", devicex_root_signature_flags(strict, 0x1, 0, &f) == S_OK && f == 0x1);
        check("rootsig: Xbox bits refused in STRICT",
              devicex_root_signature_flags(strict, 0x03000001, 0, &f) == E_INVALIDARG && f == 0x03000001);
        check("rootsig: Xbox bits masked in PROBE",
              devicex_root_signature_flags(probe, 0x03000001, 0, &f) == S_FALSE && f == 0x1);
        check("rootsig: SPEC bit 0x80000000 also treated as Xbox (PROBE masks)",
              devicex_root_signature_flags(probe, 0x80000002, 0, &f) == S_FALSE && f == 0x2);
        check("rootsig: unknown bit 0x10000000 refused even in PROBE",
              devicex_root_signature_flags(probe, 0x10000000, 0, &f) == E_INVALIDARG);
        check("rootsig: proxy-less helper honours probe argument",
              devicex_root_signature_flags(nullptr, 0x03000000, 1, &f) == S_FALSE && f == 0);
        // blob with Xbox bits patched into RTS0 -> Xbox-mode CreateRootSignature refuses (strict)
        D3D12_ROOT_SIGNATURE_DESC rd = {};
        ID3DBlob* sig = nullptr;
        if (SUCCEEDED(D3D12SerializeRootSignature(&rd, D3D_ROOT_SIGNATURE_VERSION_1, &sig, nullptr)) && sig) {
            std::vector<uint8_t> b((uint8_t*)sig->GetBufferPointer(), (uint8_t*)sig->GetBufferPointer() + sig->GetBufferSize());
            sig->Release();
            uint32_t count = 0; std::memcpy(&count, &b[28], 4);
            for (uint32_t i = 0; i < count; i++) {
                uint32_t off = 0; std::memcpy(&off, &b[32 + i * 4], 4);
                if (!std::memcmp(&b[off], "RTS0", 4)) { uint32_t fl = 0x03000000; std::memcpy(&b[off + 8 + 20], &fl, 4); }
            }
            void* out = (void*)0x1;
            HRESULT hr = ((ID3D12Device*)xstrict)->CreateRootSignature(0, b.data(), b.size(), kIID_ID3D12RootSignature, &out);
            check("rootsig: Xbox-bit blob refused by Xbox-mode CreateRootSignature (strict)",
                  hr == E_INVALIDARG && out == nullptr, hr_text(hr));
        }
    }

    // ---- provenance table / env ------------------------------------------------
    {
        bool ok = devicex_translation_count() >= 10;
        for (uint32_t i = 0; i < devicex_translation_count(); i++) {
            const devicex_translation_info* t = devicex_translation_get(i);
            if (!t || !t->provenance ||
                !(std::strstr(t->provenance, "OBSERVED") || std::strstr(t->provenance, "SPEC") ||
                  std::strstr(t->provenance, "DOC") || std::strstr(t->provenance, "ASSUMED"))) ok = false;
            if (t && t->tier == DEVICEX_TIER_STRICT && std::strstr(t->provenance, "ASSUMED")) ok = false;
        }
        check("provenance: every translation labelled; no ASSUMED in STRICT", ok);
        SetEnvironmentVariableA("DEVICEX_PROBE", "1");
        void* envp = nullptr;
        devicex_config config = {};
        config.struct_size = sizeof(config);
        config.version = DEVICEX_CONFIG_VERSION;
        devicex_proxy_create(raw, &config, &envp);
        SetEnvironmentVariableA("DEVICEX_PROBE", nullptr);
        devicex_stats st = {};
        st.struct_size = sizeof(st);
        check("env: DEVICEX_PROBE=1 selects PROBE tier",
              envp && devicex_proxy_get_stats(envp, &st) && (st.flags & DEVICEX_FLAG_PROBE));
        if (envp) devicex_proxy_destroy(envp);
    }

    dbg_errors += info_errors(raw);
    {
        ID3D12InfoQueue* iq = nullptr;
        bool have_iq = SUCCEEDED(raw->QueryInterface(kIID_ID3D12InfoQueue, (void**)&iq)) && iq;
        if (iq) iq->Release();
        g_debug_layer_active = have_iq;
        std::printf("    debug layer (info queue) active: %s\n", have_iq ? "yes" : "no");
        if (g_require_debug_layer) check("debug layer: active (info queue present)", have_iq);
    }
    check("debug layer: zero errors across all translated calls (RTX/WARP)", dbg_errors == 0,
          std::to_string(dbg_errors) + (g_debug_layer_active ? "" : " (VACUOUS: debug layer unavailable on this host)"));
    root->Release();
    devicex_proxy_destroy(strict);
    devicex_proxy_destroy(probe);
    devicex_proxy_destroy(xstrict);
    devicex_proxy_destroy(xprobe);
    g_xbox_checks_count = g_checks - g_xbox_checks_start;
    std::printf("  -- Xbox translation checks: %d --\n", g_xbox_checks_count);
}

/* boot_scale_checks.inc -- GTA V Series X Enhanced boot-shape checks
 * (included by test_devicex_proxy.cpp; shares its helpers).
 *
 * These are platform/RAGE ABI preparation checks, not GTA VI receipts:
 *
 *   - ID3D12CommandAllocator slot 9 (+0x48, SetOutOfMemoryCallback): RAGE calls
 *     it once per allocator (1,280+ times at boot), so it must be a real
 *     handler with the Xbox argument shape, not a generic refusal - and it must
 *     never be forwarded to PC slot 9 (ID3D12CommandAllocator1::
 *     SetBackgroundProcessingMode);
 *   - QueryInterface on a returned command list for ID3D12GraphicsCommandList1..6
 *     (plus the host-registered Xbox list IID) stays on the wrapper, an unknown
 *     IID fails closed, and the Xbox DMA-list IID is refused;
 *   - the object/record caps are gone: 1,344 command lists, 1,280 allocators,
 *     1,100 layout records and >1,024 live wrappers all work, and the arrays
 *     report the grown capacity.
 */

/* Public command-list interface IIDs (d3d12.h values, descending chain). */
static const GUID kIID_List1 = DEVICEX_GUID(553103fb,1fe7,4557,bb,38,94,6d,7d,0e,7c,a7);
static const GUID kIID_List2 = DEVICEX_GUID(38c3e585,ff17,412c,91,50,4f,c6,f9,d7,2a,28);
static const GUID kIID_List3 = DEVICEX_GUID(6fda83a7,b84c,4e38,9a,c8,c7,bd,22,01,6b,3d);
static const GUID kIID_List4 = DEVICEX_GUID(8754318e,d3a9,4541,98,cf,64,5b,50,dc,48,74);
static const GUID kIID_List5 = DEVICEX_GUID(55050859,4024,474c,87,f5,64,72,ea,ee,44,ea);
static const GUID kIID_List6 = DEVICEX_GUID(c3827890,e548,4cfa,96,cf,56,89,a9,37,0f,80);
/* Measured console-only DMA (copy) list IID (SPEC section 1, MULTI). */
static const GUID kIID_XboxDmaCommandList =
    DEVICEX_GUID(30bc77b9,8379,4b25,95,de,b8,58,8c,42,27,5d);

typedef HRESULT (STDMETHODCALLTYPE* AllocOomFn)(void*, void*, void*);
typedef HRESULT (STDMETHODCALLTYPE* AllocResetFn)(void*);
typedef UINT64 (STDMETHODCALLTYPE* HeapStartRaxFn2)(void*, UINT64*);

/* ---- 1. allocator slot 9 ------------------------------------------------ */

static void run_allocator_checks(void* xstrict)
{
    ID3D12CommandAllocator* allocator = nullptr;
    HRESULT hr = ((ID3D12Device*)xstrict)->CreateCommandAllocator(
        D3D12_COMMAND_LIST_TYPE_DIRECT, kIID_ID3D12CommandAllocator,
        (void**)&allocator);
    check("allocator: created through the Xbox-ABI proxy", SUCCEEDED(hr) && allocator,
          hr_text(hr));
    if (!allocator) return;
    check("allocator: it is a wrapper",
          devicex_proxy_is_wrapper(allocator, nullptr) &&
          devicex_proxy_unwrap(allocator) != allocator);
    {
        devicex_stats before = {}, after = {};
        before.struct_size = after.struct_size = sizeof(devicex_stats);
        devicex_proxy_get_stats(xstrict, &before);
        devicex_proxy_clear_log(xstrict);
        hr = ((AllocOomFn)slot_of(allocator, 9))(allocator, (void*)0x1111,
                                                  (void*)0x2222);
        devicex_proxy_get_stats(xstrict, &after);
        check("allocator: slot 9 (+0x48) SetOutOfMemoryCallback returns S_OK",
              hr == S_OK, hr_text(hr));
        check("allocator: slot 9 is counted, not refused",
              after.allocator_oom_callbacks == before.allocator_oom_callbacks + 1 &&
              after.refusals == before.refusals,
              std::to_string(after.allocator_oom_callbacks) + " callbacks, " +
              std::to_string(after.refusals) + " refusals");
        check("allocator: slot 9 logged as T-ALLOC-OOM-CALLBACK",
              log_has(xstrict, "T-ALLOC-OOM-CALLBACK"));
        check("allocator: slot 9 is never forwarded to PC slot 9",
              !log_has(xstrict, "SetBackgroundProcessingMode"));
    }
    {
        /* 1,280 calls in a row (the boot shape) stay cheap and never refuse. */
        uint32_t i;
        devicex_stats before = {}, after = {};
        before.struct_size = after.struct_size = sizeof(devicex_stats);
        devicex_proxy_get_stats(xstrict, &before);
        for (i = 0; i < 1280; i++) {
            hr = ((AllocOomFn)slot_of(allocator, 9))(allocator, (void*)(uintptr_t)i,
                                                      (void*)0x9000);
            if (hr != S_OK) break;
        }
        devicex_proxy_get_stats(xstrict, &after);
        check("allocator: 1,280 repeated slot-9 calls all return S_OK", hr == S_OK,
              hr_text(hr) + " after " + std::to_string(i));
        check("allocator: every call counted",
              after.allocator_oom_callbacks == before.allocator_oom_callbacks + i,
              std::to_string(after.allocator_oom_callbacks));
    }
    {
        hr = ((AllocOomFn)slot_of(allocator, 9))(allocator, nullptr, nullptr);
        check("allocator: slot 9 with a NULL callback clears it", hr == S_OK,
              hr_text(hr));
    }
    {
        HRESULT u = ((AnySlotFn)slot_of(allocator, 10))(allocator, nullptr, nullptr,
                                                         nullptr);
        check("allocator: slot 10 (beyond the Xbox callback slot) still refuses",
              u == E_NOTIMPL, hr_text(u));
    }
    {
        HRESULT r = ((AllocResetFn)slot_of(allocator, 8))(allocator);
        check("allocator: Reset still works after the callback was recorded",
              r == S_OK, hr_text(r));
    }
    allocator->Release();
}

/* ---- 2. command-list QueryInterface ------------------------------------ */

static void run_list_qi_checks(void* xstrict)
{
    ID3D12CommandAllocator* allocator = nullptr;
    ID3D12GraphicsCommandList* list = nullptr;
    struct { const GUID* iid; const char* name; } levels[] = {
        { &kIID_List1, "List1" }, { &kIID_List2, "List2" },
        { &kIID_List3, "List3" }, { &kIID_List4, "List4" },
        { &kIID_List5, "List5" }, { &kIID_List6, "List6" }
    };
    uint32_t i;
    HRESULT hr = ((ID3D12Device*)xstrict)->CreateCommandAllocator(
        D3D12_COMMAND_LIST_TYPE_DIRECT, kIID_ID3D12CommandAllocator,
        (void**)&allocator);
    if (SUCCEEDED(hr)) {
        hr = ((ID3D12Device*)xstrict)->CreateCommandList(
            0, D3D12_COMMAND_LIST_TYPE_DIRECT, allocator, nullptr,
            kIID_ID3D12GraphicsCommandList, (void**)&list);
    }
    check("list qi: fixtures created", allocator && list, hr_text(hr));
    if (!allocator || !list) return;
    for (i = 0; i < sizeof(levels) / sizeof(levels[0]); i++) {
        void* out = (void*)0x1;
        uint32_t refs_before = devicex_proxy_refcount(xstrict);
        devicex_stats before = {}, after = {};
        before.struct_size = after.struct_size = sizeof(devicex_stats);
        devicex_proxy_get_stats(xstrict, &before);
        hr = list->QueryInterface(*levels[i].iid, &out);
        devicex_proxy_get_stats(xstrict, &after);
        {
            char label[96];
            std::snprintf(label, sizeof(label), "list qi: %s answered with the wrapper",
                          levels[i].name);
            check(label, hr == S_OK && out == (void*)list,
                  hr_text(hr) + " out=" + (out == (void*)list ? "wrapper" : "other"));
            std::snprintf(label, sizeof(label), "list qi: %s counted as an answer",
                          levels[i].name);
            check(label, after.list_qi_answers == before.list_qi_answers + 1,
                  std::to_string(after.list_qi_answers));
            if (out == (void*)list) ((IUnknown*)out)->Release();
            std::snprintf(label, sizeof(label), "list qi: %s refcount balanced",
                          levels[i].name);
            check(label, devicex_proxy_refcount(xstrict) == refs_before,
                  std::to_string(devicex_proxy_refcount(xstrict)));
        }
    }
    {
        void* out = (void*)0x1;
        devicex_stats before = {}, after = {};
        before.struct_size = after.struct_size = sizeof(devicex_stats);
        devicex_proxy_get_stats(xstrict, &before);
        hr = list->QueryInterface(kIID_RandomUnknown, &out);
        devicex_proxy_get_stats(xstrict, &after);
        check("list qi: unknown IID fails closed (E_NOINTERFACE, out cleared)",
              hr == E_NOINTERFACE && out == nullptr, hr_text(hr));
        check("list qi: unknown IID counted as a refusal",
              after.list_qi_refusals == before.list_qi_refusals + 1,
              std::to_string(after.list_qi_refusals));
    }
    {
        void* out = (void*)0x1;
        hr = list->QueryInterface(kIID_XboxDmaCommandList, &out);
        check("list qi: Xbox DMA-list IID refused (its slot map differs)",
              hr == E_NOINTERFACE && out == nullptr, hr_text(hr));
        check("list qi: the DMA refusal is logged", log_has(xstrict, "T-LIST-QI"));
    }
    {
        /* The Xbox CommandList6 IID value is not in our evidence; a host that
         * measures it registers it and QueryInterface then answers locally. */
        GUID synthetic = DEVICEX_GUID(aabbccdd,1122,3344,55,66,77,88,99,aa,bb,cc);
        GUID read_back = {};
        void* out = nullptr;
        check("list qi: the Xbox list IID is unset by default",
              devicex_proxy_get_xbox_list_iid(xstrict, &read_back) == 0);
        out = (void*)0x1;
        hr = list->QueryInterface(synthetic, &out);
        check("list qi: an unregistered Xbox IID fails closed",
              hr == E_NOINTERFACE && out == nullptr, hr_text(hr));
        check("list qi: the Xbox list IID can be registered",
              devicex_proxy_set_xbox_list_iid(xstrict, &synthetic) == 1 &&
              devicex_proxy_get_xbox_list_iid(xstrict, &read_back) == 1 &&
              std::memcmp(&read_back, &synthetic, sizeof(GUID)) == 0);
        out = (void*)0x1;
        hr = list->QueryInterface(synthetic, &out);
        check("list qi: the registered Xbox list IID is answered with the wrapper",
              hr == S_OK && out == (void*)list, hr_text(hr));
        if (out == (void*)list) ((IUnknown*)out)->Release();
        check("list qi: the Xbox list IID can be cleared",
              devicex_proxy_set_xbox_list_iid(xstrict, nullptr) == 1 &&
              devicex_proxy_get_xbox_list_iid(xstrict, &read_back) == 0);
        out = (void*)0x1;
        hr = list->QueryInterface(synthetic, &out);
        check("list qi: a cleared Xbox IID fails closed again",
              hr == E_NOINTERFACE && out == nullptr, hr_text(hr));
    }
    {
        /* The recognised-IID table is exposed for tooling. */
        uint32_t count = devicex_proxy_list_iid_count();
        int found_dma = 0, found_list6 = 0, found_base = 0;
        for (i = 0; i < count; i++) {
            const devicex_list_iid_info* info = devicex_proxy_list_iid_get(i);
            if (!info || !info->iid || !info->name) continue;
            if (info->class_id == DEVICEX_LIST_IID_XBOX_DMA && info->refused) found_dma = 1;
            if (info->class_id == DEVICEX_LIST_IID_PUBLIC && info->slots == 80 &&
                std::strstr(info->name, "CommandList6")) found_list6 = 1;
            if (info->class_id == DEVICEX_LIST_IID_PUBLIC && info->slots == 60) found_base = 1;
        }
        check("list qi: the IID table lists the public levels, List6 and the DMA list",
              count >= 12 && found_dma && found_list6 && found_base,
              std::to_string(count) + " IIDs");
    }
    list->Close();
    list->Release();
    allocator->Release();
}

/* ---- 3. boot scale: no fixed object/record caps ------------------------- */

static void run_boot_scale_checks(void* xstrict, ID3D12Device* raw)
{
    /* The PC runtime allows one open command list per allocator, so the boot
     * shape is modelled 1:1: 1,344 lists over 1,344 allocators (the boot
     * findings report 1,344+ lists and 1,280+ allocators). */
    const uint32_t kAllocators = 1344;
    const uint32_t kLists = 1344;
    const uint32_t kLayouts = 1100;
    std::vector<ID3D12CommandAllocator*> allocators(kAllocators, nullptr);
    std::vector<ID3D12GraphicsCommandList*> lists(kLists, nullptr);
    uint32_t i;
    uint32_t created_allocators = 0;
    uint32_t created_lists = 0;
    uint32_t wrapped_allocators = 0;
    uint32_t wrapped_lists = 0;
    std::string error;
    devicex_stats before = {}, after = {};
    before.struct_size = after.struct_size = sizeof(devicex_stats);
    devicex_proxy_get_stats(xstrict, &before);

    for (i = 0; i < kAllocators; i++) {
        HRESULT hr = ((ID3D12Device*)xstrict)->CreateCommandAllocator(
            D3D12_COMMAND_LIST_TYPE_DIRECT, kIID_ID3D12CommandAllocator,
            (void**)&allocators[i]);
        if (FAILED(hr) || !allocators[i]) break;
        created_allocators++;
        if (devicex_proxy_unwrap(allocators[i]) != allocators[i]) wrapped_allocators++;
    }
    check("scale: 1,344 command allocators created through the proxy",
          created_allocators == kAllocators, std::to_string(created_allocators));
    check("scale: every allocator is a wrapper",
          wrapped_allocators == created_allocators,
          std::to_string(wrapped_allocators) + "/" + std::to_string(created_allocators));
    {
        HRESULT last = S_OK;
        for (i = 0; i < kLists; i++) {
            ID3D12CommandAllocator* allocator =
                allocators[i < created_allocators ? i : 0];
            HRESULT hr = ((ID3D12Device*)xstrict)->CreateCommandList(
                0, D3D12_COMMAND_LIST_TYPE_DIRECT, allocator, nullptr,
                kIID_ID3D12GraphicsCommandList, (void**)&lists[i]);
            if (FAILED(hr) || !lists[i]) { last = hr; break; }
            created_lists++;
            if (devicex_proxy_unwrap(lists[i]) != lists[i]) wrapped_lists++;
        }
        if (created_lists != kLists) {
            std::printf("    [info] list creation stopped at %u with 0x%08lX\n",
                        created_lists, (unsigned long)last);
        }
    }
    check("scale: 1,344 command lists created through the proxy",
          created_lists == kLists, std::to_string(created_lists));
    check("scale: every command list is a wrapper", wrapped_lists == created_lists,
          std::to_string(wrapped_lists) + "/" + std::to_string(created_lists));
    devicex_proxy_get_stats(xstrict, &after);
    check("scale: more than 2,600 live wrappers, no cap hit",
          after.children_wrapped >= before.children_wrapped + kAllocators + kLists &&
          after.wrapper_live >= kAllocators + kLists,
          std::to_string(after.wrapper_live) + " live, " +
          std::to_string(after.children_wrapped) + " total");
    check("scale: no refusal was recorded while creating them",
          after.refusals == before.refusals,
          std::to_string(after.refusals) + " vs " + std::to_string(before.refusals));
    {
        /* The wrapper table is unbounded, so pc -> guest lookup still works at
         * the far end of the set. */
        void* found = devicex_proxy_lookup_guest(xstrict,
                                                 devicex_proxy_unwrap(lists[kLists - 1]));
        check("scale: pc -> guest lookup works for the 1,344th list",
              found == (void*)lists[kLists - 1]);
    }

    /* 1,100 Xbox-layout resources: the layout record array must grow past the
     * old 1,024 cap.  Placed buffers keep this cheap (one backing resource). */
    {
        const uint64_t guest_va = 0x0000000300000000ull;
        const UINT64 backing_size = 256 * 1024;
        void* backing = wrapper_create_backing(raw, backing_size,
                                               D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
                                               error);
        uint32_t recorded = 0;
        check("scale: layout backing buffer", backing != nullptr, error);
        if (backing) {
            fake_xmem_add(guest_va, backing_size, backing, 0, 1, 0);
            for (i = 0; i < kLayouts; i++) {
                D3D12_RESOURCE_DESC desc = wrapper_buffer_desc(
                    64, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS);
                ID3D12Resource* placed = nullptr;
                desc.Layout = (D3D12_TEXTURE_LAYOUT)0x101;   /* Xbox layout on a buffer */
                HRESULT hr = ((PlacedXFn)slot_of(xstrict, 44))(
                    xstrict, guest_va + (uint64_t)i * 64u, &desc,
                    D3D12_RESOURCE_STATE_COMMON, nullptr, &kIID_ID3D12Resource,
                    (void**)&placed);
                if (FAILED(hr) || !placed) break;
                recorded++;
                placed->Release();
            }
            check("scale: 1,100 Xbox-layout creates accepted", recorded == kLayouts,
                  std::to_string(recorded));
            {
                devicex_stats st = {};
                st.struct_size = sizeof(devicex_stats);
                devicex_proxy_get_stats(xstrict, &st);
                check("scale: the layout record array grew past 1,024",
                      devicex_proxy_layout_count(xstrict) >= kLayouts &&
                      st.layout_capacity >= kLayouts,
                      std::to_string(devicex_proxy_layout_count(xstrict)) + " records, " +
                      std::to_string(st.layout_capacity) + " capacity");
                {
                    devicex_layout_record rec = {};
                    rec.struct_size = sizeof(rec);
                    check("scale: the 1,024th layout record is readable",
                          devicex_proxy_layout_get(xstrict, 1023, &rec) &&
                          rec.xbox_layout == 0x101 && rec.slot_offset == 0x160);
                }
            }
            ((IUnknown*)backing)->Release();
        }
    }

    /* Release everything and confirm the wrapper count returns to the start. */
    for (i = 0; i < created_lists; i++) {
        if (lists[i]) {
            lists[i]->Close();
            lists[i]->Release();
        }
    }
    for (i = 0; i < created_allocators; i++) {
        if (allocators[i]) allocators[i]->Release();
    }
    {
        devicex_stats st = {};
        st.struct_size = sizeof(devicex_stats);
        devicex_proxy_get_stats(xstrict, &st);
        check("scale: releasing the boot set frees every wrapper",
              st.wrapper_live == before.wrapper_live,
              std::to_string(st.wrapper_live) + " vs " + std::to_string(before.wrapper_live));
    }
}

static int g_boot_scale_checks_count = 0;

static void run_boot_scale_checks_entry(void* xstrict, ID3D12Device* raw)
{
    int start = g_checks;
    std::printf("  -- boot-shape checks (allocator slot 9, list QI, scale) --\n");
    run_allocator_checks(xstrict);
    run_list_qi_checks(xstrict);
    run_boot_scale_checks(xstrict, raw);
    g_boot_scale_checks_count = g_checks - start;
    std::printf("  -- boot-shape checks: %d --\n", g_boot_scale_checks_count);
}

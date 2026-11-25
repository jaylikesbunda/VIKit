/* trace_checks.inc -- `--trace <path>` / RUNTIME_TRACE_PATH really produces
 * trace.jsonl.
 *
 * This is the acceptance test for the runtime-trace integration in
 * tools/devicex-proxy: the proxy opens RUNTIME_TRACE_PATH with RT_FLAG_APPEND
 * at devicex_proxy_create() and appends one JSONL line per slot refusal /
 * translation, PSO creation/miss, ExecuteCommandLists, PresentX and
 * device-removed.  guest-loader writes the same file with its own handle, so
 * this test pre-writes a loader line and requires it to survive: two writers,
 * one trace.jsonl.
 *
 * The device-removed check uses a throw-away device (ID3D12Device5::
 * RemoveDevice) so the shared device of the rest of the suite stays usable.
 */

static int g_trace_checks_count = 0;

static void trace_check(const char* name, bool ok,
                        const std::string& detail = std::string())
{
    g_trace_checks_count++;
    check(name, ok, detail);
}

static bool read_whole_file(const std::string& path, std::string& out)
{
    FILE* file = std::fopen(path.c_str(), "rb");
    if (!file) return false;
    char buffer[4096];
    size_t n;
    out.clear();
    while ((n = std::fread(buffer, 1, sizeof(buffer), file)) > 0) out.append(buffer, n);
    std::fclose(file);
    return true;
}

/* Every line must be one complete JSON object with the runtime-trace fields.
 * The parse is deliberately shallow (this is C++ without a JSON library) but
 * it does reject a truncated or interleaved write. */
static bool trace_line_ok(const std::string& line, std::string* layer, std::string* event)
{
    if (line.size() < 2 || line.front() != '{' || line.back() != '}') return false;
    const char* required[] = { "\"ts\":\"", "\"tid\":", "\"seq\":", "\"layer\":\"", "\"event\":\"" };
    for (const char* key : required) {
        if (line.find(key) == std::string::npos) return false;
    }
    auto field = [&line](const char* key) -> std::string {
        size_t at = line.find(key);
        if (at == std::string::npos) return std::string();
        at += std::strlen(key);
        size_t end = line.find('"', at);
        if (end == std::string::npos) return std::string();
        return line.substr(at, end - at);
    };
    if (layer) *layer = field("\"layer\":\"");
    if (event) *event = field("\"event\":\"");
    return true;
}

static void run_trace_checks(ID3D12Device* raw, bool warp)
{
    char temp[MAX_PATH] = {0};
    char path[MAX_PATH] = {0};
    if (!GetTempPathA(sizeof(temp), temp)) return;
    std::snprintf(path, sizeof(path), "%sdevicex-trace-%lu.jsonl", temp,
                  (unsigned long)GetCurrentProcessId());
    std::remove(path);

    /* The loader owns the file first: it runs before the proxy is loaded.
     * Pre-writing its line proves the proxy appends instead of truncating. */
    {
        FILE* seed = std::fopen(path, "wb");
        if (seed) {
            std::fprintf(seed,
                         "{\"ts\":\"2026-01-02T03:04:05.678Z\",\"tid\":1,\"seq\":1,"
                         "\"layer\":\"guest-loader\",\"event\":\"loader.start\","
                         "\"detail\":\"seeded by the test\"}\n");
            std::fclose(seed);
        }
    }
    SetEnvironmentVariableA("RUNTIME_TRACE_PATH", path);

    void* proxy = make_proxy(raw, DEVICEX_FLAG_XBOX_ABI);
    trace_check("trace: proxy created with RUNTIME_TRACE_PATH set", proxy != nullptr);
    if (proxy) {
        /* PSO creation + ExecuteCommandLists: the Xbox-ABI end-to-end pipeline
         * creates the PSO through slot 62 and submits the list. */
        {
            std::vector<uint8_t> output;
            std::string error;
            bool ok = run_pipeline_xbox(proxy, output, error);
            trace_check("trace: traced run completed a compute pipeline", ok, error);
        }
        /* A refusal: QueryInterface with an IID no device supports. */
        {
            void* out = (void*)0x1;
            HRESULT hr = ((ID3D12Device*)proxy)->QueryInterface(kIID_RandomUnknown, &out);
            trace_check("trace: refusal produced", hr == E_NOINTERFACE, hr_text(hr));
        }
        /* Slot 37 is observed and forwarded unchanged. */
        {
            HRESULT hr = ((ID3D12Device*)proxy)->GetDeviceRemovedReason();
            trace_check("trace: GetDeviceRemovedReason forwarded", hr == S_OK, hr_text(hr));
        }
        devicex_proxy_destroy(proxy);
    }
    SetEnvironmentVariableA("RUNTIME_TRACE_PATH", nullptr);

    std::string text;
    bool read = read_whole_file(path, text);
    trace_check("trace: trace.jsonl exists after the run", read,
                read ? std::string() : std::string(path));
    size_t lines = 0;
    for (char ch : text) if (ch == '\n') lines++;
    trace_check("trace: trace.jsonl has non-zero lines", lines > 0,
                std::to_string(lines) + " line(s) in " + path);

    std::vector<std::string> bad;
    std::vector<std::string> events;
    {
        size_t start = 0;
        while (start < text.size()) {
            size_t end = text.find('\n', start);
            if (end == std::string::npos) end = text.size();
            std::string line = text.substr(start, end - start);
            start = end + 1;
            if (line.empty()) continue;
            std::string layer, event;
            if (!trace_line_ok(line, &layer, &event)) {
                if (bad.size() < 3) bad.push_back(line.substr(0, 80));
                continue;
            }
            events.push_back(layer + "/" + event);
        }
    }
    trace_check("trace: every line is one complete JSON object", bad.empty(),
                bad.empty() ? std::string() : bad[0]);

    auto has = [&events](const char* key) {
        for (const std::string& e : events) if (e == key) return true;
        return false;
    };
    auto count_of = [&events](const char* prefix) {
        int n = 0;
        for (const std::string& e : events)
            if (e.compare(0, std::strlen(prefix), prefix) == 0) n++;
        return n;
    };

    trace_check("trace: the loader's own line survived (two writers, one file)",
                has("guest-loader/loader.start"));
    trace_check("trace: devicex-proxy/proxy.create", has("devicex-proxy/proxy.create"));
    trace_check("trace: devicex-proxy/slot.refuse", has("devicex-proxy/slot.refuse"));
    trace_check("trace: devicex-proxy/slot.translate",
                count_of("devicex-proxy/slot.translate") > 0,
                std::to_string(count_of("devicex-proxy/slot.translate")) + " line(s)");
    trace_check("trace: devicex-proxy/pso.create", has("devicex-proxy/pso.create"));
    trace_check("trace: devicex-proxy/cmdlist.execute",
                has("devicex-proxy/cmdlist.execute"));
    trace_check("trace: devicex-proxy/proxy.destroy", has("devicex-proxy/proxy.destroy"));
    trace_check("trace: runtime-trace/trace.stop", has("runtime-trace/trace.stop"));

    /* ---- device-removed, on a throw-away device ---------------------- */
    {
        DeviceBundle doomed;
        std::string error;
        bool ok = create_device(warp, doomed, error);
        trace_check("trace: throw-away device for the removal check", ok, error);
        if (ok) {
            std::remove(path);
            SetEnvironmentVariableA("RUNTIME_TRACE_PATH", path);
            void* proxy = make_proxy(doomed.device, DEVICEX_FLAG_XBOX_ABI);
            trace_check("trace: removal proxy created", proxy != nullptr);
            if (proxy) {
                ID3D12Device5* real5 = nullptr;
                if (SUCCEEDED(doomed.device->QueryInterface(kIID_ID3D12Device5,
                                                            (void**)&real5)) &&
                    real5) {
                    real5->RemoveDevice();
                    real5->Release();
                }
                HRESULT hr = ((ID3D12Device*)proxy)->GetDeviceRemovedReason();
                trace_check("trace: GetDeviceRemovedReason reports the loss",
                            hr == DXGI_ERROR_DEVICE_REMOVED, hr_text(hr));
                devicex_proxy_destroy(proxy);
            }
            SetEnvironmentVariableA("RUNTIME_TRACE_PATH", nullptr);
            std::string removal;
            read_whole_file(path, removal);
            trace_check("trace: devicex-proxy/device.removed",
                        removal.find("\"device.removed\"") != std::string::npos);
            release_device(doomed);
        }
    }
    std::remove(path);
}

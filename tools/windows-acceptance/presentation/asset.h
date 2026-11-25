// Included inside the presentation fixture's anonymous namespace.
struct AssetVertex {
    float x, y, z, u, v;
};

struct Asset {
    std::vector<AssetVertex> vertices;
    std::vector<unsigned char> pixels;
    UINT width = 0;
    UINT height = 0;
    ComPtr<ID3D12Resource> vertex_buffer;
    ComPtr<ID3D12Resource> texture;
    ComPtr<ID3D12DescriptorHeap> srv;
    D3D12_VERTEX_BUFFER_VIEW view{};

    bool active() const { return !vertices.empty(); }

    void load(const char* path) {
        if (!path) return;
        std::ifstream input(path, std::ios::binary);
        load(input);
    }

    std::streamoff load(std::istream& input) {
        const auto start = input.tellg();
        input.seekg(0, std::ios::end);
        const auto length = input.tellg() - start;
        input.seekg(start);
        unsigned header[4]{};
        input.read(reinterpret_cast<char*>(header), sizeof header);
        const unsigned count = header[1];
        width = header[2];
        height = header[3];
        if (!input || header[0] != 0x314d5056 || count < 3 || count > 300000 ||
            count % 3 || !width || !height || width > 2048 || height > 2048 ||
            length != static_cast<std::streamoff>(sizeof header + count * sizeof(AssetVertex) + 4ull * width * height)) {
            throw Failure{"asset_read", "Read VPM1 mesh and texture", E_INVALIDARG};
        }
        vertices.resize(count);
        pixels.resize(4ull * width * height);
        input.read(reinterpret_cast<char*>(vertices.data()), vertices.size() * sizeof(AssetVertex));
        input.read(reinterpret_cast<char*>(pixels.data()), pixels.size());
        if (!input) throw Failure{"asset_read", "Read asset payload", E_FAIL};
        for (const auto& v : vertices) {
            if (!std::isfinite(v.x) || !std::isfinite(v.y) || !std::isfinite(v.z) ||
                !std::isfinite(v.u) || !std::isfinite(v.v)) {
                throw Failure{"asset_read", "Validate asset vertex coordinates", E_INVALIDARG};
            }
        }
        return length;
    }
};

ComPtr<ID3D12Resource> make_buffer(ID3D12Device* device, UINT64 size, D3D12_HEAP_TYPE type,
                                   D3D12_RESOURCE_STATES state, const char* stage) {
    D3D12_HEAP_PROPERTIES heap{};
    heap.Type = type;
    heap.CreationNodeMask = heap.VisibleNodeMask = 1;
    D3D12_RESOURCE_DESC desc{};
    desc.Dimension = D3D12_RESOURCE_DIMENSION_BUFFER;
    desc.Width = size;
    desc.Height = desc.DepthOrArraySize = desc.MipLevels = desc.SampleDesc.Count = 1;
    desc.Layout = D3D12_TEXTURE_LAYOUT_ROW_MAJOR;
    ComPtr<ID3D12Resource> buffer;
    require(stage, "Create buffer", device->CreateCommittedResource(
                &heap, D3D12_HEAP_FLAG_NONE, &desc, state, nullptr, IID_PPV_ARGS(&buffer)));
    return buffer;
}

ComPtr<ID3D12Resource> record_asset_upload(ID3D12Device* device, ID3D12GraphicsCommandList* list,
                                          Asset& asset) {
    constexpr const char* stage = "asset_upload";
    const UINT vertex_bytes = static_cast<UINT>(asset.vertices.size() * sizeof(AssetVertex));
    asset.vertex_buffer = make_buffer(device, vertex_bytes, D3D12_HEAP_TYPE_UPLOAD,
                                      D3D12_RESOURCE_STATE_GENERIC_READ, stage);
    D3D12_RANGE empty{0, 0};
    void* mapped = nullptr;
    require(stage, "Map vertices", asset.vertex_buffer->Map(0, &empty, &mapped));
    std::memcpy(mapped, asset.vertices.data(), vertex_bytes);
    asset.vertex_buffer->Unmap(0, nullptr);
    asset.view = {asset.vertex_buffer->GetGPUVirtualAddress(), vertex_bytes, sizeof(AssetVertex)};

    D3D12_HEAP_PROPERTIES heap{};
    heap.Type = D3D12_HEAP_TYPE_DEFAULT;
    heap.CreationNodeMask = heap.VisibleNodeMask = 1;
    D3D12_RESOURCE_DESC desc{};
    desc.Dimension = D3D12_RESOURCE_DIMENSION_TEXTURE2D;
    desc.Width = asset.width;
    desc.Height = asset.height;
    desc.DepthOrArraySize = desc.MipLevels = desc.SampleDesc.Count = 1;
    desc.Format = color_format;
    require(stage, "Create texture", device->CreateCommittedResource(
                &heap, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_COPY_DEST,
                nullptr, IID_PPV_ARGS(&asset.texture)));

    D3D12_PLACED_SUBRESOURCE_FOOTPRINT layout{};
    UINT64 upload_size = 0;
    device->GetCopyableFootprints(&desc, 0, 1, 0, &layout, nullptr, nullptr, &upload_size);
    auto upload = make_buffer(device, upload_size, D3D12_HEAP_TYPE_UPLOAD,
                              D3D12_RESOURCE_STATE_GENERIC_READ, stage);
    require(stage, "Map texture upload", upload->Map(0, &empty, &mapped));
    auto* rows = static_cast<unsigned char*>(mapped) + layout.Offset;
    for (UINT row = 0; row < asset.height; ++row) {
        std::memcpy(rows + row * layout.Footprint.RowPitch,
                    asset.pixels.data() + row * asset.width * 4, asset.width * 4);
    }
    upload->Unmap(0, nullptr);
    D3D12_TEXTURE_COPY_LOCATION source{};
    source.pResource = upload.Get();
    source.Type = D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT;
    source.PlacedFootprint = layout;
    D3D12_TEXTURE_COPY_LOCATION destination{};
    destination.pResource = asset.texture.Get();
    destination.Type = D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX;
    list->CopyTextureRegion(&destination, 0, 0, 0, &source, nullptr);

    D3D12_RESOURCE_BARRIER barrier{};
    barrier.Type = D3D12_RESOURCE_BARRIER_TYPE_TRANSITION;
    barrier.Transition = {asset.texture.Get(), D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                          D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE};
    list->ResourceBarrier(1, &barrier);
    D3D12_DESCRIPTOR_HEAP_DESC srv_desc{};
    srv_desc.Type = D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV;
    srv_desc.NumDescriptors = 1;
    srv_desc.Flags = D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE;
    require(stage, "Create shader-visible heap", device->CreateDescriptorHeap(&srv_desc, IID_PPV_ARGS(&asset.srv)));
    D3D12_SHADER_RESOURCE_VIEW_DESC view{};
    view.Format = color_format;
    view.ViewDimension = D3D12_SRV_DIMENSION_TEXTURE2D;
    view.Shader4ComponentMapping = D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING;
    view.Texture2D.MipLevels = 1;
    device->CreateShaderResourceView(asset.texture.Get(), &view, asset.srv->GetCPUDescriptorHandleForHeapStart());
    return upload;
}

struct Readback {
    ComPtr<ID3D12Resource> buffer;
    D3D12_PLACED_SUBRESOURCE_FOOTPRINT layout{};
    UINT64 bytes = 0;
    UINT64 hash = 0;
    unsigned drawn_pixels = 0;

    void allocate(ID3D12Device* device, ID3D12Resource* backbuffer) {
        const auto desc = backbuffer->GetDesc();
        device->GetCopyableFootprints(&desc, 0, 1, 0, &layout, nullptr, nullptr, &bytes);
        buffer = make_buffer(device, bytes, D3D12_HEAP_TYPE_READBACK,
                             D3D12_RESOURCE_STATE_COPY_DEST, "readback");
    }

    void record(ID3D12GraphicsCommandList* commands, ID3D12Resource* target) const {
        D3D12_TEXTURE_COPY_LOCATION src{};
        src.pResource = target;
        src.Type = D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX;
        D3D12_TEXTURE_COPY_LOCATION dst{};
        dst.pResource = buffer.Get();
        dst.Type = D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT;
        dst.PlacedFootprint = layout;
        commands->CopyTextureRegion(&dst, 0, 0, 0, &src, nullptr);
    }

    void measure() {
        D3D12_RANGE range{0, static_cast<SIZE_T>(bytes)};
        void* data = nullptr;
        require("readback", "Map completed backbuffer copy", buffer->Map(0, &range, &data));
        const auto* first = static_cast<const unsigned char*>(data) + layout.Offset;
        hash = 14695981039346656037ull;
        drawn_pixels = 0;
        for (UINT y = 0; y < layout.Footprint.Height; ++y) {
            const auto* row = first + layout.Footprint.RowPitch * y;
            for (UINT x = 0; x < layout.Footprint.Width; ++x) {
                const auto* px = row + x * 4;
                drawn_pixels += std::memcmp(first, px, 4) != 0;
                for (unsigned channel = 0; channel < 4; ++channel) {
                    hash ^= px[channel];
                    hash *= 1099511628211ull;
                }
            }
        }
        D3D12_RANGE empty{0, 0};
        buffer->Unmap(0, &empty);
        if (drawn_pixels == 0) throw Failure{"readback", "Draw produced a uniform backbuffer", E_FAIL};
    }
};

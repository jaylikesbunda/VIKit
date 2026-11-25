/* selftest.c -- small internal consistency suite for gdk-host. */
#include "internal.h"

typedef struct test_ctx {
    uint32_t checks;
    uint32_t failed;
} test_ctx;

static void check(test_ctx* ctx, int condition, const char* what)
{
    ctx->checks++;
    if (!condition) {
        ctx->failed++;
        gdkhost_log(0, what);
    }
}

gdkhost_hresult GDKHOST_CALL gdkhost_selftest(uint32_t* checks, uint32_t* failed)
{
    test_ctx ctx;
    gdkhost_xmem_stats stats;
    gdkhost_xmem_basic_information info;
    gdkhost_xmem_working_set_statistics ws;
    void* p;
    void* q;

    memset(&ctx, 0, sizeof ctx);
    (void)gdkhost_xmem_reset_stats();

    p = gdkhost_xmem_alloc(64u * 1024u, GDKHOST_XMEM_ATTRIBUTE_DEFAULT);
    check(&ctx, p != NULL, "selftest: XMemAlloc 64 KiB");
    if (p) {
        check(&ctx, ((uintptr_t)p & (64u * 1024u - 1u)) == 0,
              "selftest: default 64 KiB alignment");
        memset(p, 0x5A, 64u * 1024u);
        check(&ctx, ((unsigned char*)p)[0] == 0x5A &&
                    ((unsigned char*)p)[64u * 1024u - 1u] == 0x5A,
              "selftest: allocation is writable");
    }

    memset(&info, 0, sizeof info);
    info.struct_size = (uint32_t)sizeof info;
    check(&ctx, gdkhost_xmem_virtual_query_ex(NULL, p, &info, sizeof info) == GDKHOST_TRUE,
          "selftest: XMemVirtualQuery");
    check(&ctx, info.is_owned == 1u && info.state == MEM_COMMIT,
          "selftest: query reports owned committed block");

    memset(&stats, 0, sizeof stats);
    check(&ctx, gdkhost_xmem_get_stats(&stats) == GDKHOST_S_OK,
          "selftest: xmem stats");
    check(&ctx, stats.live_blocks == 1u && stats.live_bytes == 64u * 1024u,
          "selftest: live stats reflect one block");

    gdkhost_xmem_free(p, GDKHOST_XMEM_ATTRIBUTE_DEFAULT);
    memset(&stats, 0, sizeof stats);
    (void)gdkhost_xmem_get_stats(&stats);
    check(&ctx, stats.live_blocks == 0u && stats.live_bytes == 0u,
          "selftest: free returns live counters to zero");

    q = gdkhost_xmem_alloc_aligned(4096u, 256u * 1024u,
                                   GDKHOST_XMEM_ATTRIBUTE_DEFAULT);
    check(&ctx, q != NULL, "selftest: aligned allocation");
    if (q) {
        check(&ctx, ((uintptr_t)q & (256u * 1024u - 1u)) == 0,
              "selftest: explicit 256 KiB alignment");
        gdkhost_xmem_free(q, GDKHOST_XMEM_ATTRIBUTE_DEFAULT);
    }

    memset(&ws, 0, sizeof ws);
    check(&ctx, gdkhost_xmem_get_working_set_statistics_ex(
                    GDKHOST_XMEM_WORKING_SET_ALL, &ws, sizeof ws) == GDKHOST_TRUE,
          "selftest: working-set statistics");
    check(&ctx, (ws.partitions_available & GDKHOST_XMEM_WS_HAVE_TITLE_ARENA)
                    != 0u,
          "selftest: working-set title arena reported");

    {
        gdkhost_d3d12_info di;
        memset(&di, 0, sizeof di);
        check(&ctx, gdkhost_d3d12_get_info(&di) == GDKHOST_S_OK,
              "selftest: d3d12 info");
        if (di.serialize_versioned_root_signature &&
            di.create_root_signature_deserializer) {
            gdkhost_d3d12_versioned_root_signature_desc desc;
            void* blob = NULL;
            void* error_blob = NULL;
            void* deserializer = NULL;
            gdkhost_d3d12_root_signature_view view;

            memset(&desc, 0, sizeof desc);
            desc.version = GDKHOST_D3D_ROOT_SIGNATURE_VERSION_1_0;
            check(&ctx,
                  gdkhost_d3d12_serialize_versioned_root_signature(
                      &desc, &blob, &error_blob) == GDKHOST_S_OK &&
                  blob != NULL && gdkhost_d3d12_blob_size(blob) > 0,
                  "selftest: versioned root signature serialization");
            if (blob) {
                check(&ctx,
                      gdkhost_d3d12_create_root_signature_deserializer(
                          gdkhost_d3d12_blob_data(blob),
                          gdkhost_d3d12_blob_size(blob),
                          &gdkhost_iid_ID3D12RootSignatureDeserializer,
                          &deserializer) == GDKHOST_S_OK &&
                      deserializer != NULL,
                      "selftest: root signature deserialization");
                memset(&view, 0, sizeof view);
                if (deserializer) {
                    check(&ctx,
                          gdkhost_d3d12_deserializer_get_desc(
                              deserializer, &view) == GDKHOST_S_OK &&
                          view.num_parameters == 0u,
                          "selftest: deserialized descriptor round-trip");
                }
                gdkhost_d3d12_release(deserializer);
                gdkhost_d3d12_release(blob);
                gdkhost_d3d12_release(error_blob);
            }
        }
    }

    {
        gdkhost_xaudio2_info xi;
        memset(&xi, 0, sizeof xi);
        check(&ctx, gdkhost_xaudio2_get_info(&xi) == GDKHOST_S_OK,
              "selftest: XAudio2 info");
        if (xi.module_loaded) {
            check(&ctx, xi.ordinal1_resolved == 1u,
                  "selftest: XAudio2 ordinal 1 resolved");
            check(&ctx, xi.ordinal1_matches_named == 1u,
                  "selftest: XAudio2 ordinal 1 == XAudio2Create");
        }
    }

    (void)gdkhost_xmem_reset_stats();
    if (checks) *checks = ctx.checks;
    if (failed) *failed = ctx.failed;
    return GDKHOST_S_OK;
}

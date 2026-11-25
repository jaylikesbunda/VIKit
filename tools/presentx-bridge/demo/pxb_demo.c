/* Authored moving pattern, not title output. Optional PNG is a desktop
 * capture of the visible demo window, including its title bar. */
#include "pxb_common.h"
#include "pxb_png.h"
#include <dwmapi.h>

static int screenshot(HWND hwnd, const char* path)
{
    RECT r;
    HDC screen = NULL, mem = NULL;
    HBITMAP bitmap = NULL;
    HGDIOBJ old = NULL;
    BITMAPINFO bi = {0};
    uint8_t* pixels = NULL;
    int w, h, ok = 0;
    size_t i, count;
    if (!IsWindowVisible(hwnd) || IsIconic(hwnd)) return 0;
    if (FAILED(DwmGetWindowAttribute(hwnd, DWMWA_EXTENDED_FRAME_BOUNDS, &r, sizeof r))
        && !GetWindowRect(hwnd, &r)) return 0;
    w = r.right - r.left; h = r.bottom - r.top;
    if (w <= 0 || h <= 0 || w > 4096 || h > 4096) return 0;
    bi.bmiHeader.biSize = sizeof bi.bmiHeader;
    bi.bmiHeader.biWidth = w; bi.bmiHeader.biHeight = -h;
    bi.bmiHeader.biPlanes = 1; bi.bmiHeader.biBitCount = 32;
    bi.bmiHeader.biCompression = BI_RGB;
    screen = GetDC(NULL);
    if (!screen) goto done;
    mem = CreateCompatibleDC(screen);
    if (!mem) goto done;
    bitmap = CreateDIBSection(screen, &bi, DIB_RGB_COLORS, (void**)&pixels, NULL, 0);
    if (!bitmap) goto done;
    old = SelectObject(mem, bitmap);
    if (!old || old == HGDI_ERROR) goto done;
    if (!BitBlt(mem, 0, 0, w, h, screen, r.left, r.top, SRCCOPY | CAPTUREBLT) || !GdiFlush()) goto done;
    count = (size_t)w * h;
    for (i = 0; i < count; ++i) {
        uint8_t* p = pixels + 4 * i, tmp = p[0];
        p[0] = p[2]; p[2] = tmp; p[3] = 255;
    }
    ok = pxb_write_png(path, pixels, (uint32_t)w, (uint32_t)h, (size_t)w * 4) == 0;
done:
    if (old && old != HGDI_ERROR) SelectObject(mem, old);
    if (bitmap) DeleteObject(bitmap);
    if (mem) DeleteDC(mem);
    if (screen) ReleaseDC(NULL, screen);
    return ok;
}

int main(int argc, char** argv)
{
    enum { W = 640, H = 360, SW = 96, SH = 72 };
    unsigned long seconds = argc >= 2 ? strtoul(argv[1], NULL, 10) : 5;
    const char* png = argc >= 3 ? argv[2] : NULL;
    gfx g = {0};
    srcimg background = {0}, sprite = {0};
    pxb_desc d = {0};
    pxb_plane p[2] = {0};
    pxb_frame_statistics stats = {0};
    logcap log = {0};
    pxb* b = NULL;
    int64_t start;
    uint64_t token;
    unsigned frame = 0;
    HRESULT hr = E_FAIL;
    int rc = 1;
    if (!seconds || seconds > 3600 || argc > 3) {
        fprintf(stderr, "Usage: pxb_demo.exe [seconds] [window-screenshot.png]\n");
        return 2;
    }
    SetProcessDPIAware();
    hr = gfx_enable_debug(0);
    if (FAILED(hr)) goto done;
    hr = gfx_create(&g, 0);
    if (FAILED(hr)) goto done;
    if (!g.debug_on || !make_source(&g, &background, DXGI_FORMAT_R8G8B8A8_UNORM, W, H, 20, NULL, 0,
                                   D3D12_RESOURCE_STATE_RENDER_TARGET) ||
        !make_source(&g, &sprite, DXGI_FORMAT_R16G16B16A16_FLOAT, SW, SH, 3, NULL, 0,
                     D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE)) { hr = E_FAIL; goto done; }
    d.struct_size = sizeof d; d.width = W; d.height = H; d.buffer_count = 3;
    d.format = DXGI_FORMAT_R8G8B8A8_UNORM; d.flags = PXB_DESC_VSYNC | PXB_DESC_ENABLE_READBACK;
    d.window_title = L"VIKit PresentX - Authored demo"; d.log_fn = logcap_fn; d.log_user = &log;
    hr = pxb_create(g.dev, g.queue, &d, &b);
    if (FAILED(hr)) goto done;
    p[0].src = background.res; p[0].src_state = background.state;
    p[1].src = sprite.res; p[1].src_state = sprite.state;
    hr = pxb_set_frame_interval(b, 16667);
    if (FAILED(hr)) goto done;
    hr = pxb_schedule_frame_event(b, 0);
    if (FAILED(hr)) goto done;
    start = qpc();
    while (qpc_us(qpc() - start) < seconds * 1e6) {
        int x, y, capture;
        hr = pxb_wait_frame_event(b, PXB_INFINITE, &token);
        if (FAILED(hr)) goto done;
        x = (int)(frame * 5 % (W - SW)); y = (int)(frame * 3 % (H - SH));
        p[0].token = token;
        p[1].dst_rect = (pxb_rect){x, y, x + SW, y + SH};
        capture = png && frame == 15;
        hr = pxb_present_planes(b, 2, p, capture ? PXB_PRESENT_READBACK : 0);
        if (hr == PXB_E_WINDOW_CLOSED) break;
        if (FAILED(hr)) goto done;
        if (capture) {
            uint8_t hash[32];
            unsigned i;
            if (hr != S_OK || FAILED(DwmFlush()) || !screenshot(pxb_get_hwnd(b), png) ||
                FAILED(pxb_get_last_frame_hash(b, hash, NULL))) { hr = E_FAIL; goto done; }
            printf("Screenshot (desktop capture): %s\nBackbuffer SHA256: ", png);
            for (i = 0; i < 32; ++i) printf("%02x", (unsigned)hash[i]);
            puts("");
        }
        frame++;
    }
    stats.struct_size = sizeof stats;
    hr = pxb_get_frame_statistics(b, &stats);
    if (SUCCEEDED(hr) && (!png || frame > 15)) rc = 0;
    printf("Authored demo: %s, %llu presents, %llu missed intervals\n", g.adapter_name,
           (unsigned long long)stats.present_count, (unsigned long long)stats.missed_intervals);
done:
    pxb_destroy(b);
    free_source(&background); free_source(&sprite);
    if (gfx_drain(&g, "authored-demo", NULL)) rc = 1;
    gfx_destroy(&g);
    if (rc) fprintf(stderr, "demo failed (hr=0x%08lX)\n", (unsigned long)hr);
    return rc;
}

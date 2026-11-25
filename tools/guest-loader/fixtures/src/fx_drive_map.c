/* fx_drive_map -- opt-in console drive-letter remapping.
 *
 * The guest uses console paths (G:\ content, T:\ scratch, S:\ saves, D:\
 * data).  With --map-drive each prefix is rewritten to a host directory
 * before the Win32 file API is called.  Without any mapping the same paths
 * must not exist, which is the default-off control:
 *
 *   exit 0  mapping worked
 *   exit 1  no console drive is mapped (default-off control)
 *   exit 2  mapping is present but a check failed
 */
#include <windows.h>
#include <stdio.h>
#include <string.h>

static int g_fail;

static int read_text(const char* path, char* buf, DWORD size)
{
    HANDLE h = CreateFileA(path, GENERIC_READ, FILE_SHARE_READ, NULL,
                           OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, NULL);
    DWORD got = 0;
    BOOL ok;
    if (h == INVALID_HANDLE_VALUE) return 0;
    ok = ReadFile(h, buf, size - 1, &got, NULL);
    CloseHandle(h);
    if (!ok) return 0;
    buf[got] = '\0';
    return 1;
}

static int write_text(const char* path, const char* text)
{
    HANDLE h = CreateFileA(path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS,
                           FILE_ATTRIBUTE_NORMAL, NULL);
    DWORD wrote = 0;
    BOOL ok;
    if (h == INVALID_HANDLE_VALUE) return 0;
    ok = WriteFile(h, text, (DWORD)strlen(text), &wrote, NULL);
    CloseHandle(h);
    return ok && wrote == (DWORD)strlen(text);
}

int main(void)
{
    char buf[64];
    char full[MAX_PATH];
    wchar_t wfull[MAX_PATH];
    int present = 0;
    int created;

    present += GetFileAttributesA("G:\\fixture\\marker.bin") != INVALID_FILE_ATTRIBUTES;
    present += GetFileAttributesA("S:\\save.dat") != INVALID_FILE_ATTRIBUTES;
    present += GetFileAttributesA("D:\\data.bin") != INVALID_FILE_ATTRIBUTES;
    if (present == 0) {
        printf("fx_drive_map: no console drive is mapped (default off)\n");
        return 1;
    }

    if (!read_text("G:\\fixture\\marker.bin", buf, sizeof buf) || strcmp(buf, "g") != 0) {
        printf("fx_drive_map: FAIL G:\\fixture\\marker.bin\n");
        g_fail++;
    }
    if (GetFileAttributesA("S:\\save.dat") == INVALID_FILE_ATTRIBUTES) {
        printf("fx_drive_map: FAIL S:\\save.dat attributes\n");
        g_fail++;
    }
    if (!read_text("D:\\data.bin", buf, sizeof buf) || strcmp(buf, "d") != 0) {
        printf("fx_drive_map: FAIL D:\\data.bin\n");
        g_fail++;
    }

    CreateDirectoryA("T:\\scratch", NULL);
    created = write_text("T:\\scratch\\probe.bin", "t");
    if (!created || !read_text("T:\\scratch\\probe.bin", buf, sizeof buf) ||
        strcmp(buf, "t") != 0) {
        printf("fx_drive_map: FAIL T:\\scratch round trip\n");
        g_fail++;
    }
    DeleteFileA("T:\\scratch\\probe.bin");
    RemoveDirectoryA("T:\\scratch");

    if (!GetFullPathNameA("G:\\fixture\\marker.bin", MAX_PATH, full, NULL)) {
        printf("fx_drive_map: FAIL GetFullPathNameA\n");
        g_fail++;
    } else if (full[0] == 'G' && full[1] == ':') {
        printf("fx_drive_map: FAIL GetFullPathNameA was not remapped: %s\n", full);
        g_fail++;
    }
    if (!GetFullPathNameW(L"G:\\fixture\\marker.bin", MAX_PATH, wfull, NULL) ||
        (wfull[0] == L'G' && wfull[1] == L':')) {
        printf("fx_drive_map: FAIL GetFullPathNameW was not remapped\n");
        g_fail++;
    }
    if (GetFileAttributesA("H:\\not-mapped") != INVALID_FILE_ATTRIBUTES) {
        printf("fx_drive_map: FAIL unmapped H:\\ resolved\n");
        g_fail++;
    }

    printf("fx_drive_map: %d failure(s)\n", g_fail);
    return g_fail ? 2 : 0;
}

/* pe.c -- read, map, relocate and protect a PE32+ image ourselves.
 *
 * This is a real mapper, not a LoadLibrary wrapper: headers and sections are
 * copied into a private VirtualAlloc range, base relocations are applied, the
 * IAT is written by bind.c while the image is writable, and each section then
 * receives the protection its characteristics ask for.
 */
#include "gl.h"

#include <string.h>

#define GL_MAX_IMAGE (2ull * 1024ull * 1024ull * 1024ull)

static int path_has_package_component(const char* path)
{
    /* The package-tree refusal is the default.  GL_ALLOW_PACKAGE_TREE=1 is
     * the explicit, operator-authorized Day-1 exception. */
    static const char* needle = "package";
    {
        char allow[8];
        DWORD n = GetEnvironmentVariableA("GL_ALLOW_PACKAGE_TREE", allow,
                                          (DWORD)sizeof(allow));
        if (n > 0 && n < sizeof(allow) && allow[0] == '1') return 0;
    }
    char lower[MAX_PATH * 2];
    size_t i;
    size_t n = strlen(path);
    if (n >= sizeof(lower)) n = sizeof(lower) - 1;
    for (i = 0; i < n; i++) {
        char ch = path[i];
        if (ch >= 'A' && ch <= 'Z') ch = (char)(ch - 'A' + 'a');
        lower[i] = ch;
    }
    lower[n] = '\0';
    return strstr(lower, needle) != NULL;
}

int gl_path_in_package(const char* path)
{
    char full[MAX_PATH];
    if (!path) return 0;
    if (!GetFullPathNameA(path, (DWORD)sizeof(full), full, NULL)) {
        return path_has_package_component(path);
    }
    return path_has_package_component(full);
}

/* True only for a target inside tools/guest-loader/fixtures/bin.  The ABI gate
 * uses this to keep --allow-source-abi from ever applying to a retail PE. */
int gl_target_is_fixture(void)
{
    char lower[MAX_PATH * 2];
    size_t i, n;
    if (!g_gl.target_path[0]) return 0;
    if (path_has_package_component(g_gl.target_path)) return 0;
    n = strlen(g_gl.target_path);
    if (n >= sizeof(lower)) n = sizeof(lower) - 1;
    for (i = 0; i < n; i++) {
        char ch = g_gl.target_path[i];
        if (ch >= 'A' && ch <= 'Z') ch = (char)(ch - 'A' + 'a');
        lower[i] = ch;
    }
    lower[n] = '\0';
    return strstr(lower, "\\fixtures\\bin\\") != NULL ||
           strstr(lower, "/fixtures/bin/") != NULL;
}

/* Read a whole file into a heap buffer.  Used by the target reader and by the
 * companion mapper; the caller owns the buffer. */
static wchar_t* widen(const char* utf8);

static int read_whole_file(const char* path, uint8_t** out, size_t* out_size,
                           char* err, size_t errlen)
{
    HANDLE h;
    LARGE_INTEGER size;
    DWORD got = 0;
    size_t done = 0;
    uint8_t* buffer;
    wchar_t* wide;

    *out = NULL;
    *out_size = 0;
    wide = widen(path);
    if (!wide) {
        snprintf(err, errlen, "cannot convert path to UTF-16");
        return 0;
    }
    h = CreateFileW(wide, GENERIC_READ, FILE_SHARE_READ, NULL, OPEN_EXISTING,
                    FILE_ATTRIBUTE_NORMAL | FILE_FLAG_SEQUENTIAL_SCAN, NULL);
    free(wide);
    if (h == INVALID_HANDLE_VALUE) {
        snprintf(err, errlen, "cannot open (error %lu)", (unsigned long)GetLastError());
        return 0;
    }
    if (!GetFileSizeEx(h, &size) || size.QuadPart <= 0 ||
        (uint64_t)size.QuadPart > GL_MAX_IMAGE) {
        snprintf(err, errlen, "size is invalid or above the 2 GiB bound");
        CloseHandle(h);
        return 0;
    }
    buffer = (uint8_t*)malloc((size_t)size.QuadPart);
    if (!buffer) {
        snprintf(err, errlen, "out of memory reading %llu bytes",
                 (unsigned long long)size.QuadPart);
        CloseHandle(h);
        return 0;
    }
    while (done < (size_t)size.QuadPart) {
        DWORD chunk = (DWORD)(((size_t)size.QuadPart - done) > 0x10000000u
                              ? 0x10000000u : ((size_t)size.QuadPart - done));
        if (!ReadFile(h, buffer + done, chunk, &got, NULL) || got == 0) break;
        done += got;
    }
    CloseHandle(h);
    if (done != (size_t)size.QuadPart) {
        snprintf(err, errlen, "short read: %llu of %llu bytes",
                 (unsigned long long)done, (unsigned long long)size.QuadPart);
        free(buffer);
        return 0;
    }
    *out = buffer;
    *out_size = done;
    return 1;
}

static wchar_t* widen(const char* utf8)
{
    wchar_t* out;
    int n = MultiByteToWideChar(CP_UTF8, 0, utf8, -1, NULL, 0);
    if (n <= 0) {
        n = MultiByteToWideChar(CP_ACP, 0, utf8, -1, NULL, 0);
        if (n <= 0) return NULL;
        out = (wchar_t*)calloc((size_t)n, sizeof(wchar_t));
        if (!out) return NULL;
        MultiByteToWideChar(CP_ACP, 0, utf8, -1, out, n);
        return out;
    }
    out = (wchar_t*)calloc((size_t)n, sizeof(wchar_t));
    if (!out) return NULL;
    MultiByteToWideChar(CP_UTF8, 0, utf8, -1, out, n);
    return out;
}

int gl_read_target(const char* path)
{
    HANDLE h;
    LARGE_INTEGER size;
    DWORD got = 0;
    size_t done = 0;
    wchar_t* wide;
    char full[MAX_PATH];

    g_gl.file = NULL;
    g_gl.file_size = 0;

    if (!path || !path[0]) {
        gl_add_note("no target path supplied");
        return GL_EXIT_USAGE;
    }
    if (!GetFullPathNameA(path, (DWORD)sizeof(full), full, NULL)) {
        strncpy(g_gl.target_path, path, sizeof(g_gl.target_path) - 1);
    } else {
        strncpy(g_gl.target_path, full, sizeof(g_gl.target_path) - 1);
    }
    {
        const char* base = strrchr(g_gl.target_path, '\\');
        base = base ? base + 1 : g_gl.target_path;
        strncpy(g_gl.target_name, base, sizeof(g_gl.target_name) - 1);
    }

    if (path_has_package_component(g_gl.target_path)) {
        g_gl.fail_kind = GL_FAIL_GUARD;
        snprintf(g_gl.fail_message, sizeof(g_gl.fail_message),
                 "refused: %s is inside the retail package tree "
                 "(package). guest-loader only runs "
                 "self-compiled fixtures; pass an authorised EXE outside that tree.",
                 g_gl.target_path);
        fprintf(stderr, "guest-loader: %s\n", g_gl.fail_message);
        return GL_EXIT_GUARD;
    }

    wide = widen(g_gl.target_path);
    if (!wide) {
        snprintf(g_gl.fail_message, sizeof(g_gl.fail_message),
                 "cannot convert path to UTF-16");
        return GL_EXIT_UNREADABLE;
    }
    h = CreateFileW(wide, GENERIC_READ, FILE_SHARE_READ, NULL, OPEN_EXISTING,
                    FILE_ATTRIBUTE_NORMAL | FILE_FLAG_SEQUENTIAL_SCAN, NULL);
    free(wide);
    if (h == INVALID_HANDLE_VALUE) {
        snprintf(g_gl.fail_message, sizeof(g_gl.fail_message),
                 "cannot open target (error %lu)", (unsigned long)GetLastError());
        return GL_EXIT_UNREADABLE;
    }
    if (!GetFileSizeEx(h, &size) || size.QuadPart <= 0 ||
        (uint64_t)size.QuadPart > GL_MAX_IMAGE) {
        snprintf(g_gl.fail_message, sizeof(g_gl.fail_message),
                 "target size is invalid or above the 2 GiB bound");
        CloseHandle(h);
        return GL_EXIT_UNREADABLE;
    }
    g_gl.file_size = (size_t)size.QuadPart;
    g_gl.file = (uint8_t*)malloc(g_gl.file_size);
    if (!g_gl.file) {
        snprintf(g_gl.fail_message, sizeof(g_gl.fail_message),
                 "out of memory reading %llu bytes",
                 (unsigned long long)g_gl.file_size);
        CloseHandle(h);
        return GL_EXIT_UNREADABLE;
    }
    while (done < g_gl.file_size) {
        DWORD chunk = (DWORD)((g_gl.file_size - done) > 0x10000000u
                              ? 0x10000000u : (g_gl.file_size - done));
        if (!ReadFile(h, g_gl.file + done, chunk, &got, NULL) || got == 0) break;
        done += got;
    }
    CloseHandle(h);
    if (done != g_gl.file_size) {
        snprintf(g_gl.fail_message, sizeof(g_gl.fail_message),
                 "short read: %llu of %llu bytes",
                 (unsigned long long)done, (unsigned long long)g_gl.file_size);
        return GL_EXIT_UNREADABLE;
    }
    gl_sha256(g_gl.file, g_gl.file_size, g_gl.sha256);
    return 0;
}

int gl_map_image(void)
{
    IMAGE_DOS_HEADER* dos;
    IMAGE_NT_HEADERS64* nt;
    IMAGE_SECTION_HEADER* sec;
    uint64_t want;
    SIZE_T rounded;
    int i;

    if (!g_gl.file || g_gl.file_size < sizeof(IMAGE_DOS_HEADER)) {
        snprintf(g_gl.fail_message, sizeof(g_gl.fail_message), "file too small");
        return GL_EXIT_LOAD;
    }
    dos = (IMAGE_DOS_HEADER*)g_gl.file;
    if (dos->e_magic != IMAGE_DOS_SIGNATURE) {
        snprintf(g_gl.fail_message, sizeof(g_gl.fail_message), "not a PE (MZ)");
        return GL_EXIT_LOAD;
    }
    if (dos->e_lfanew <= 0 ||
        (size_t)dos->e_lfanew + sizeof(IMAGE_NT_HEADERS64) > g_gl.file_size) {
        snprintf(g_gl.fail_message, sizeof(g_gl.fail_message), "bad PE header offset");
        return GL_EXIT_LOAD;
    }
    nt = (IMAGE_NT_HEADERS64*)(g_gl.file + dos->e_lfanew);
    if (nt->Signature != IMAGE_NT_SIGNATURE) {
        snprintf(g_gl.fail_message, sizeof(g_gl.fail_message), "missing PE signature");
        return GL_EXIT_LOAD;
    }
    if (nt->OptionalHeader.Magic != IMAGE_NT_OPTIONAL_HDR64_MAGIC) {
        snprintf(g_gl.fail_message, sizeof(g_gl.fail_message),
                 "not PE32+ (magic 0x%04X); only x64 images are mapped",
                 (unsigned)nt->OptionalHeader.Magic);
        return GL_EXIT_LOAD;
    }
    if (nt->FileHeader.Machine != IMAGE_FILE_MACHINE_AMD64) {
        snprintf(g_gl.fail_message, sizeof(g_gl.fail_message),
                 "machine 0x%04X is not AMD64", (unsigned)nt->FileHeader.Machine);
        return GL_EXIT_LOAD;
    }
    if (nt->FileHeader.NumberOfSections > GL_MAX_SECTIONS) {
        snprintf(g_gl.fail_message, sizeof(g_gl.fail_message),
                 "too many sections (%u)", (unsigned)nt->FileHeader.NumberOfSections);
        return GL_EXIT_LOAD;
    }

    g_gl.preferred_base = nt->OptionalHeader.ImageBase;
    g_gl.entry_rva = nt->OptionalHeader.AddressOfEntryPoint;
    g_gl.size_of_image = nt->OptionalHeader.SizeOfImage;
    g_gl.size_of_headers = nt->OptionalHeader.SizeOfHeaders;
    g_gl.subsystem = nt->OptionalHeader.Subsystem;
    g_gl.dll_characteristics = nt->OptionalHeader.DllCharacteristics;
    g_gl.is_dll = (nt->FileHeader.Characteristics & IMAGE_FILE_DLL) != 0;

    if (g_gl.size_of_image == 0 || g_gl.size_of_image > GL_MAX_IMAGE) {
        snprintf(g_gl.fail_message, sizeof(g_gl.fail_message),
                 "invalid SizeOfImage 0x%X", (unsigned)g_gl.size_of_image);
        return GL_EXIT_LOAD;
    }
    rounded = (SIZE_T)g_gl.size_of_image;

    want = g_gl.opt.force_base ? g_gl.opt.force_base : g_gl.preferred_base;
    g_gl.actual_base = 0;
    if (want) {
        void* p = VirtualAlloc((void*)(uintptr_t)want, rounded,
                               MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
        if (p) g_gl.actual_base = (uint64_t)(uintptr_t)p;
    }
    if (!g_gl.actual_base) {
        void* p = VirtualAlloc(NULL, rounded, MEM_RESERVE | MEM_COMMIT,
                               PAGE_READWRITE);
        if (!p) {
            snprintf(g_gl.fail_message, sizeof(g_gl.fail_message),
                     "VirtualAlloc failed for 0x%X bytes", (unsigned)g_gl.size_of_image);
            return GL_EXIT_LOAD;
        }
        g_gl.actual_base = (uint64_t)(uintptr_t)p;
    }
    g_gl.rebased = (g_gl.actual_base != g_gl.preferred_base);

    {
        uint8_t* image = (uint8_t*)(uintptr_t)g_gl.actual_base;
        size_t header_copy = g_gl.size_of_headers;
        if (header_copy > g_gl.file_size) header_copy = g_gl.file_size;
        if (header_copy > g_gl.size_of_image) header_copy = g_gl.size_of_image;
        memcpy(image, g_gl.file, header_copy);

        sec = IMAGE_FIRST_SECTION(nt);
        for (i = 0; i < nt->FileHeader.NumberOfSections; i++) {
            uint32_t va = sec[i].VirtualAddress;
            uint32_t raw = sec[i].SizeOfRawData;
            uint32_t ptr = sec[i].PointerToRawData;
            if (raw == 0) continue;
            if ((uint64_t)va + raw > g_gl.size_of_image) {
                snprintf(g_gl.fail_message, sizeof(g_gl.fail_message),
                         "section %.8s raw data exceeds SizeOfImage",
                         (const char*)sec[i].Name);
                return GL_EXIT_LOAD;
            }
            if ((uint64_t)ptr + raw > g_gl.file_size) {
                snprintf(g_gl.fail_message, sizeof(g_gl.fail_message),
                         "section %.8s raw data exceeds the file",
                         (const char*)sec[i].Name);
                return GL_EXIT_LOAD;
            }
            memcpy(image + va, g_gl.file + ptr, raw);
        }
    }
    gl_collect_sections();
    gl_mark_stage(GL_STAGE_MAPPED, "headers and sections copied into a private range");
    return 0;
}

/* Apply base relocations for one mapped image.  Shared by the guest target and
 * companion DLLs so both follow exactly the same rules. */
static int apply_relocations_for(uint8_t* image, uint64_t actual_base,
                                 uint64_t preferred_base,
                                 uint32_t size_of_image,
                                 uint32_t reloc_rva, uint32_t reloc_size,
                                 int* out_count, int* out_blocks,
                                 char* err, size_t errlen)
{
    int64_t delta = (int64_t)(actual_base - preferred_base);
    uint32_t pos = 0;
    int count = 0, blocks = 0;

    *out_count = 0;
    *out_blocks = 0;
    if (reloc_rva == 0 || reloc_size == 0) {
        if (actual_base != preferred_base) {
            snprintf(err, errlen,
                     "image has no base relocations but was mapped at 0x%llX "
                     "(preferred 0x%llX)",
                     (unsigned long long)actual_base,
                     (unsigned long long)preferred_base);
            return 0;
        }
        return 1;
    }
    if ((uint64_t)reloc_rva + reloc_size > size_of_image) {
        snprintf(err, errlen, "relocation directory exceeds the image");
        return 0;
    }

    while (pos + sizeof(IMAGE_BASE_RELOCATION) <= reloc_size) {
        IMAGE_BASE_RELOCATION* block =
            (IMAGE_BASE_RELOCATION*)(image + reloc_rva + pos);
        uint32_t block_size = block->SizeOfBlock;
        uint32_t entry_count;
        uint16_t* entries;
        uint32_t i;
        if (block_size < sizeof(IMAGE_BASE_RELOCATION) ||
            pos + block_size > reloc_size) {
            snprintf(err, errlen, "malformed relocation block at +0x%X",
                     (unsigned)pos);
            return 0;
        }
        entry_count = (block_size - sizeof(IMAGE_BASE_RELOCATION)) / sizeof(uint16_t);
        entries = (uint16_t*)((uint8_t*)block + sizeof(IMAGE_BASE_RELOCATION));
        for (i = 0; i < entry_count; i++) {
            uint16_t entry = entries[i];
            uint32_t type = entry >> 12;
            uint32_t off = entry & 0x0FFF;
            uint8_t* target = image + block->VirtualAddress + off;
            if ((uint64_t)block->VirtualAddress + off + 8 > size_of_image) {
                snprintf(err, errlen, "relocation target outside the image");
                return 0;
            }
            switch (type) {
            case IMAGE_REL_BASED_ABSOLUTE:
                break;
            case IMAGE_REL_BASED_HIGHLOW:
                *(uint32_t*)target = (uint32_t)(*(uint32_t*)target + (uint32_t)delta);
                count++;
                break;
            case IMAGE_REL_BASED_DIR64:
                *(uint64_t*)target = (uint64_t)(*(uint64_t*)target + (uint64_t)delta);
                count++;
                break;
            case IMAGE_REL_BASED_HIGH:
                *(uint16_t*)target = (uint16_t)(*(uint16_t*)target +
                    (uint16_t)((delta >> 16) & 0xFFFF));
                count++;
                break;
            case IMAGE_REL_BASED_LOW:
                *(uint16_t*)target = (uint16_t)(*(uint16_t*)target + (uint16_t)delta);
                count++;
                break;
            default:
                snprintf(err, errlen,
                         "unsupported relocation type %u at RVA 0x%X",
                         (unsigned)type,
                         (unsigned)(block->VirtualAddress + off));
                return 0;
            }
        }
        blocks++;
        pos += block_size;
    }
    *out_count = count;
    *out_blocks = blocks;
    return 1;
}

int gl_apply_relocations(void)
{
    IMAGE_NT_HEADERS64* nt = (IMAGE_NT_HEADERS64*)
        (g_gl.file + ((IMAGE_DOS_HEADER*)g_gl.file)->e_lfanew);
    IMAGE_DATA_DIRECTORY dir =
        nt->OptionalHeader.DataDirectory[IMAGE_DIRECTORY_ENTRY_BASERELOC];
    uint8_t* image = (uint8_t*)(uintptr_t)g_gl.actual_base;
    char err[192];
    int64_t delta = (int64_t)(g_gl.actual_base - g_gl.preferred_base);

    g_gl.reloc_count = 0;
    g_gl.reloc_blocks = 0;
    err[0] = '\0';
    if (!apply_relocations_for(image, g_gl.actual_base, g_gl.preferred_base,
                               g_gl.size_of_image, dir.VirtualAddress, dir.Size,
                               &g_gl.reloc_count, &g_gl.reloc_blocks,
                               err, sizeof err)) {
        snprintf(g_gl.fail_message, sizeof(g_gl.fail_message), "%s", err);
        return GL_EXIT_LOAD;
    }
    if (dir.VirtualAddress == 0 || dir.Size == 0) {
        gl_mark_stage(GL_STAGE_RELOCATED, "no relocation directory; mapped at the preferred base");
        return 0;
    }
    {
        char evidence[320];
        snprintf(evidence, sizeof(evidence),
                 "%d relocation(s) in %d block(s), delta 0x%llX%s",
                 g_gl.reloc_count, g_gl.reloc_blocks,
                 (unsigned long long)delta,
                 g_gl.rebased ? " (rebased)" : " (preferred base)");
        gl_mark_stage(GL_STAGE_RELOCATED, evidence);
    }
    return 0;
}

static uint32_t protection_for(uint32_t characteristics)
{
    int exec = (characteristics & IMAGE_SCN_MEM_EXECUTE) != 0;
    int read = (characteristics & IMAGE_SCN_MEM_READ) != 0;
    int write = (characteristics & IMAGE_SCN_MEM_WRITE) != 0;
    if (exec && write) return PAGE_EXECUTE_READWRITE;
    if (exec) return read ? PAGE_EXECUTE_READ : PAGE_EXECUTE;
    if (write) return PAGE_READWRITE;
    if (read) return PAGE_READONLY;
    return PAGE_NOACCESS;
}

int gl_apply_protections(void)
{
    IMAGE_NT_HEADERS64* nt = (IMAGE_NT_HEADERS64*)
        (g_gl.file + ((IMAGE_DOS_HEADER*)g_gl.file)->e_lfanew);
    IMAGE_SECTION_HEADER* sec = IMAGE_FIRST_SECTION(nt);
    uint8_t* image = (uint8_t*)(uintptr_t)g_gl.actual_base;
    DWORD old = 0;
    int i;

    if (!VirtualProtect(image, g_gl.size_of_headers, PAGE_READONLY, &old)) {
        snprintf(g_gl.fail_message, sizeof(g_gl.fail_message),
                 "cannot protect the header page");
        return GL_EXIT_LOAD;
    }
    for (i = 0; i < nt->FileHeader.NumberOfSections; i++) {
        uint32_t size = sec[i].Misc.VirtualSize;
        DWORD prot;
        if (size == 0) continue;
        prot = protection_for(sec[i].Characteristics);
        if (!VirtualProtect(image + sec[i].VirtualAddress, size, prot, &old)) {
            snprintf(g_gl.fail_message, sizeof(g_gl.fail_message),
                     "cannot protect section %.8s", (const char*)sec[i].Name);
            return GL_EXIT_LOAD;
        }
    }
    g_gl.protect_applied = 1;
    return 0;
}

void gl_collect_sections(void)
{
    IMAGE_NT_HEADERS64* nt = (IMAGE_NT_HEADERS64*)
        (g_gl.file + ((IMAGE_DOS_HEADER*)g_gl.file)->e_lfanew);
    IMAGE_SECTION_HEADER* sec = IMAGE_FIRST_SECTION(nt);
    int i;
    g_gl.section_count = 0;
    for (i = 0; i < nt->FileHeader.NumberOfSections &&
                g_gl.section_count < GL_MAX_SECTIONS; i++) {
        gl_section_rec* out = &g_gl.sections[g_gl.section_count];
        memset(out, 0, sizeof(*out));
        memcpy(out->name, sec[i].Name, 8);
        out->name[8] = '\0';
        out->rva = sec[i].VirtualAddress;
        out->virtual_size = sec[i].Misc.VirtualSize;
        out->raw_size = sec[i].SizeOfRawData;
        out->characteristics = sec[i].Characteristics;
        out->executable = (sec[i].Characteristics & IMAGE_SCN_MEM_EXECUTE) != 0;
        out->readable = (sec[i].Characteristics & IMAGE_SCN_MEM_READ) != 0;
        out->writable = (sec[i].Characteristics & IMAGE_SCN_MEM_WRITE) != 0;
        out->protection = protection_for(sec[i].Characteristics);
        g_gl.section_count++;
    }
}

uint32_t gl_va_to_rva(uint64_t va)
{
    if (va < g_gl.actual_base) return 0xFFFFFFFFu;
    if (va - g_gl.actual_base >= g_gl.size_of_image) return 0xFFFFFFFFu;
    return (uint32_t)(va - g_gl.actual_base);
}

void gl_unmap_image(void)
{
    if (g_gl.actual_base) {
        VirtualFree((void*)(uintptr_t)g_gl.actual_base, 0, MEM_RELEASE);
        g_gl.actual_base = 0;
    }
    free(g_gl.file);
    g_gl.file = NULL;
}

/* ---- companion DLL mapping ------------------------------------------ */

int gl_map_companion_file(const char* path, gl_companion* out,
                          char* err, size_t errlen)
{
    IMAGE_DOS_HEADER* dos;
    IMAGE_NT_HEADERS64* nt;
    IMAGE_SECTION_HEADER* sec;
    IMAGE_DATA_DIRECTORY reloc;
    uint8_t* image;
    SIZE_T rounded;
    int i;

    memset(out, 0, sizeof(*out));
    out->tls_slot = -1;
    err[0] = '\0';
    if (!path || !path[0]) {
        snprintf(err, errlen, "no path");
        return 0;
    }
    if (gl_path_in_package(path)) {
        snprintf(err, errlen, "refused: path is inside the retail package tree");
        return 0;
    }
    if (!read_whole_file(path, &out->file, &out->file_size, err, errlen))
        return 0;
    if (out->file_size < sizeof(IMAGE_DOS_HEADER)) {
        snprintf(err, errlen, "file too small");
        goto fail;
    }
    dos = (IMAGE_DOS_HEADER*)out->file;
    if (dos->e_magic != IMAGE_DOS_SIGNATURE) {
        snprintf(err, errlen, "not a PE (MZ)");
        goto fail;
    }
    if (dos->e_lfanew <= 0 ||
        (size_t)dos->e_lfanew + sizeof(IMAGE_NT_HEADERS64) > out->file_size) {
        snprintf(err, errlen, "bad PE header offset");
        goto fail;
    }
    nt = (IMAGE_NT_HEADERS64*)(out->file + dos->e_lfanew);
    if (nt->Signature != IMAGE_NT_SIGNATURE) {
        snprintf(err, errlen, "missing PE signature");
        goto fail;
    }
    if (nt->OptionalHeader.Magic != IMAGE_NT_OPTIONAL_HDR64_MAGIC) {
        snprintf(err, errlen, "not PE32+");
        goto fail;
    }
    if (nt->FileHeader.Machine != IMAGE_FILE_MACHINE_AMD64) {
        snprintf(err, errlen, "machine 0x%04X is not AMD64",
                 (unsigned)nt->FileHeader.Machine);
        goto fail;
    }
    if (!(nt->FileHeader.Characteristics & IMAGE_FILE_DLL)) {
        snprintf(err, errlen, "not a DLL image");
        goto fail;
    }
    if (nt->FileHeader.NumberOfSections > GL_MAX_SECTIONS) {
        snprintf(err, errlen, "too many sections (%u)",
                 (unsigned)nt->FileHeader.NumberOfSections);
        goto fail;
    }
    out->preferred_base = nt->OptionalHeader.ImageBase;
    out->entry_rva = nt->OptionalHeader.AddressOfEntryPoint;
    out->size_of_image = nt->OptionalHeader.SizeOfImage;
    out->is_dll = 1;
    if (out->size_of_image == 0 || out->size_of_image > GL_MAX_IMAGE) {
        snprintf(err, errlen, "invalid SizeOfImage 0x%X",
                 (unsigned)out->size_of_image);
        goto fail;
    }

    rounded = (SIZE_T)out->size_of_image;
    image = NULL;
    if (out->preferred_base) {
        image = (uint8_t*)VirtualAlloc((void*)(uintptr_t)out->preferred_base,
                                       rounded, MEM_RESERVE | MEM_COMMIT,
                                       PAGE_READWRITE);
    }
    if (!image) {
        image = (uint8_t*)VirtualAlloc(NULL, rounded, MEM_RESERVE | MEM_COMMIT,
                                       PAGE_READWRITE);
    }
    if (!image) {
        snprintf(err, errlen, "VirtualAlloc failed for 0x%X bytes",
                 (unsigned)out->size_of_image);
        goto fail;
    }
    out->base = (uint64_t)(uintptr_t)image;
    out->rebased = out->base != out->preferred_base;

    {
        size_t header_copy = nt->OptionalHeader.SizeOfHeaders;
        if (header_copy > out->file_size) header_copy = out->file_size;
        if (header_copy > out->size_of_image) header_copy = out->size_of_image;
        memcpy(image, out->file, header_copy);
        sec = IMAGE_FIRST_SECTION(nt);
        for (i = 0; i < nt->FileHeader.NumberOfSections; i++) {
            uint32_t va = sec[i].VirtualAddress;
            uint32_t raw = sec[i].SizeOfRawData;
            uint32_t ptr = sec[i].PointerToRawData;
            if (raw == 0) continue;
            if ((uint64_t)va + raw > out->size_of_image) {
                snprintf(err, errlen, "section %.8s raw data exceeds SizeOfImage",
                         (const char*)sec[i].Name);
                VirtualFree(image, 0, MEM_RELEASE);
                goto fail;
            }
            if ((uint64_t)ptr + raw > out->file_size) {
                snprintf(err, errlen, "section %.8s raw data exceeds the file",
                         (const char*)sec[i].Name);
                VirtualFree(image, 0, MEM_RELEASE);
                goto fail;
            }
            memcpy(image + va, out->file + ptr, raw);
        }
    }

    reloc = nt->OptionalHeader.DataDirectory[IMAGE_DIRECTORY_ENTRY_BASERELOC];
    if (!apply_relocations_for(image, out->base, out->preferred_base,
                               out->size_of_image, reloc.VirtualAddress,
                               reloc.Size, &out->reloc_count, &out->reloc_blocks,
                               err, errlen)) {
        VirtualFree(image, 0, MEM_RELEASE);
        goto fail;
    }
    out->mapped = 1;
    return 1;

fail:
    free(out->file);
    out->file = NULL;
    out->file_size = 0;
    out->base = 0;
    out->mapped = 0;
    return 0;
}

void gl_unmap_companion(gl_companion* c)
{
    if (!c) return;
    if (c->base) {
        VirtualFree((void*)(uintptr_t)c->base, 0, MEM_RELEASE);
        c->base = 0;
    }
    free(c->file);
    c->file = NULL;
    c->file_size = 0;
    c->mapped = 0;
}

int gl_protect_companion(gl_companion* c, char* err, size_t errlen)
{
    IMAGE_NT_HEADERS64* nt;
    IMAGE_SECTION_HEADER* sec;
    uint8_t* image;
    DWORD old = 0;
    int i;

    err[0] = '\0';
    if (!c || !c->mapped || !c->file || !c->base) {
        snprintf(err, errlen, "not mapped");
        return 0;
    }
    nt = (IMAGE_NT_HEADERS64*)
        (c->file + ((IMAGE_DOS_HEADER*)c->file)->e_lfanew);
    image = (uint8_t*)(uintptr_t)c->base;
    if (!VirtualProtect(image, nt->OptionalHeader.SizeOfHeaders,
                        PAGE_READONLY, &old)) {
        snprintf(err, errlen, "cannot protect the header page");
        return 0;
    }
    sec = IMAGE_FIRST_SECTION(nt);
    for (i = 0; i < nt->FileHeader.NumberOfSections; i++) {
        uint32_t size = sec[i].Misc.VirtualSize;
        DWORD prot;
        if (size == 0) continue;
        prot = protection_for(sec[i].Characteristics);
        if (!VirtualProtect(image + sec[i].VirtualAddress, size, prot, &old)) {
            snprintf(err, errlen, "cannot protect section %.8s",
                     (const char*)sec[i].Name);
            return 0;
        }
    }
    return 1;
}

int gl_module_for_address(uint64_t va, gl_module_info* out)
{
    int i;
    if (!out) return 0;
    if (g_gl.actual_base && va >= g_gl.actual_base &&
        va - g_gl.actual_base < g_gl.size_of_image) {
        out->base = g_gl.actual_base;
        out->size_of_image = g_gl.size_of_image;
        out->name = g_gl.target_name;
        out->path = g_gl.target_path;
        out->is_companion = 0;
        return 1;
    }
    for (i = 0; i < g_gl.companion_count; i++) {
        gl_companion* c = &g_gl.companions[i];
        if (!c->mapped || !c->base) continue;
        if (va >= c->base && va - c->base < c->size_of_image) {
            out->base = c->base;
            out->size_of_image = c->size_of_image;
            out->name = c->name;
            out->path = c->path;
            out->is_companion = 1;
            return 1;
        }
    }
    return 0;
}

gl_companion* gl_companion_by_handle(const void* handle)
{
    int i;
    uint64_t base = (uint64_t)(uintptr_t)handle;
    if (!base) return NULL;
    for (i = 0; i < g_gl.companion_count; i++) {
        if (g_gl.companions[i].mapped && g_gl.companions[i].base == base)
            return &g_gl.companions[i];
    }
    return NULL;
}

gl_companion* gl_companion_by_name(const char* name)
{
    char base[160];
    const char* b = name;
    const char* p;
    int i;
    if (!name || !name[0]) return NULL;
    for (p = name; *p; p++) if (*p == '\\' || *p == '/') b = p + 1;
    strncpy(base, b, sizeof base - 1);
    base[sizeof base - 1] = '\0';
    if (!strchr(base, '.') && strlen(base) + 4 < sizeof base) strcat(base, ".dll");
    for (i = 0; i < g_gl.companion_count; i++) {
        if (gl_ci_equal(base, g_gl.companions[i].name))
            return &g_gl.companions[i];
    }
    return NULL;
}

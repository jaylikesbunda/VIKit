/* fx_ordinal_delay -- an import by ordinal plus a delay-loaded import.
 *
 * XAudio2_9.dll!#1 exercises ordinal binding through the gdk-host ordinal
 * resolver.  XMemVirtualQuery is linked through dlltool -y, so it lives in the
 * delay-import directory and the loader patches that IAT before the guest runs.
 *
 * The buffer is the full gdk-host XMEM_BASIC_INFORMATION with struct_size set,
 * which is the host-defined contract for the extension fields.  (A console
 * caller passes a 0x40-byte buffer; gdk-host reads struct_size at +0x40 and
 * overruns it.  That host bug is recorded in the extract report, not hidden
 * here.)
 *
 * EXPECTS: main_winmain and first_audio_call reached; no first failure.
 */
#include <windows.h>
#include <stdio.h>
#include <string.h>
#include <gdkhost/xmem.h>

__declspec(dllimport) void* XMemAlloc(size_t size, unsigned long long attributes);
__declspec(dllimport) void  XMemFree(void* p, unsigned long long attributes);
__declspec(dllimport) gdkhost_bool XMemVirtualQuery(
    gdkhost_handle process, const void* address,
    gdkhost_xmem_basic_information* buffer);
__declspec(dllimport) long  XAudio2Create(void** engine, unsigned flags,
                                          unsigned processor);

int main(void)
{
    gdkhost_xmem_basic_information query;
    void* memory = XMemAlloc(512, 0);
    long audio;
    int query_ok = 0;

    memset(&query, 0, sizeof(query));
    query.struct_size = (uint32_t)sizeof(query);
    audio = XAudio2Create(NULL, 0, 0);
    if (memory) query_ok = XMemVirtualQuery(NULL, memory, &query);
    printf("fx_ordinal_delay audio=0x%08lX query=%d state=0x%lX size=%llu\n",
           (unsigned long)audio, query_ok, (unsigned long)query.state,
           (unsigned long long)query.region_size);
    if (memory) XMemFree(memory, 0);
    return 0;
}
